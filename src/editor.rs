use std::future::pending;

use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::{
    config::{Forward, Kind},
    kube::{Choice, Kubectl, Query},
};

#[derive(Default)]
pub struct Input {
    pub text: String,
    pub cursor: usize,
}

impl Input {
    fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            cursor: text.len(),
            text,
        }
    }

    pub fn insert(&mut self, value: &str) {
        let value: String = value.chars().filter(|c| !c.is_control()).collect();
        self.text.insert_str(self.cursor, &value);
        self.cursor += value.len();
    }

    fn key(&mut self, key: KeyEvent) {
        use KeyCode::*;
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match key.code {
            Left => self.cursor = prev,
            Right => self.cursor = next,
            Home => self.cursor = 0,
            End => self.cursor = self.text.len(),
            Backspace => {
                self.text.replace_range(prev..self.cursor, "");
                self.cursor = prev;
            }
            Delete => self.text.replace_range(self.cursor..next, ""),
            Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => *self = Self::default(),
            Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.insert(&c.to_string())
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Context,
    Namespace,
    Type,
    Target,
    Remote,
    Local,
}

use Field::*;

const FIELDS: [Field; 7] = [Name, Context, Namespace, Type, Target, Remote, Local];

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Name => "Name",
            Context => "Context",
            Namespace => "Namespace",
            Type => "Type",
            Target => "Target",
            Remote => "Remote port",
            Local => "Local port",
        }
    }

    pub fn searchable(self) -> bool {
        matches!(self, Context | Namespace | Target | Remote)
    }
}

pub struct Editor {
    pub editing: bool,
    pub profile: bool,
    pub field: Field,
    pub kind: Kind,
    pub picker: Option<Picker>,
    pub error: String,
    inputs: [Input; 7],
}

pub enum Action {
    Stay,
    Cancel,
    Save,
}

impl Editor {
    pub fn profile(name: Option<&str>) -> Self {
        let mut editor = Self::forward(None);
        editor.profile = true;
        editor.editing = name.is_some();
        editor.inputs[Name as usize] = Input::new(name.unwrap_or_default());
        editor
    }

    pub fn forward(f: Option<&Forward>) -> Self {
        let mut inputs: [Input; 7] = Default::default();
        if let Some(f) = f {
            inputs = [
                Input::new(&f.name),
                Input::new(&f.context),
                Input::new(&f.namespace),
                Input::default(),
                Input::new(&f.target),
                Input::new(f.remote_port.to_string()),
                Input::new(f.local_port.to_string()),
            ];
        }
        Self {
            editing: f.is_some(),
            profile: false,
            field: Name,
            kind: f.map_or(Kind::Service, |f| f.kind),
            picker: None,
            error: String::new(),
            inputs,
        }
    }

    pub fn fields(&self) -> &'static [Field] {
        if self.profile { &[Name] } else { &FIELDS }
    }

    pub fn input(&self, field: Field) -> &Input {
        &self.inputs[field as usize]
    }

    pub fn value(&self, field: Field) -> &str {
        self.input(field).text.trim()
    }

    pub fn build(&self, id: Uuid) -> Result<Forward> {
        let port = |field: Field| -> Result<u16> {
            let value = self.value(field).parse::<u16>().ok().filter(|&p| p != 0);
            value.with_context(|| format!("{} must be 1-65535", field.label()))
        };
        for field in [Name, Context, Namespace, Target] {
            ensure!(
                !self.value(field).is_empty(),
                "{} is required",
                field.label()
            );
        }
        Ok(Forward {
            id,
            name: self.value(Name).into(),
            context: self.value(Context).into(),
            namespace: self.value(Namespace).into(),
            kind: self.kind,
            target: self.value(Target).into(),
            remote_port: port(Remote)?,
            local_port: port(Local)?,
        })
    }

    fn lookup(&mut self, kube: Kubectl) {
        let query = match self.field {
            Context => Query::Contexts,
            Namespace => Query::Namespaces,
            Target => Query::Targets(self.kind),
            Remote => Query::Ports(self.kind, self.value(Target).into()),
            _ => return,
        };
        let context = self.value(Context).to_owned();
        let namespace = self.value(Namespace).to_owned();
        self.picker = Some(Picker {
            task: Some(tokio::spawn(async move {
                kube.discover(query, &context, &namespace).await
            })),
            filter: Input::default(),
            error: String::new(),
            choices: Vec::new(),
            selected: 0,
        });
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(picker) = &mut self.picker {
            picker.filter.insert(text);
            picker.selected = 0;
        } else if self.field != Type {
            self.inputs[self.field as usize].insert(text);
        }
    }

    pub fn key(&mut self, key: KeyEvent, kube: &Kubectl) -> Action {
        use KeyCode::*;
        self.error.clear();
        if let Some(picker) = &mut self.picker {
            match key.code {
                Esc => self.picker = None,
                Enter => {
                    if let Some(choice) = picker.filtered().get(picker.selected) {
                        self.inputs[self.field as usize] = Input::new(&choice.value);
                        self.picker = None;
                    }
                }
                _ => picker.key(key),
            }
            return Action::Stay;
        }
        let index = self.field as usize;
        let len = self.fields().len();
        match key.code {
            Esc => return Action::Cancel,
            Enter => return Action::Save,
            Tab | Down => self.field = FIELDS[(index + 1) % len],
            BackTab | Up => self.field = FIELDS[(index + len - 1) % len],
            F(2) => self.lookup(kube.clone()),
            Char(' ') | Left | Right if self.field == Type => {
                self.kind = if self.kind == Kind::Service {
                    Kind::Pod
                } else {
                    Kind::Service
                };
            }
            _ if self.field != Type => self.inputs[index].key(key),
            _ => {}
        }
        Action::Stay
    }
}

#[derive(Default)]
pub struct Picker {
    pub filter: Input,
    pub selected: usize,
    pub error: String,
    choices: Vec<Choice>,
    task: Option<JoinHandle<Result<Vec<Choice>>>>,
}

impl Picker {
    pub fn filtered(&self) -> Vec<&Choice> {
        let query = self.filter.text.to_lowercase();
        self.choices
            .iter()
            .filter(|c| c.label.to_lowercase().contains(&query))
            .collect()
    }

    pub fn loading(&self) -> bool {
        self.task.is_some()
    }

    pub async fn receive(&mut self) {
        let Some(task) = self.task.as_mut() else {
            return pending().await;
        };
        match task
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            Ok(choices) => self.choices = choices,
            Err(e) => self.error = format!("{e:#}"),
        }
        self.task = None;
    }

    fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.filtered().len().saturating_sub(1))
            }
            _ => {
                self.filter.key(key);
                self.selected = 0;
            }
        }
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
