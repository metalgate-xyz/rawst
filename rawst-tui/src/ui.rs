//! Terminal rendering: layout, focus highlighting, mouse hit testing.

use std::time::Duration;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
};

use crate::app::{self, App, Focus, JobState, PreviewState, SettingsUi, WorkerCommand};

pub fn draw(app: &mut App, settings_ui: &mut SettingsUi, f: &mut Frame) {
    let chunks = Layout::vertical([
        Constraint::Min(10),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .split(f.area());

    let cols = Layout::horizontal([
        Constraint::Percentage(30),
        Constraint::Percentage(40),
        Constraint::Percentage(30),
    ])
    .split(chunks[0]);

    draw_files(app, f, cols[0]);
    draw_preview(app, f, cols[1]);
    draw_settings(app, settings_ui, f, cols[2]);
    draw_status(app, settings_ui, f, chunks[1]);
    draw_help(f, chunks[2]);
}

fn pane_border(app: &App, pane: Focus) -> Style {
    if app.focus == pane {
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn camera_style(app: &App) -> Style {
    match &app.camera {
        crate::app::CameraState::Connected { .. } => Style::default().fg(Color::Green),
        crate::app::CameraState::Connecting => Style::default().fg(Color::Yellow),
        crate::app::CameraState::Failed { .. } => Style::default().fg(Color::Red),
        crate::app::CameraState::Disconnected => Style::default().fg(Color::DarkGray),
    }
}

fn draw_preview(app: &mut App, f: &mut Frame, area: Rect) {
    let title = match &app.preview {
        PreviewState::Idle => " Preview ".to_string(),
        PreviewState::Pending { name, .. } => format!(" Preview: {name} "),
        PreviewState::Ready { name } => format!(" Preview: {name} "),
        PreviewState::Failed(_) => " Preview ".to_string(),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(Color::DarkGray));
    f.render_widget(block, area);
    let inner = Block::default().borders(Borders::ALL).inner(area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    // The threaded protocol renders what it has and kickstarts a
    // background resize through its channel when the pane changed size.
    let has_image = app.preview_pane.protocol.protocol_type().is_some();
    match (&app.preview, has_image) {
        // Nothing ever previewed: explain the pane instead of leaving it blank.
        (PreviewState::Idle, false) => {
            let para = Paragraph::new("press 'p' on a RAF to preview")
                .style(Style::default().fg(Color::DarkGray));
            f.render_widget(para, inner);
        }
        (PreviewState::Failed(reason), _) => {
            let para = Paragraph::new(reason.as_str())
                .style(Style::default().fg(Color::Red));
            f.render_widget(para, inner);
        }
        (PreviewState::Pending { .. }, false) => {
            let para = Paragraph::new("converting...")
                .style(Style::default().fg(Color::DarkGray));
            f.render_widget(para, inner);
        }
        (PreviewState::Ready { .. }, _)
        | (PreviewState::Pending { .. }, true)
        | (PreviewState::Idle, true) => {
            f.render_stateful_widget(
                ratatui_image::StatefulImage::new()
                    .resize(ratatui_image::Resize::Scale(None)),
                inner,
                &mut app.preview_pane.protocol,
            );
        }
    }
}

fn draw_files(app: &mut App, f: &mut Frame, area: Rect) {
    // While a filter is open the query lives on the status line; the
    // title keeps only the directory.
    let title = Line::raw(format!(" Files: {} ", app.dir.display()));
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(pane_border(app, Focus::Files));

    // With a filter open the pane lists only its matches, in the
    // filter's ranked order; the cursor indexes that list.
    let items: Vec<ListItem> = match &app.file_filter {
        Some(filter) => filter
            .matches
            .iter()
            .filter_map(|i| app.entries.get(*i))
            .map(|(name, is_dir)| {
                let body = if *is_dir { format!("{name}/") } else { name.clone() };
                ListItem::new(body)
            })
            .collect(),
        None => app
            .entries
            .iter()
            .map(|(name, is_dir)| {
                let body = if *is_dir { format!("{name}/") } else { name.clone() };
                ListItem::new(body)
            })
            .collect(),
    };

    let mut state = ListState::default();
    state.select(if app.file_filter.is_some() || !app.entries.is_empty() {
        Some(app.selected)
    } else {
        None
    });
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().bg(Color::Blue).fg(Color::White));
    f.render_stateful_widget(list, area, &mut state);
    app.files_area = Some(area);
}

fn draw_settings(app: &mut App, settings_ui: &mut SettingsUi, f: &mut Frame, area: Rect) {
    let connected = app.camera.is_connected();
    let lines: Vec<Line> = settings_ui
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let value = (row.render)(&app.settings, &settings_ui.caps);
            let marker = if app.focus == Focus::Settings && i == settings_ui.selected {
                "> "
            } else {
                "  "
            };
            let text = format!("{marker}{:<20} {}", row.label, value);
            // Read-only rows render darker than the rest: they show
            // the as-shot state and refuse edits, so the dim color
            // warns before a keypress does.
            let style = if row.read_only {
                Style::default().fg(Color::DarkGray)
            } else {
                Style::default()
            };
            Line::styled(text, style)
        })
        .collect();

    let title = if connected {
        " Settings (Left/Right to change) "
    } else {
        " Settings (attach a camera to edit) "
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(pane_border(app, Focus::Settings));
    let dim = if connected {
        Style::default()
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let para = Paragraph::new(lines).style(dim).block(block);
    f.render_widget(para, area);
    app.settings_area = Some(area);
}

fn draw_status(app: &App, settings_ui: &SettingsUi, f: &mut Frame, area: Rect) {
    // A running operation replaces the ready line: spinner, what is
    // running, elapsed seconds, and the force-quit hint if the user
    // pressed q meanwhile.
    if app.camera_busy() {
        let mut text = match (&app.job, &app.preview) {
            (JobState::Running { current, started }, _) => {
                format!(" {} {current} ({}s)", app::spinner(*started), started.elapsed().as_secs())
            }
            (_, PreviewState::Pending { name, started }) => {
                format!(" {} preview {name} ({}s)", app::spinner(*started), started.elapsed().as_secs())
            }
            _ => " busy".to_string(),
        };
        if app.show_force_hint {
            text.push_str("  |  Ctrl+C: quit now");
        }
        let style = Style::default().fg(Color::Cyan);
        let para = Paragraph::new(text).style(style);
        f.render_widget(para, area);
        return;
    }
    // An open file filter takes the line, same as the settings prompt:
    // the typed query with a block cursor so the search state is
    // unmistakable.
    if let Some(filter) = &app.file_filter {
        let span = format!(
            " find: {}▏(Enter: open, Esc: cancel)",
            filter.text,
        );
        let para = Paragraph::new(span).style(Style::default().fg(Color::Cyan));
        f.render_widget(para, area);
        return;
    }

    // The `/` prompt takes the line: the row's label, the typed text,
    // and a cursor.
    if let Some(prompt) = &settings_ui.prompt {
        let label = settings_ui
            .rows
            .get(prompt.row)
            .map(|r| r.label)
            .unwrap_or("value");
        let span = format!(" {}: {}▏(Enter: apply, Esc: cancel) ", label, prompt.text);
        let para = Paragraph::new(span).style(Style::default().fg(Color::Yellow));
        f.render_widget(para, area);
        return;
    }
    let mut span = format!(
        " camera: {} | {} | out: {} ",
        app.camera.label(),
        app.job.status_line(),
        app.output_dir.display(),
    );
    // A refused request flashes its notice for a couple of seconds.
    if let Some((text, at)) = &app.warning {
        if at.elapsed() < Duration::from_secs(2) {
            span = format!(" {text} ");
        }
    }
    let para = Paragraph::new(span).style(camera_style(app));
    f.render_widget(para, area);
}

fn draw_help(f: &mut Frame, area: Rect) {
    let text = if area.width >= 140 {
        " a: attach | d: detach | Tab: pane | Up/Down: move | Enter: open | Left/Right: edit | /: type value | p: preview | c: convert | r: field | R: all | q: quit"
    } else if area.width >= 100 {
        " a: attach | d: detach | Tab | Up/Down | Enter | Left/Right | / type | p | c | r | R | q"
    } else {
        " a attach | d detach | Tab | / type | p prev | c conv | r/R reset | q quit"
    };
    let para = Paragraph::new(text).style(Style::default().fg(Color::DarkGray));
    f.render_widget(para, area);
}

/// Mouse handling: click focuses and selects, wheel scrolls, and inside the
/// settings pane the click column decides nothing (values change with the
/// keyboard or wheel over the row).
pub fn handle_mouse(
    app: &mut App,
    settings_ui: &mut SettingsUi,
    cmd_tx: &std::sync::mpsc::Sender<WorkerCommand>,
    col: u16,
    row: u16,
    kind: crossterm::event::MouseEventKind,
) {
    match kind {
        crossterm::event::MouseEventKind::Down(_) => {
            if let Some(area) = app.files_area {
                if area.contains((col, row).into()) {
                    app.focus = Focus::Files;
                    // With a filter open the pane shows its matches, so
                    // a click picks from the match list.
                    let len = app
                        .file_filter
                        .as_ref()
                        .map_or(app.entries.len(), |f| f.matches.len());
                    if let Some(i) = click_index(area, row, len) {
                        app.selected = i;
                        app.activate_file();
                        // Selecting with the mouse previews like the keyboard.
                        if let Some((path, settings)) = app.request_preview() {
                            let _ = cmd_tx.send(WorkerCommand::Preview(path, settings));
                        }
                    }
                }
            }
            if let Some(area) = app.settings_area {
                if area.contains((col, row).into()) {
                    app.focus = Focus::Settings;
                    if let Some(i) = click_index(area, row, settings_ui.len()) {
                        settings_ui.selected = i;
                    }
                }
            }
        }
        crossterm::event::MouseEventKind::ScrollUp => {
            match app.focus {
                Focus::Files => {
                    app.move_selection(-1);
                    if let Some((path, settings)) = app.request_preview() {
                        let _ = cmd_tx.send(WorkerCommand::Preview(path, settings));
                    }
                }
                Focus::Settings => settings_ui.move_selection(-1),
            };
        }
        crossterm::event::MouseEventKind::ScrollDown => {
            match app.focus {
                Focus::Files => {
                    app.move_selection(1);
                    if let Some((path, settings)) = app.request_preview() {
                        let _ = cmd_tx.send(WorkerCommand::Preview(path, settings));
                    }
                }
                Focus::Settings => settings_ui.move_selection(1),
            };
        }
        _ => {}
    }
}

/// Map a click row to a list index, accounting for the border and for the
/// list's own scroll offset (approximated by clamping).
fn click_index(area: Rect, row: u16, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let inner_top = area.y + 1;
    let inner_h = area.height.saturating_sub(2);
    if row < inner_top || row >= inner_top + inner_h {
        return None;
    }
    let rel = (row - inner_top) as usize;
    Some(rel.min(len - 1))
}
