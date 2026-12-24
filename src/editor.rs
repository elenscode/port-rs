use std::{collections::HashMap, future::pending, time::Duration};

use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::{
    access::AccessError,
    config::{Forward, Kind, default_max_retries, validate_resource},
    kube::{Choice, Kubectl, Permissions, Query},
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
    MaxRetries,
}

use Field::*;

const FIELDS: [Field; 8] = [
    Name, Context, Namespace, Type, Target, Remote, Local, MaxRetries,
];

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
            MaxRetries => "Max retries",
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
    inputs: [Input; FIELDS.len()],
    task: Option<JoinHandle<Result<Vec<Choice>>>>,
    inherited_namespace: bool,
    checks: NamespaceChecks,
}

// The cache belongs to one editor and is discarded when the context changes.
#[derive(Default)]
struct NamespaceChecks {
    confirmed: bool,
    results: HashMap<String, Permissions>,
    pending: Option<(String, JoinHandle<Permissions>)>,
}

impl NamespaceChecks {
    fn cancel(&mut self) {
        if let Some((_, task)) = self.pending.take() {
            task.abort();
        }
    }

    fn request(&mut self, kube: &Kubectl, context: &str, namespace: Option<&str>) {
        if self.pending.as_ref().map(|(ns, _)| ns.as_str()) == namespace {
            return;
        }
        self.cancel();
        let Some(ns) = namespace.filter(|ns| !self.results.contains_key(*ns)) else {
            return;
        };
        let kube = kube.clone();
        let context = context.to_owned();
        let namespace = ns.to_owned();
        let task = tokio::spawn(async move {
            // Let the cursor settle before running three kubectl processes.
            tokio::time::sleep(Duration::from_millis(300)).await;
            kube.permissions(&context, &namespace).await
        });
        self.pending = Some((ns.to_owned(), task));
    }

    async fn receive(&mut self) {
        let Some((ns, task)) = &mut self.pending else {
            return pending().await;
        };
        let permissions = task.await.unwrap_or_default();
        self.results.insert(ns.clone(), permissions);
        self.pending = None;
    }
}

impl Drop for NamespaceChecks {
    fn drop(&mut self) {
        self.cancel();
    }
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
        let mut inputs: [Input; FIELDS.len()] = Default::default();
        if let Some(f) = f {
            inputs[Name as usize] = Input::new(&f.name);
            inputs[Context as usize] = Input::new(&f.context);
            inputs[Namespace as usize] = Input::new(&f.namespace);
            inputs[Target as usize] = Input::new(&f.target);
            inputs[Remote as usize] = Input::new(f.remote_port.to_string());
            inputs[Local as usize] = Input::new(f.local_port.to_string());
        }
        let max_retries = f.map_or_else(default_max_retries, |f| f.max_retries);
        inputs[MaxRetries as usize] = Input::new(max_retries.to_string());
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
            checks: NamespaceChecks::default(),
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
            max_retries: self
                .value(MaxRetries)
                .parse()
                .ok()
                .context("Max retries must be 0-255")?,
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

    pub fn permission_namespace(&self) -> Option<&str> {
        if self.value(Context).is_empty() {
            return None;
        }
        let ns = if self.field == Namespace
            && let Some(picker) = &self.picker
        {
            picker.selected_choice()?.value.as_str()
        } else if self.checks.confirmed {
            self.value(Namespace)
        } else {
            return None;
        };
        validate_resource("Namespace", ns, false).ok().map(|_| ns)
    }

    pub fn permissions(&self) -> Option<Permissions> {
        self.checks
            .results
            .get(self.permission_namespace()?)
            .copied()
    }

    pub async fn receive(&mut self, kube: &Kubectl) -> Option<AccessError> {
        let ns = self.permission_namespace().map(str::to_owned);
        self.checks.request(
            kube,
            self.inputs[Context as usize].text.trim(),
            ns.as_deref(),
        );
        let result = tokio::select! {
            _ = self.checks.receive() => return None,
            result = async {
                match &mut self.task {
                    Some(task) => task.await,
                    None => pending().await,
                }
            } => result,
        };
        let result = result.map_err(anyhow::Error::from).and_then(|r| r);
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
        if field == Context {
            self.checks = NamespaceChecks::default();
        }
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
            self.checks.confirmed = false;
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
                if let Some(choice) = picker.selected_choice() {
                    let field = if kind.is_some() { Target } else { self.field };
                    if self.value(field) != choice.value || kind.is_some_and(|k| k != self.kind) {
                        self.clear_dependents(field);
                    }
                    self.apply_choice(field, choice);
                    if field == Namespace {
                        self.checks.confirmed = true;
                    }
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
        if key.code == F(5) && !self.profile && (self.field == Namespace || self.checks.confirmed) {
            self.checks.confirmed = true;
            if let Some(ns) = self.permission_namespace().map(str::to_owned) {
                self.checks.cancel();
                self.checks.results.remove(&ns);
            }
            return Action::Stay;
        }
        if let Some(picker) = self.picker.take() {
            self.picker_key(picker, key, kube);
            return Action::Stay;
        }
        let index = self.field as usize;
        let len = self.fields().len();
        match key.code {
            Esc => return Action::Cancel,
            Enter => return Action::Save,
            Tab | Down | BackTab | Up => {
                let step = if matches!(key.code, Tab | Down) {
                    1
                } else {
                    len - 1
                };
                let next = FIELDS[(index + step) % len];
                if self.field == Namespace || next == Namespace {
                    self.checks.confirmed = true;
                }
                self.field = next;
            }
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

    pub fn filtered(&self) -> impl Iterator<Item = &Choice> {
        let query = self.filter.text.to_lowercase();
        self.choices
            .iter()
            .filter(move |c| query.is_empty() || c.label.to_lowercase().contains(&query))
    }

    fn selected_choice(&self) -> Option<&Choice> {
        if self.filter.text.is_empty() {
            self.choices.get(self.selected)
        } else {
            self.filtered().nth(self.selected)
        }
    }

    fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                if self.filtered().nth(self.selected + 1).is_some() {
                    self.selected += 1;
                }
            }
            _ => {
                self.filter.key(key);
                self.selected = 0;
            }
        }
    }
}
