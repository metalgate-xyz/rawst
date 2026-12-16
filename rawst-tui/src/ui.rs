//! Terminal rendering: layout, focus highlighting, mouse hit testing.

use std::time::Duration;

use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
    Frame,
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
    // The floating overlays: the recipe search and the save flow,
    // each over the center of the screen while it is the open
    // interaction.
    if app.recipe_search().is_some() {
        draw_recipe_search(app, f, f.area());
    }
    if settings_ui.row_filter.is_some() {
        draw_row_filter(settings_ui, f, f.area());
    }
    if let Some(flow) = app.save_flow() {
        draw_save_flow(flow, f, f.area());
    }
}

/// A centered floating area covering at most the given fraction of
/// the screen, the pattern the search and save overlays use.
fn floating_area(screen: Rect, width_pct: u16, height_items: u16) -> Rect {
    let w = (screen.width * width_pct / 100).max(20);
    let h = height_items.min(screen.height.saturating_sub(2));
    Rect {
        x: screen.x + (screen.width.saturating_sub(w)) / 2,
        y: screen.y + (screen.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

/// The recipe search overlay: the query line on top, the ranked
/// matches below (title, camera, film sim — the columns FTS ran
/// over), the highlighted one under the cursor. Enter loads, Esc
/// leaves nothing loaded.
fn draw_recipe_search(app: &mut App, f: &mut Frame, screen: Rect) {
    let Some(search) = app.recipe_search() else {
        return;
    };
    let area = floating_area(screen, 70, 16);
    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Find a recipe (Enter: load, Esc: cancel) ")
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let rows = Layout::vertical([
        Constraint::Length(1), // query line
        Constraint::Length(1), // match counter
        Constraint::Min(3),    // the hit list
    ])
    .split(inner);

    let query = format!("/{}▏", search.text);
    let query_para = Paragraph::new(query).style(Style::default().fg(Color::Cyan));
    f.render_widget(query_para, rows[0]);

    let counter = format!("{} matches", search.hits.len());
    let counter_style = if search.hits.is_empty() {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::reset()
    };
    let counter_para = Paragraph::new(counter)
        .style(counter_style)
        .alignment(Alignment::Right);
    f.render_widget(counter_para, rows[1]);

    let items: Vec<ListItem> = search
        .hits
        .iter()
        .map(|h| {
            // One line per hit: the title, then the identifying
            // columns so a title-only query still previews what each
            // match is.
            let cols = format!("{} · {} · {}", h.camera, h.sensor, h.film_simulation);
            let line = Line::from(vec![
                Span::styled(h.title.clone(), Style::default()),
                Span::styled(format!("  {cols}"), Style::default().fg(Color::DarkGray)),
            ]);
            ListItem::new(line)
        })
        .collect();
    let mut state = ListState::default();
    state.select(if search.cursor < 0 {
        None
    } else {
        Some(search.cursor as usize)
    });
    let list = List::new(items).highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rows[2], &mut state);
}

/// The row filter overlay (Storage mode, `/` on Sensor/Camera):
/// the query line on top, the matching entries of the row's DB
/// list below, the highlighted one under the cursor. Enter applies,
/// Esc leaves the value untouched.
fn draw_row_filter(settings_ui: &mut SettingsUi, f: &mut Frame, screen: Rect) {
    let Some(filter) = settings_ui.row_filter.as_ref() else {
        return;
    };
    let area = floating_area(screen, 50, 14);
    f.render_widget(Clear, area);
    let row_label = settings_ui
        .rows
        .get(filter.row)
        .map(|r| r.label())
        .unwrap_or("choices");
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Filter {row_label} (Enter: apply, Esc: cancel) "))
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let rows = Layout::vertical([
        Constraint::Length(1), // query line
        Constraint::Length(1), // match counter
        Constraint::Min(3),    // the choice list
    ])
    .split(inner);

    let query = format!("/{}▏", filter.text);
    let query_para = Paragraph::new(query).style(Style::default().fg(Color::Cyan));
    f.render_widget(query_para, rows[0]);

    let counter = format!("{} matches", filter.matches.len());
    let counter_style = if filter.matches.is_empty() {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::reset()
    };
    let counter_para = Paragraph::new(counter)
        .style(counter_style)
        .alignment(Alignment::Right);
    f.render_widget(counter_para, rows[1]);

    let items: Vec<ListItem> = filter
        .matches
        .iter()
        .map(|&i| ListItem::new(filter.choices[i].clone()))
        .collect();
    let mut state = ListState::default();
    state.select(if filter.cursor < 0 {
        None
    } else {
        Some(filter.cursor as usize)
    });
    let list = List::new(items).highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rows[2], &mut state);
}

/// The save flow overlay: the title prompt with a typing cursor.
fn draw_save_flow(flow: &app::SaveFlow, f: &mut Frame, screen: Rect) {
    let area = floating_area(screen, 50, 7);
    f.render_widget(Clear, area);
    let (title, body, style) = match flow {
        app::SaveFlow::Title(text) => (
            " Save recipe: type a title ",
            format!("title: {text}▏"),
            Style::default().fg(Color::Yellow),
        ),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(style);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let para = Paragraph::new(body).style(style);
    f.render_widget(para, inner);
}

/// The pane title's mode label: Camera, Recipe, or Storage with its
/// submode (`f` toggles Free from Caps).
fn mode_label(mode: &app::Mode) -> String {
    match mode {
        app::Mode::Storage(pane) => match pane.submode {
            app::StorageSubmode::Free => "Storage free".to_string(),
            app::StorageSubmode::Caps => "Storage caps".to_string(),
        },
        other => other.title().to_string(),
    }
}

fn pane_border(app: &App, pane: Focus) -> Style {
    if app.focus == pane {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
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
            let para = Paragraph::new(reason.as_str()).style(Style::default().fg(Color::Red));
            f.render_widget(para, inner);
        }
        (PreviewState::Pending { .. }, false) => {
            let para = Paragraph::new("converting...").style(Style::default().fg(Color::DarkGray));
            f.render_widget(para, inner);
        }
        (PreviewState::Ready { .. }, _)
        | (PreviewState::Pending { .. }, true)
        | (PreviewState::Idle, true) => {
            f.render_stateful_widget(
                ratatui_image::StatefulImage::new().resize(ratatui_image::Resize::Scale(None)),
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
                let body = if *is_dir {
                    format!("{name}/")
                } else {
                    name.clone()
                };
                ListItem::new(body)
            })
            .collect(),
        None => app
            .entries
            .iter()
            .map(|(name, is_dir)| {
                let body = if *is_dir {
                    format!("{name}/")
                } else {
                    name.clone()
                };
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
    let env = app.env(&settings_ui.caps);
    let displayed = app.displayed();
    // The metadata rows read the mode's identity: the loaded recipe's
    // metadata in Recipe, the storage session's in Storage, empty in
    // Camera.
    let meta = app.meta();
    let lines: Vec<Line> = settings_ui
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let value = match row.meta_field() {
                Some(crate::app::MetaField::Title) => meta.title.clone(),
                Some(crate::app::MetaField::Sensor) => meta.sensor.clone(),
                Some(crate::app::MetaField::Camera) => meta.camera.clone(),
                None => row.render(&displayed, &settings_ui.caps),
            };
            // A `*` marks a row a snap moved onto the attached
            // body's vocabulary; editing the row clears it.
            let marker = if app.focus == Focus::Settings && i == settings_ui.selected {
                "> "
            } else {
                "  "
            };
            let label = row.label();
            let snapped = if app.row_is_snapped(label) {
                "*"
            } else {
                ""
            };
            let text = format!("{marker}{:<20} {}{snapped}", label, value);
            // Dark means one thing: the one editability rule refuses
            // the row in this mode — the pane is disabled (Camera
            // without a session or a loaded image, Storage's Caps
            // submode without a camera), a caps-refused row in a
            // caps-scoped mode, a metadata row outside Storage, or
            // Output format in Storage (never part of a recipe).
            let style = if app::row_is_editable(&app.mode, row.as_ref(), &env) {
                Style::default()
            } else {
                Style::default().fg(Color::DarkGray)
            };
            Line::styled(text, style)
        })
        .collect();

    let mode = mode_label(&app.mode);
    // The title names the state the pane waits for: Camera needs a
    // loaded image and an attached camera; Storage's Caps submode
    // needs the camera; Recipe and Storage free work detached.
    let pane_open = app::pane_enabled(&app.mode, &env);
    let title = if pane_open {
        format!(" Settings ({mode} mode, Left/Right to change) ")
    } else {
        match &app.mode {
            app::Mode::Camera => {
                if connected {
                    format!(" Settings ({mode} mode, load an image to edit) ")
                } else {
                    format!(" Settings ({mode} mode, attach a camera and load an image) ")
                }
            }
            _ => format!(" Settings ({mode} mode, attach a camera to edit) "),
        }
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(pane_border(app, Focus::Settings));
    let para = Paragraph::new(lines).block(block);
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
                format!(
                    " {} {current} ({}s)",
                    app::spinner(*started),
                    started.elapsed().as_secs()
                )
            }
            (_, PreviewState::Pending { name, started }) => {
                format!(
                    " {} preview {name} ({}s)",
                    app::spinner(*started),
                    started.elapsed().as_secs()
                )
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
    // unmistakable. The recipe search and the save flow are floating
    // panes instead and never take the line.
    if let Some(filter) = &app.file_filter {
        let span = format!(" find: {}▏(Enter: open, Esc: cancel)", filter.text,);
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
            .map(|r| r.label())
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
        " a: attach | d: detach | m: mode | Tab: pane | Up/Down: move | Enter: open | Left/Right: edit | /: type value | f: free/caps | p: preview | c: convert | r: field | R: all | s: save | q: quit"
    } else if area.width >= 100 {
        " a attach | d detach | m mode | Tab | Up/Down | Enter | Left/Right | / type | p prev | c conv | r/R reset | s save | q"
    } else {
        " a attach | d detach | m mode | Tab | / type | p prev | c conv | r/R reset | q"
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
                        let values = app.send_values(settings_ui);
                        if let Some(path) = app.request_preview() {
                            let _ = cmd_tx.send(WorkerCommand::Preview(path, values));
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
                    let values = app.send_values(settings_ui);
                    if let Some(path) = app.request_preview() {
                        let _ = cmd_tx.send(WorkerCommand::Preview(path, values));
                    }
                }
                Focus::Settings => settings_ui.move_selection(-1),
            };
        }
        crossterm::event::MouseEventKind::ScrollDown => {
            match app.focus {
                Focus::Files => {
                    app.move_selection(1);
                    let values = app.send_values(settings_ui);
                    if let Some(path) = app.request_preview() {
                        let _ = cmd_tx.send(WorkerCommand::Preview(path, values));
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
