use std::{future::pending, path::PathBuf};

use anyhow::{Context, Result, ensure};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use uuid::Uuid;

use crate::{
    access::AccessError,
    config::{Config, Forward, Profile},
    editor::{Action, Editor, Field},
    forward::Manager,
    kube::Kubectl,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Profiles,
    Forwards,
}

pub fn is_quit(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release
        && key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c'))
}

pub enum Dialog {
    Main,
    Edit(Box<Editor>),
    Delete(String),
    Help,
    Logs(usize),
    AccessLogs(usize),
}

impl Dialog {
    async fn lookup(&mut self, kube: &Kubectl) -> Option<AccessError> {
        if let Self::Edit(editor) = self {
            return editor.receive(kube).await;
        }
        pending().await
    }
}

pub struct App {
    pub config: Config,
    pub path: PathBuf,
    pub manager: Manager,
    kube: Kubectl,
    pub profile_idx: usize,
    pub forward_idx: usize,
    pub focus: Focus,
    pub dialog: Dialog,
    pub message: String,
}

impl App {
    pub async fn next(&mut self) {
        tokio::select! {
            _ = self.manager.next() => self.manager.drain_ready(),
            issue = self.dialog.lookup(&self.kube) => {
                if let Some(issue) = issue {
                    self.manager.record_access(&issue);
                }
            }
        }
    }

    pub fn open(path: PathBuf, kube: Kubectl) -> Result<Self> {
        let config =
            Config::load(&path).with_context(|| format!("Cannot load {}", path.display()))?;
        Ok(Self {
            config,
            path,
            manager: Manager::new(kube.clone()),
            kube,
            profile_idx: 0,
            forward_idx: 0,
            focus: Focus::Forwards,
            dialog: Dialog::Main,
            message: String::new(),
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.config.profiles[self.profile_idx]
    }

    pub fn selected(&self) -> Option<&Forward> {
        self.profile().forwards.get(self.forward_idx)
    }

    fn move_selection(&mut self, down: bool) {
        let step = |pos: usize, len: usize| {
            if down {
                (pos + 1).min(len.saturating_sub(1))
            } else {
                pos.saturating_sub(1)
            }
        };
        match self.focus {
            Focus::Profiles => {
                self.profile_idx = step(self.profile_idx, self.config.profiles.len());
                self.forward_idx = 0;
            }
            Focus::Forwards => {
                self.forward_idx = step(self.forward_idx, self.profile().forwards.len())
            }
        }
    }

    fn edit(&mut self, editing: bool) -> Result<()> {
        let editor = match self.focus {
            Focus::Profiles => Editor::profile(editing.then_some(&self.profile().name)),
            Focus::Forwards if editing => {
                let f = self.selected().context("Select a forward first")?;
                ensure!(
                    !self.manager.status(f.id).active(),
                    "Stop the forward before editing"
                );
                Editor::forward(Some(f))
            }
            Focus::Forwards => Editor::new_forward(self.kube.clone()),
        };
        self.dialog = Dialog::Edit(Box::new(editor));
        Ok(())
    }

    fn save_editor(&mut self) -> Result<()> {
        let Dialog::Edit(editor) = &self.dialog else {
            unreachable!()
        };
        let mut next = self.config.clone();
        let (mut p, mut i) = (self.profile_idx, self.forward_idx);
        if editor.profile {
            let name = editor.value(Field::Name).to_owned();
            if editor.editing {
                next.profiles[p].name = name;
            } else {
                p = next.profiles.len();
                i = 0;
                next.profiles.push(Profile::new(name));
            }
        } else {
            let forwards = &mut next.profiles[p].forwards;
            if editor.editing {
                forwards[i] = editor.build(forwards[i].id)?;
            } else {
                i = forwards.len();
                forwards.push(editor.build(Uuid::new_v4())?);
            }
        }
        next.save(&self.path)?;
        if editor.editing && !editor.profile {
            self.manager.forget(next.profiles[p].forwards[i].id);
        }
        self.config = next;
        self.profile_idx = p;
        self.forward_idx = i;
        self.dialog = Dialog::Main;
        Ok(())
    }

    fn confirm_delete(&mut self) -> Result<()> {
        let label = match self.focus {
            Focus::Profiles => {
                ensure!(self.config.profiles.len() > 1, "Keep at least one profile");
                let p = self.profile();
                ensure!(
                    p.forwards
                        .iter()
                        .all(|f| !self.manager.status(f.id).active()),
                    "Stop this profile before deleting"
                );
                format!("profile '{}' and {} forwards", p.name, p.forwards.len())
            }
            Focus::Forwards => {
                let f = self.selected().context("Select a forward first")?;
                ensure!(
                    !self.manager.status(f.id).active(),
                    "Stop the forward before deleting"
                );
                format!("forward '{}'", f.name)
            }
        };
        self.dialog = Dialog::Delete(label);
        Ok(())
    }

    fn delete(&mut self) -> Result<()> {
        let mut next = self.config.clone();
        let removed = match self.focus {
            Focus::Profiles => next.profiles.remove(self.profile_idx).forwards,
            Focus::Forwards => vec![
                next.profiles[self.profile_idx]
                    .forwards
                    .remove(self.forward_idx),
            ],
        };
        next.save(&self.path)?;
        for f in removed {
            self.manager.forget(f.id);
        }
        self.config = next;
        self.profile_idx = self.profile_idx.min(self.config.profiles.len() - 1);
        self.forward_idx = self
            .forward_idx
            .min(self.profile().forwards.len().saturating_sub(1));
        Ok(())
    }

    // Returns true when the terminal should close.
    pub fn event(&mut self, event: Event) -> bool {
        if is_quit(&event) {
            return true;
        }
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.kind == KeyEventKind::Repeat
                    && matches!(key.code, KeyCode::Char(_) | KeyCode::Enter)
                    && !matches!(self.dialog, Dialog::Edit(_))
                {
                    return false;
                }
                self.message.clear();
                match self.key(key) {
                    Ok(quit) => return quit,
                    Err(e) => {
                        let message = format!("{e:#}");
                        if let Dialog::Edit(editor) = &mut self.dialog {
                            editor.error = message;
                        } else {
                            self.message = message;
                        }
                    }
                }
            }
            Event::Paste(text) => {
                if let Dialog::Edit(editor) = &mut self.dialog {
                    editor.paste(&text);
                }
            }
            _ => {}
        }
        false
    }

    fn key(&mut self, key: KeyEvent) -> Result<bool> {
        use KeyCode::*;
        match &mut self.dialog {
            Dialog::Help => self.dialog = Dialog::Main,
            Dialog::Logs(offset) | Dialog::AccessLogs(offset) => match key.code {
                Esc | Char('l' | 'q' | 'w') => self.dialog = Dialog::Main,
                Up | Char('k') => *offset = offset.saturating_add(1),
                Down | Char('j') => *offset = offset.saturating_sub(1),
                PageUp => *offset = offset.saturating_add(10),
                PageDown => *offset = offset.saturating_sub(10),
                End => *offset = 0,
                _ => {}
            },
            Dialog::Delete(_) => match key.code {
                Char('y') => {
                    self.dialog = Dialog::Main;
                    self.delete()?;
                }
                Esc | Char('n') => self.dialog = Dialog::Main,
                _ => {}
            },
            Dialog::Edit(editor) => match editor.key(key, &self.kube) {
                Action::Stay => {}
                Action::Cancel => self.dialog = Dialog::Main,
                Action::Save => self.save_editor()?,
            },
            Dialog::Main => match key.code {
                Char('q') => return Ok(true),
                Char('?') => self.dialog = Dialog::Help,
                Char('l') => self.dialog = Dialog::Logs(0),
                Char('w') => self.dialog = Dialog::AccessLogs(0),
                Char('a') => self.edit(false)?,
                Char('e') => self.edit(true)?,
                Char('d') => self.confirm_delete()?,
                Up | Char('k') => self.move_selection(false),
                Down | Char('j') => self.move_selection(true),
                Tab | BackTab => {
                    self.focus = if self.focus == Focus::Profiles {
                        Focus::Forwards
                    } else {
                        Focus::Profiles
                    }
                }
                Char('s' | 'x') => {
                    for f in &self.config.profiles[self.profile_idx].forwards {
                        if key.code == Char('s') {
                            self.manager.start(f);
                        } else {
                            self.manager.stop(f.id);
                        }
                    }
                }
                Char(' ' | 'r') => {
                    let f = self.selected().context("Select a forward first")?.clone();
                    if key.code == Char('r') {
                        self.manager.restart(&f);
                    } else if self.manager.status(f.id).active() {
                        self.manager.stop(f.id);
                    } else {
                        self.manager.start(&f);
                    }
                }
                _ => {}
            },
        }
        Ok(false)
    }
}
