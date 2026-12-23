use std::future::pending;

use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::{
    access::AccessError,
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
        matches!(self, Context | Namespace | Type | Target | Remote)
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
    task: Option<JoinHandle<Result<Vec<Choice>>>>,
    inherited_namespace: bool,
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

    pub fn new_forward(kube: Kubectl) -> Self {
        let mut editor = Self::forward(None);
        editor.start_lookup(kube, Query::CurrentContext);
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
            task: None,
            inherited_namespace: false,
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
            Type | Target => Query::Targets(self.kind),
            Remote => Query::Ports(self.kind, self.value(Target).into()),
            _ => return,
        };
        self.open_picker(kube, query);
    }

    fn open_picker(&mut self, kube: Kubectl, query: Query) {
        let mut picker = Picker::default();
        if let Query::Targets(kind) = query {
            picker.target_kind = Some(kind);
        }
        if self.loading() {
            // F2 can arrive before the new forward has its context and namespace.
            picker.deferred = Some((kube, query));
        } else {
            self.start_lookup(kube, query);
        }
        self.picker = Some(picker);
    }

    fn start_lookup(&mut self, kube: Kubectl, query: Query) {
        let context = self.value(Context).to_owned();
        let namespace = self.value(Namespace).to_owned();
        self.task = Some(tokio::spawn(async move {
            kube.discover(query, &context, &namespace).await
        }));
    }

    fn cancel_lookup(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }

    pub fn loading(&self) -> bool {
        self.task.is_some()
    }

    pub async fn receive(&mut self) -> Option<AccessError> {
        let Some(task) = self.task.as_mut() else {
            return pending().await;
        };
        let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
        self.task = None;
        if let Some(picker) = &mut self.picker
            && picker.deferred.is_none()
        {
            let field = if picker.target_kind.is_some() {
                Target
            } else {
                self.field
            };
            picker.populate(result, self.inputs[field as usize].text.trim());
            return picker
                .error
                .as_ref()?
                .downcast_ref::<AccessError>()
                .cloned();
        }
        match result {
            Ok(choices) => {
                if let Some(choice) = choices.first() {
                    self.apply_choice(Context, choice);
                }
            }
            Err(e) => self.error = format!("{e:#}"),
        }
        if let Some((kube, query)) = self.picker.as_mut().and_then(|p| p.deferred.take()) {
            self.start_lookup(kube, query);
        }
        None
    }

    fn clear_dependents(&mut self, field: Field) {
        if matches!(field, Context | Namespace | Type) {
            self.inputs[Target as usize] = Input::default();
        }
        if matches!(field, Context | Namespace | Type | Target) {
            self.inputs[Remote as usize] = Input::default();
        }
    }

    fn apply_choice(&mut self, field: Field, choice: &Choice) {
        if let Some(namespace) = &choice.context_namespace
            && (self.value(Context) != choice.value || self.value(Namespace).is_empty())
        {
            self.inputs[Namespace as usize] = Input::new(namespace);
            self.inherited_namespace = true;
        } else if field == Namespace {
            self.inherited_namespace = false;
        }
        self.inputs[field as usize] = Input::new(&choice.value);
    }

    fn edit_input(&mut self, edit: impl FnOnce(&mut Input)) {
        let input = &mut self.inputs[self.field as usize];
        let before = input.text.len();
        edit(input);
        if input.text.len() == before {
            return;
        }
        self.clear_dependents(self.field);
        if matches!(self.field, Context | Namespace) {
            self.cancel_lookup();
            if self.field == Context && self.inherited_namespace {
                self.inputs[Namespace as usize] = Input::default();
            }
            self.inherited_namespace = false;
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(picker) = &mut self.picker {
            picker.filter.insert(text);
            picker.selected = 0;
        } else if self.field != Type {
            self.edit_input(|input| input.insert(text));
        }
    }

    fn picker_key(&mut self, mut picker: Picker, key: KeyEvent, kube: &Kubectl) {
        use KeyCode::*;
        match (key.code, picker.target_kind) {
            (Esc, _) | (Tab | BackTab, Some(_)) => {
                if picker.deferred.is_none() {
                    self.cancel_lookup();
                }
                if key.code != Esc
                    && let Some(kind) = picker.target_kind
                {
                    self.open_picker(kube.clone(), Query::Targets(kind.other()));
                }
                return;
            }
            (Enter, kind) => {
                if let Some(choice) = picker.filtered().get(picker.selected) {
                    let field = if kind.is_some() { Target } else { self.field };
                    if self.value(field) != choice.value || kind.is_some_and(|k| k != self.kind) {
                        self.clear_dependents(field);
                    }
                    self.apply_choice(field, choice);
                    if let Some(kind) = kind {
                        self.kind = kind;
                        self.field = Remote;
                        self.lookup(kube.clone());
                    }
                    return;
                }
            }
            _ => picker.key(key),
        }
        self.picker = Some(picker);
    }

    pub fn key(&mut self, key: KeyEvent, kube: &Kubectl) -> Action {
        use KeyCode::*;
        self.error.clear();
        if let Some(picker) = self.picker.take() {
            self.picker_key(picker, key, kube);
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
                self.kind = self.kind.other();
                self.clear_dependents(Type);
            }
            _ if self.field != Type => self.edit_input(|input| input.key(key)),
            _ => {}
        }
        Action::Stay
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.cancel_lookup();
    }
}

#[derive(Default)]
pub struct Picker {
    pub target_kind: Option<Kind>,
    pub filter: Input,
    pub selected: usize,
    pub error: Option<anyhow::Error>,
    choices: Vec<Choice>,
    deferred: Option<(Kubectl, Query)>,
}

impl Picker {
    fn populate(&mut self, result: Result<Vec<Choice>>, current: &str) {
        match result {
            Ok(choices) => {
                if self.filter.text.is_empty() {
                    self.selected = choices.iter().position(|c| c.value == current).unwrap_or(0);
                }
                self.choices = choices;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn filtered(&self) -> Vec<&Choice> {
        let query = self.filter.text.to_lowercase();
        self.choices
            .iter()
            .filter(|c| c.label.to_lowercase().contains(&query))
            .collect()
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
