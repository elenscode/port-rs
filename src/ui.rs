use ratatui::{
    Frame,
    layout::{
        Constraint::{Fill, Length, Min},
        Layout, Rect,
    },
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Clear, List, ListState, Padding, Paragraph, Row, Table, TableState, Wrap,
    },
};
use unicode_width::UnicodeWidthStr;

use crate::{
    access::AccessError,
    app::{App, Dialog, Focus},
    config::Kind,
    editor::{Editor, Field, Input, Picker},
    forward::Status,
    kube::Permission,
};

const ACCENT: Color = Color::LightCyan;
const MUTED: Color = Color::DarkGray;
const SELECTED: Color = Color::Rgb(30, 58, 76);
const INACTIVE: Color = Color::Rgb(39, 44, 55);
const ERROR: Color = Color::LightRed;

fn panel(title: &str, active: bool) -> Block<'static> {
    let color = if active { ACCENT } else { MUTED };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(
            format!(" {title} ")
                .fg(if active { ACCENT } else { Color::Gray })
                .bold(),
        )
}

fn popup(frame: &mut Frame, title: &str, width: u16, height: u16) -> Rect {
    let area = frame.area().centered(Length(width), Length(height));
    let block = panel(title, true).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    inner
}

fn badge(status: Status, max_retries: u8) -> Span<'static> {
    match status {
        Status::Stopped => "○ Stopped".fg(MUTED),
        Status::Starting => "◌ Starting".yellow(),
        Status::Running => "● Running".light_green(),
        Status::Retrying(n) if max_retries > 9 => format!("↻ {n}/{max_retries}").yellow(),
        Status::Retrying(n) => format!("↻ Retry {n}/{max_retries}").yellow(),
        Status::Failed => "× Failed".fg(ERROR),
        Status::Stopping => "◌ Stopping".yellow(),
    }
}

pub fn too_small(area: Rect) -> bool {
    area.width < 40 || area.height < 13
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if too_small(area) {
        frame.render_widget(
            Paragraph::new("Resize to 40 × 13 or larger\nCtrl+C to quit").fg(ACCENT),
            area,
        );
        return;
    }
    let show_logs = area.height >= 20;
    let log_height = if show_logs {
        (area.height / 4).min(10)
    } else {
        0
    };
    let [header, body, info, logs, footer] =
        Layout::vertical([Length(1), Min(4), Length(2), Length(log_height), Length(2)]).areas(area);
    let mut running = 0;
    let mut failed = 0;
    for f in app.config.profiles.iter().flat_map(|p| &p.forwards) {
        match app.manager.status(f.id) {
            Status::Running => running += 1,
            Status::Failed => failed += 1,
            _ => {}
        }
    }
    let issues = app.manager.access_log.len();
    frame.render_widget(
        Line::from(vec![
            " port-rs ".black().on_light_cyan().bold(),
            if area.width >= 84 {
                "  Kubernetes port forwarding  ".fg(MUTED)
            } else {
                " ".into()
            },
            if area.width < 55 {
                format!("{running} up  ").light_green()
            } else {
                format!("● {running} running   ").light_green()
            },
            format!("× {failed} failed").fg(if failed == 0 { MUTED } else { ERROR }),
            format!("  w Access {issues}").fg(if issues == 0 { MUTED } else { Color::Yellow }),
        ]),
        header,
    );
    if body.width >= 76 {
        let [left, right] =
            Layout::horizontal([Length((body.width / 4).min(32)), Fill(1)]).areas(body);
        profiles(frame, app, left);
        forwards(frame, app, right);
    } else if app.focus == Focus::Profiles {
        profiles(frame, app, body);
    } else {
        forwards(frame, app, body);
    }
    details(frame, app, info);
    if show_logs {
        log_panel(frame, app, logs, None, false);
    }
    let hints = if area.width >= 78 {
        " a Add   e Edit   d Delete   Space Toggle   r Restart   l Logs   Tab Focus\n s Start profile   x Stop profile   ↑↓ Move   ? Help   q Quit"
    } else {
        " a Add  Tab Focus  Space Toggle  ? Help\n s Start profile  x Stop profile  q Quit"
    };
    if app.message.is_empty() {
        frame.render_widget(Paragraph::new(hints).fg(ACCENT), footer);
    } else {
        frame.render_widget(
            Paragraph::new(app.message.as_str())
                .fg(ERROR)
                .wrap(Wrap { trim: true }),
            footer,
        );
    }
    match &app.dialog {
        Dialog::Main => {}
        Dialog::Help => help(frame, app),
        Dialog::Edit(editor) => form(frame, editor),
        Dialog::Delete(text) => {
            let inner = popup(frame, "Confirm deletion", 62, 7);
            let [message, hint] = Layout::vertical([Min(1), Length(1)]).areas(inner);
            frame.render_widget(
                Paragraph::new(format!("Delete {text}?")).wrap(Wrap { trim: true }),
                message,
            );
            frame.render_widget(Line::from("y Delete    n / Esc Cancel").fg(ERROR), hint);
        }
        Dialog::Logs(offset) | Dialog::AccessLogs(offset) => {
            let access = matches!(app.dialog, Dialog::AccessLogs(_));
            let offset = *offset;
            frame.render_widget(Clear, area);
            let [detail, rect, hint] =
                Layout::vertical([Length(if access { 0 } else { 2 }), Min(1), Length(1)])
                    .areas(area);
            if !access {
                details(frame, app, detail);
            }
            let actual = log_panel(frame, app, rect, Some(offset), access);
            app.dialog = if access {
                Dialog::AccessLogs(actual)
            } else {
                Dialog::Logs(actual)
            };
            frame.render_widget(
                Line::from(" ↑↓ Scroll  End Latest  Esc Back").fg(ACCENT),
                hint,
            );
        }
    }
}

fn profiles(frame: &mut Frame, app: &App, area: Rect) {
    let active = app.focus == Focus::Profiles;
    let rows = app.config.profiles.iter().map(|p| {
        let n = p
            .forwards
            .iter()
            .filter(|f| app.manager.status(f.id) == Status::Running)
            .count();
        Row::new([p.name.clone(), format!("{n}/{}", p.forwards.len())])
    });
    let table = Table::new(rows, [Fill(1), Length(6)])
        .block(panel("Profiles", active))
        .highlight_symbol("▸ ")
        .row_highlight_style(
            Style::new()
                .bg(if active { SELECTED } else { INACTIVE })
                .bold(),
        );
    frame.render_stateful_widget(
        table,
        area,
        &mut TableState::default().with_selected(app.profile_idx),
    );
}

fn forwards(frame: &mut Frame, app: &App, area: Rect) {
    let active = app.focus == Focus::Forwards;
    let profile = app.profile();
    let block = panel(&format!("Forwards · {}", profile.name), active);
    if profile.forwards.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let text = if active {
            "No forwards yet\nPress a to add a Service or Pod"
        } else {
            "No forwards yet\nTab to focus, then a to add"
        };
        frame.render_widget(
            Paragraph::new(text).centered().fg(Color::Gray),
            inner.centered_vertically(Length(2)),
        );
        return;
    }
    let show_target = area.width >= 54;
    let mut columns = vec![Fill(2)];
    let mut labels = vec!["NAME"];
    if show_target {
        columns.push(Fill(3));
        labels.push("TARGET");
    }
    columns.extend([Length(12), Length(11)]);
    labels.extend(["LOCAL:REMOTE", "STATUS"]);
    let rows = profile.forwards.iter().map(|f| {
        let kind = if f.kind == Kind::Service {
            "svc"
        } else {
            "pod"
        };
        let mut cells = vec![Span::raw(&f.name)];
        if show_target {
            cells.push(Span::raw(format!("{kind}/{}", f.target)));
        }
        cells.push(Span::raw(format!("{}:{}", f.local_port, f.remote_port)));
        cells.push(badge(app.manager.status(f.id), f.max_retries));
        Row::new(cells)
    });
    let table = Table::new(rows, columns)
        .header(Row::new(labels).fg(Color::Gray).bold())
        .block(block)
        .highlight_symbol("▸ ")
        .row_highlight_style(Style::new().bg(if active { SELECTED } else { INACTIVE }));
    frame.render_stateful_widget(
        table,
        area,
        &mut TableState::default().with_selected(app.forward_idx),
    );
}

fn details(frame: &mut Frame, app: &App, area: Rect) {
    let Some(f) = app.selected() else {
        frame.render_widget(
            Paragraph::new(
                " Tab   Switch profiles / forwards\n F2    Browse resources while editing",
            )
            .fg(Color::Gray),
            area,
        );
        return;
    };
    let lines = vec![
        Line::from(vec![
            " Context  ".fg(ACCENT),
            f.context.as_str().into(),
            "   Namespace  ".fg(ACCENT),
            f.namespace.as_str().into(),
        ]),
        Line::from(vec![
            " Local    ".fg(ACCENT),
            format!(
                "127.0.0.1:{}  →  {}/{}:{}",
                f.local_port,
                f.kind.resource(),
                f.target,
                f.remote_port
            )
            .into(),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines), area);
}

fn log_panel(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    offset: Option<usize>,
    access: bool,
) -> usize {
    let (title, logs) = if access {
        (
            "Access log · all profiles · UTC",
            Some(&app.manager.access_log),
        )
    } else {
        (
            "Logs · UTC",
            app.selected()
                .and_then(|f| app.manager.session(f.id))
                .map(|s| &s.logs),
        )
    };
    let block = panel(title, offset.is_some()).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(logs) = logs.filter(|logs| !logs.is_empty()) else {
        let message = if access {
            "No access warnings or errors"
        } else {
            "No activity"
        };
        frame.render_widget(Line::from(message).fg(MUTED), inner);
        return 0;
    };
    let lines: Vec<_> = logs
        .iter()
        .rev()
        .take(if offset.is_none() {
            inner.height as usize
        } else {
            usize::MAX
        })
        .rev()
        .map(|s| {
            let line = Line::from(s.as_str());
            if s.contains("[WARN]") {
                line.fg(Color::Yellow)
            } else if s.contains("[ERROR]") {
                line.fg(ERROR)
            } else {
                line
            }
        })
        .collect();
    let widget = Paragraph::new(lines).wrap(Wrap { trim: false });
    let bottom = widget
        .line_count(inner.width)
        .saturating_sub(inner.height as usize);
    let offset = offset.unwrap_or_default().min(bottom);
    frame.render_widget(widget.scroll(((bottom - offset) as u16, 0)), inner);
    offset
}

fn help(frame: &mut Frame, app: &App) {
    let inner = popup(frame, "Keyboard · any key to return", 72, 16);
    frame.render_widget(Paragraph::new(format!(
        "Tab         Switch profiles / forwards\n↑ ↓ or j k  Select a row\na e d       Add, edit, delete focused row\nSpace / r   Toggle / restart forward\ns / x       Start / stop profile\nl / w       Forward logs / access warnings and errors\nq / Ctrl+C  Stop all and quit\n\nFORM   Tab / Shift+Tab move   F2 browse   F5 recheck permissions\n       Space toggle Service / Pod\n       Ctrl+U clear   Enter save\n       Esc cancel\n\nConfig  {}", app.path.display()
    )).wrap(Wrap { trim:false }), inner);
}

fn permission_line(editor: &Editor, width: u16) -> Line<'static> {
    let Some(result) = editor.permissions() else {
        return Line::from("Checking permissions…").fg(MUTED);
    };
    let compact = width < 59;
    let badge = |permission| match permission {
        Permission::Allowed => if compact { "Yes" } else { "Allowed" }.light_green(),
        Permission::Denied => if compact { "No" } else { "Denied" }.light_red(),
        Permission::Unknown => if compact { "?" } else { "Unknown" }.yellow(),
    };
    Line::from(vec![
        if compact { "Svc " } else { "Services " }.into(),
        badge(result.services),
        if compact { "  Pod " } else { "  Pods " }.into(),
        badge(result.pods),
        if compact { "  Fwd " } else { "  Forward " }.into(),
        badge(result.port_forward),
        if compact { "  F5" } else { "  F5 Recheck" }.fg(ACCENT),
    ])
}

fn form(frame: &mut Frame, editor: &Editor) {
    let action = if editor.editing { "Edit" } else { "Add" };
    let subject = if editor.profile { "profile" } else { "forward" };
    let inner = popup(
        frame,
        &format!("{action} {subject}"),
        70,
        if editor.profile { 8 } else { 18 },
    );
    let rows = editor.fields().len() as u16;
    let [fields, extra, help] = Layout::vertical([Length(rows), Min(1), Length(2)]).areas(inner);
    let mut cursor = None;
    for (i, &field) in editor.fields().iter().enumerate() {
        let rect = Rect::new(fields.x, fields.y + i as u16, fields.width, 1);
        let [label, input, hint] = Layout::horizontal([Length(13), Min(1), Length(4)]).areas(rect);
        let active = editor.field == field;
        let color = if active { ACCENT } else { Color::Gray };
        frame.render_widget(Line::from(field.label()).fg(color), label);
        if field == Field::Type {
            let text = if editor.kind == Kind::Service {
                "● Service  ○ Pod"
            } else {
                "○ Service  ● Pod"
            };
            frame.render_widget(
                Paragraph::new(text)
                    .fg(color)
                    .bg(if active { SELECTED } else { INACTIVE }),
                input,
            );
        } else {
            let pos = input_line(frame, editor.input(field), input, active);
            if active {
                cursor = Some(pos);
            }
        }
        if field.searchable() {
            frame.render_widget(Line::from(" F2").fg(color), hint);
        }
    }
    let extra = if editor.picker.is_none()
        && editor.permission_namespace().is_some()
        && (editor.error.is_empty() || extra.height > 1)
    {
        let [permissions, rest] = Layout::vertical([Length(1), Min(0)]).areas(extra);
        frame.render_widget(permission_line(editor, permissions.width), permissions);
        rest
    } else {
        extra
    };
    if !editor.error.is_empty() {
        frame.render_widget(
            Paragraph::new(editor.error.as_str())
                .fg(ERROR)
                .wrap(Wrap { trim: true }),
            extra,
        );
    } else if editor.loading() && editor.picker.is_none() {
        frame.render_widget(Line::from("Reading kubectl context…").fg(MUTED), extra);
    } else if !editor.profile && extra.height > 0 {
        let preview = format!(
            "127.0.0.1:{} → {}/{}:{}",
            editor.value(Field::Local),
            editor.kind.resource(),
            editor.value(Field::Target),
            editor.value(Field::Remote)
        );
        frame.render_widget(
            Paragraph::new(preview)
                .fg(Color::Gray)
                .wrap(Wrap { trim: false }),
            extra.centered_vertically(Length(2)),
        );
    }
    let shortcuts = if editor.profile {
        "Ctrl+U Clear\nEnter Save   Esc Cancel"
    } else if editor.field == Field::Type {
        "F2 Browse targets   Space Change type\nEnter Save   Esc Cancel"
    } else if editor.field == Field::Target {
        "F2 Browse Services / Pods   Tab Next\nEnter Save   Esc Cancel"
    } else if editor.field == Field::Remote {
        "F2 Browse TCP ports   Tab Next\nEnter Save   Esc Cancel"
    } else if editor.field == Field::MaxRetries {
        "0-255 (0 = no retry)   Ctrl+U Clear\nEnter Save   Esc Cancel"
    } else if editor.field == Field::Local {
        "Tab Max retries   Ctrl+U Clear\nEnter Save   Esc Cancel"
    } else {
        "F2 Browse   Tab Next   Ctrl+U Clear\nEnter Save   Esc Cancel"
    };
    frame.render_widget(Paragraph::new(shortcuts).fg(ACCENT), help);
    if let Some(picker) = &editor.picker {
        choices(frame, editor, picker);
    } else if let Some(pos) = cursor {
        frame.set_cursor_position(pos);
    }
}

fn input_line(frame: &mut Frame, input: &Input, area: Rect, active: bool) -> (u16, u16) {
    let x = UnicodeWidthStr::width(&input.text[..input.cursor]) as u16;
    let scroll = if active {
        x.saturating_sub(area.width.saturating_sub(1))
    } else {
        0
    };
    frame.render_widget(
        Paragraph::new(input.text.as_str())
            .bg(if active { SELECTED } else { INACTIVE })
            .scroll((0, scroll)),
        area,
    );
    (area.x.saturating_add(x - scroll), area.y)
}

fn choices(frame: &mut Frame, editor: &Editor, picker: &Picker) {
    let title = match picker.target_kind {
        Some(Kind::Service) => "Find Services".to_owned(),
        Some(Kind::Pod) => "Find Pods".to_owned(),
        None => match editor.field {
            Field::Context => "Find Context · * kubectl current".to_owned(),
            Field::Remote => format!(
                "TCP ports · {}/{}",
                editor.kind.resource(),
                editor.value(Field::Target)
            ),
            field => format!("Find {}", field.label()),
        },
    };
    let inner = popup(frame, &title, 64, 16);
    let scoped = picker.target_kind.is_some() || editor.field == Field::Remote;
    let show_permissions =
        editor.permission_namespace().is_some() && (scoped || editor.field == Field::Namespace);
    let [scope, filter, list, permissions, help] = Layout::vertical([
        Length(u16::from(scoped)),
        Length(1),
        Min(1),
        Length(u16::from(show_permissions)),
        Length(1),
    ])
    .areas(inner);
    if show_permissions {
        frame.render_widget(permission_line(editor, permissions.width), permissions);
    }
    if scoped {
        frame.render_widget(
            Line::from(format!(
                "{} · {}",
                editor.value(Field::Context),
                editor.value(Field::Namespace)
            ))
            .fg(Color::Gray),
            scope,
        );
    }
    let cursor = input_line(frame, &picker.filter, filter, true);
    frame.set_cursor_position(cursor);
    let mut items = picker.filtered().peekable();
    if editor.loading() {
        frame.render_widget(Paragraph::new("Loading…").fg(MUTED), list);
    } else if let Some(error) = &picker.error {
        let (message, color) = match error.downcast_ref::<AccessError>() {
            Some(issue) => (
                format!(
                    "{}\n\n{}\n\nMain menu: w Access log",
                    issue.message, issue.hint
                ),
                if issue.warning { Color::Yellow } else { ERROR },
            ),
            None => (format!("{error:#}"), ERROR),
        };
        frame.render_widget(
            Paragraph::new(message).fg(color).wrap(Wrap { trim: true }),
            list,
        );
    } else if items.peek().is_none() {
        let message = if editor.field == Field::Remote && picker.filter.text.is_empty() {
            "No TCP ports declared. Press Esc to enter a port manually."
        } else {
            "No matches. Esc to enter manually."
        };
        frame.render_widget(Paragraph::new(message).wrap(Wrap { trim: true }), list);
    } else {
        let widget = List::new(items.map(|c| c.label.as_str()))
            .highlight_symbol("▸ ")
            .highlight_style(Style::new().bg(SELECTED));
        frame.render_stateful_widget(
            widget,
            list,
            &mut ListState::default().with_selected(Some(picker.selected)),
        );
    }
    let shortcuts = match picker.target_kind {
        Some(Kind::Service) => "Tab Pods   Enter Ports   Esc Back",
        Some(Kind::Pod) => "Tab Services   Enter Ports   Esc Back",
        None => "Type to filter   Enter Use   Esc Back",
    };
    frame.render_widget(Line::from(shortcuts).fg(ACCENT), help);
}
