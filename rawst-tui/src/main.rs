//! rawst-tui: pick RAF files, edit settings, convert on-camera.

mod app;
mod settings;
mod caps;
mod db;
mod log;
mod preview;
mod ui;

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use app::{App, CameraState, Focus, Mode, SettingsUi, WorkerCommand, WorkerEvent};

/// PageUp/PageDown step size in the recipe search list.
const PAGE: i32 = 10;

fn main() -> io::Result<()> {
    let start = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if !terminal::size().is_ok() {
        eprintln!("not a terminal");
        return Ok(());
    }
    log::init();
    log::line(
        "start",
        &format!(
            "cwd={} args={:?}",
            start.display(),
            std::env::args().skip(1).collect::<Vec<_>>()
        ),
    );

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
    std::thread::spawn(move || camera_worker(cmd_rx, event_tx));

    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal::enable_raw_mode()?;
    crossterm::execute!(
        io::stdout(),
        EnterAlternateScreen,
        event::EnableMouseCapture
    )?;
    let (preview_pane, resize_rx) = preview::PreviewPane::new();
    let (resized_tx, resized_rx) = mpsc::channel::<ratatui_image::thread::ResizeResponse>();
    std::thread::spawn(move || {
        for request in resize_rx {
            if let Ok(done) = request.resize_encode() {
                let _ = resized_tx.send(done);
            }
        }
    });
    let mut app = App::new(start, preview_pane);
    let mut settings_ui = SettingsUi::new();
    let res = run(
        &mut terminal,
        &mut app,
        &mut settings_ui,
        &cmd_tx,
        &event_rx,
        &resized_rx,
    );

    terminal::disable_raw_mode()?;
    crossterm::execute!(
        io::stdout(),
        LeaveAlternateScreen,
        event::DisableMouseCapture
    )?;
    let _ = res;
    // Close the camera session before the process dies: exit(0) kills
    // the worker thread without running its Camera drop, and an
    // unclosed session stays open on the camera. The worker replies
    // once CloseSession went out; the wait is bounded so an
    // unresponsive camera cannot hang the exit.
    let _ = cmd_tx.send(WorkerCommand::Quit);
    const QUIT_GRACE: Duration = Duration::from_secs(5);
    let _ = event_rx.recv_timeout(QUIT_GRACE);
    std::process::exit(0);
}

fn run(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    settings_ui: &mut SettingsUi,
    cmd_tx: &mpsc::Sender<WorkerCommand>,
    event_rx: &mpsc::Receiver<WorkerEvent>,
    resized_rx: &mpsc::Receiver<ratatui_image::thread::ResizeResponse>,
) -> io::Result<()> {
    loop {
        while let Ok(ev) = event_rx.try_recv() {
            ev.apply(app, settings_ui);
        }
        while let Ok(done) = resized_rx.try_recv() {
            let _ = app.preview_pane.protocol.update_resized_protocol(done);
        }
        terminal.draw(|f| ui::draw(app, settings_ui, f))?;

        // 100 ms keeps the spinner animating smoothly while idle.
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) => {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                handle_key(app, settings_ui, cmd_tx, &key);
            }
            Event::Mouse(mouse) => {
                ui::handle_mouse(
                    app,
                    settings_ui,
                    cmd_tx,
                    mouse.column,
                    mouse.row,
                    mouse.kind,
                );
            }
            _ => {}
        }

        if app.quit {
            return Ok(());
        }
    }
}

fn handle_key(
    app: &mut App,
    settings_ui: &mut SettingsUi,
    cmd_tx: &mpsc::Sender<WorkerCommand>,
    key: &event::KeyEvent,
) {
    // While the file pane's `/` filter is open, every key feeds it:
    // characters and Backspace edit the text, Up/Down and Enter act
    // within the matches, Esc closes it.
    if app.file_filter.is_some() {
        match key.code {
            KeyCode::Enter => {
                app.activate_file();
                if app.file_filter.is_none() {
                    auto_preview(app, settings_ui, cmd_tx);
                }
            }
            KeyCode::Esc => app.close_file_filter(),
            KeyCode::Backspace => {
                if let Some(f) = app.file_filter.as_mut() {
                    if f.text.is_empty() {
                        // Backspace on an empty query closes the
                        // filter, like Esc.
                        app.close_file_filter();
                    } else {
                        f.backspace(&app.entries);
                    }
                }
            }
            KeyCode::Up => {
                app.move_selection(-1);
                auto_preview(app, settings_ui, cmd_tx);
            }
            KeyCode::Down => {
                app.move_selection(1);
                auto_preview(app, settings_ui, cmd_tx);
            }
            // Ctrl+C stays the force-quit at any moment, including
            // mid-typing; every other character feeds the query.
            KeyCode::Char('c' | 'C') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                app.quit = true;
            }
            KeyCode::Char(c) => {
                if let Some(f) = app.file_filter.as_mut() {
                    f.push(c, &app.entries);
                }
                app.selected = 0;
            }
            _ => {}
        }
        return;
    }

    // While the recipe search is open in Recipe mode, every key feeds
    // it: characters and Backspace edit the query, Up/Down and Enter
    // act within the matches, Esc returns with nothing loaded.
    if app.recipe_search().is_some() {
        match key.code {
            KeyCode::Enter => app.load_highlighted_recipe(),
            KeyCode::Esc => app.close_recipe_search(),
            KeyCode::Backspace => {
                let rerun = 'q: {
                    let Some(search) = app.recipe_search_mut() else {
                        break 'q None;
                    };
                    if search.text.is_empty() {
                        // Backspace on an empty query closes the
                        // search, like Esc.
                        break 'q Some(None);
                    }
                    search.text.pop();
                    Some(Some(search.text.clone()))
                };
                match rerun {
                    Some(Some(query)) => {
                        // The DB read cannot overlap the search
                        // borrow; run it on the cloned query.
                        let hits = app.db.as_ref().map(|d| d.search(&query));
                        if let Some(search) = app.recipe_search_mut() {
                            search.apply_hits(hits.unwrap_or_default());
                        }
                    }
                    Some(None) => app.close_recipe_search(),
                    None => {}
                }
            }
            KeyCode::Up => {
                if let Some(search) = app.recipe_search_mut() {
                    search.move_cursor(-1);
                }
            }
            KeyCode::Down => {
                if let Some(search) = app.recipe_search_mut() {
                    search.move_cursor(1);
                }
            }
            // Page keys jump a screenful through the matches.
            KeyCode::PageUp => {
                if let Some(search) = app.recipe_search_mut() {
                    search.move_cursor(-PAGE);
                }
            }
            KeyCode::PageDown => {
                if let Some(search) = app.recipe_search_mut() {
                    search.move_cursor(PAGE);
                }
            }
            // Ctrl+C stays the force-quit at any moment, including
            // mid-typing; every other character feeds the query.
            KeyCode::Char('c' | 'C') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                app.quit = true;
            }
            KeyCode::Char(c) => {
                let query = match app.recipe_search_mut() {
                    Some(search) => {
                        search.text.push(c);
                        Some(search.text.clone())
                    }
                    None => None,
                };
                if let Some(query) = query {
                    // The DB read cannot overlap the search borrow.
                    let hits = app.db.as_ref().map(|d| d.search(&query));
                    if let Some(search) = app.recipe_search_mut() {
                        search.apply_hits(hits.unwrap_or_default());
                    }
                }
            }
            _ => {}
        }
        return;
    }

    // While the save flow is open, every key feeds it: characters
    // and Backspace edit the title, Enter submits, Esc cancels.
    if app.save_flow().is_some() {
        match key.code {
            KeyCode::Enter => match app.save_title_submit() {
                Ok(Some(title)) => {
                    app.warning = Some((format!("saved recipe {title:?}"), Instant::now()));
                }
                Ok(None) => {}
                Err(reason) => app.warning = Some((reason, Instant::now())),
            },
            KeyCode::Esc => app.cancel_save(),
            KeyCode::Backspace => app.save_title_backspace(),
            // Ctrl+C stays the force-quit at any moment.
            KeyCode::Char('c' | 'C') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                app.quit = true;
            }
            KeyCode::Char(c) => app.save_title_push(c),
            _ => {}
        }
        return;
    }

    // While the row filter is open (`/` on a list row: the
    // Sensor/Camera lists, or a value list scoped by the mode), every
    // key feeds it: characters and Backspace edit the query, Up/Down
    // and the page keys move the highlight (wrapping), Enter applies
    // it, Esc closes leaving the value untouched.
    if settings_ui.row_filter.is_some() {
        match key.code {
            KeyCode::Enter => {
                app.apply_row_filter(settings_ui);
            }
            KeyCode::Esc => settings_ui.row_filter = None,
            KeyCode::Backspace => {
                if let Some(filter) = settings_ui.row_filter.as_mut() {
                    filter.backspace();
                }
            }
            KeyCode::Up => {
                if let Some(filter) = settings_ui.row_filter.as_mut() {
                    filter.move_cursor(-1);
                }
            }
            KeyCode::Down => {
                if let Some(filter) = settings_ui.row_filter.as_mut() {
                    filter.move_cursor(1);
                }
            }
            KeyCode::PageUp => {
                if let Some(filter) = settings_ui.row_filter.as_mut() {
                    filter.move_cursor(-PAGE);
                }
            }
            KeyCode::PageDown => {
                if let Some(filter) = settings_ui.row_filter.as_mut() {
                    filter.move_cursor(PAGE);
                }
            }
            // Ctrl+C stays the force-quit at any moment, including
            // mid-typing; every other character feeds the query.
            KeyCode::Char('c' | 'C') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                app.quit = true;
            }
            KeyCode::Char(c) => {
                if let Some(filter) = settings_ui.row_filter.as_mut() {
                    filter.push(c);
                }
            }
            _ => {}
        }
        return;
    }

    // While the `/` prompt is open, every key feeds it: characters and
    // Backspace edit the text, Enter applies, Esc cancels, and nothing
    // else moves the panes.
    if settings_ui.prompt.is_some() {
        match key.code {
            KeyCode::Enter => {
                if let Err(text) = app.apply_prompt(settings_ui) {
                    app.warning = Some((format!("not a number: {text}"), Instant::now()));
                }
            }
            KeyCode::Esc => settings_ui.prompt = None,
            KeyCode::Backspace => {
                if let Some(prompt) = settings_ui.prompt.as_mut() {
                    prompt.backspace();
                }
            }
            KeyCode::Char(c) => {
                if let Some(prompt) = settings_ui.prompt.as_mut() {
                    prompt.push(c);
                }
            }
            _ => {}
        }
        return;
    }

    let connected = app.camera.is_connected();
    // Global keys: quit, camera session, pane focus. Everything else
    // routes through the mode.
    match key.code {
        KeyCode::Char('q') => {
            // Busy: quitting abandons a camera operation mid-flight, so
            // only hint at Ctrl+C instead of quitting. Ctrl+C is the
            // explicit "leave now" exit.
            if app.busy() {
                app.show_force_hint = true;
            } else {
                app.quit = true;
            }
        }
        KeyCode::Char('c' | 'C') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
            app.quit = true;
        }
        KeyCode::Char('a') | KeyCode::Char('A') => {
            if !connected && !matches!(app.camera, CameraState::Connecting) {
                app.camera = CameraState::Connecting;
                let _ = cmd_tx.send(WorkerCommand::Attach);
            }
        }
        KeyCode::Char('d') | KeyCode::Char('D') => {
            app.detach_camera();
            let _ = cmd_tx.send(WorkerCommand::Detach);
        }
        KeyCode::Char('c' | 'C') => {
            if connected {
                if let Some(input) = app.selected_raf() {
                    let name = input
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if app.start_job(name) {
                        let changes = app.send_values(settings_ui);
                        let job = app::Job {
                            input,
                            changes,
                            output_dir: app.output_dir.clone(),
                        };
                        let _ = cmd_tx.send(WorkerCommand::Convert(job));
                    }
                }
            }
        }
        KeyCode::Char('p') | KeyCode::Char('P') => {
            auto_preview(app, settings_ui, cmd_tx);
        }
        KeyCode::Char('o') | KeyCode::Char('O') => app.set_output_dir(),
        KeyCode::Tab | KeyCode::BackTab => app.toggle_focus(),
        KeyCode::Up => match app.focus {
            Focus::Files => {
                app.move_selection(-1);
                auto_preview(app, settings_ui, cmd_tx);
            }
            Focus::Settings => settings_ui.move_selection(-1),
        },
        KeyCode::Down => match app.focus {
            Focus::Files => {
                app.move_selection(1);
                auto_preview(app, settings_ui, cmd_tx);
            }
            Focus::Settings => settings_ui.move_selection(1),
        },
        // Everything below is the mode's business.
        _ => match &app.mode {
            Mode::Camera => camera_key(app, settings_ui, cmd_tx, key),
            Mode::Recipe(_) => recipe_key(app, settings_ui, cmd_tx, key),
            Mode::Storage(_) => storage_key(app, settings_ui, cmd_tx, key),
        },
    }
}

/// Camera mode's keys: `m` cycles, `/` and stepping edit the ordinary
/// rows and the output knob (with a camera attached), `r`/`R` reset
/// to the as-shot base.
fn camera_key(
    app: &mut App,
    settings_ui: &mut SettingsUi,
    cmd_tx: &mpsc::Sender<WorkerCommand>,
    key: &event::KeyEvent,
) {
    match key.code {
        KeyCode::Char('m') | KeyCode::Char('M') => app.cycle_mode(&settings_ui.caps),
        KeyCode::Char('r') => app.reset_field(settings_ui),
        KeyCode::Char('R') => app.reset_all(),
        KeyCode::Char('/') => match app.focus {
            Focus::Settings if !app.camera.is_connected() || app.loaded_file.is_none() => {
                let why = if app.camera.is_connected() {
                    "load an image to edit in Camera mode"
                } else {
                    "attach a camera and load an image to edit in Camera mode"
                };
                app.warning = Some((why.to_string(), Instant::now()));
            }
            Focus::Settings => {
                // The same open as Storage's: list rows filter over
                // their caps-scoped vocabulary, other rows take the
                // typed prompt.
                if !app.open_row_filter(settings_ui)
                    && !settings_ui.open_prompt(&app.displayed(), &app.meta())
                {
                    app.warning = Some(("no typed value for this row".to_string(), Instant::now()));
                }
            }
            Focus::Files => app.open_file_filter(),
        },
        KeyCode::Enter => match app.focus {
            Focus::Files => {
                app.activate_file();
                auto_preview(app, settings_ui, cmd_tx);
            }
            Focus::Settings => app.step_row(settings_ui, 1),
        },
        KeyCode::Left | KeyCode::Char('h') => {
            if let Focus::Settings = app.focus {
                app.step_row(settings_ui, -1);
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if let Focus::Settings = app.focus {
                app.step_row(settings_ui, 1);
            }
        }
        _ => {}
    }
}

/// Recipe mode's keys: `/` searches the DB (typing and navigation
/// are the dedicated block above), `m` cycles, `r`/`R` reset a
/// row's hand edits by reloading the recipe the metadata names
/// (`reset_base`). No row edits here: the pane picks a recipe;
/// stepping is a dark-row no-op.
fn recipe_key(
    app: &mut App,
    settings_ui: &mut SettingsUi,
    cmd_tx: &mpsc::Sender<WorkerCommand>,
    key: &event::KeyEvent,
) {
    match key.code {
        KeyCode::Char('m') | KeyCode::Char('M') => app.cycle_mode(&settings_ui.caps),
        KeyCode::Char('r') => app.reset_field(settings_ui),
        KeyCode::Char('R') => app.reset_all(),
        KeyCode::Char('/') => match app.focus {
            Focus::Settings => {
                if !app.open_recipe_search() {
                    app.warning = Some(("no settings DB".to_string(), Instant::now()));
                }
            }
            Focus::Files => app.open_file_filter(),
        },
        KeyCode::Enter => match app.focus {
            Focus::Files => {
                app.activate_file();
                auto_preview(app, settings_ui, cmd_tx);
            }
            Focus::Settings => app.step_row(settings_ui, 1),
        },
        _ => {}
    }
}

/// Storage mode's keys: Ctrl+S saves to the DB, `f` toggles the
/// Free/Caps submode, `r`/`R` reset to the mode's baseline,
/// stepping edits everything but the output knob, `m` cycles back
/// to Camera.
fn storage_key(
    app: &mut App,
    settings_ui: &mut SettingsUi,
    cmd_tx: &mpsc::Sender<WorkerCommand>,
    key: &event::KeyEvent,
) {
    match key.code {
        KeyCode::Char('m') | KeyCode::Char('M') => app.cycle_mode(&settings_ui.caps),
        KeyCode::Char('f') | KeyCode::Char('F') => {
            // Free -> Caps needs a camera (its vocabulary is the
            // attached body's); the refusal warns instead of
            // silently ignoring the key.
            if !app.toggle_storage_submode(&settings_ui.caps) {
                app.warning = Some((
                    "caps submode needs a camera".to_string(),
                    Instant::now(),
                ));
            }
        }
        KeyCode::Char('s' | 'S') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
            if !app.start_save() {
                app.warning = Some((
                    "Ctrl+S saves a recipe in Storage mode (needs a settings DB)".to_string(),
                    Instant::now(),
                ));
            }
        }
        KeyCode::Char('r') => app.reset_field(settings_ui),
        KeyCode::Char('R') => app.reset_all(),
        KeyCode::Char('/') => match app.focus {
            Focus::Settings => {
                // List rows (Sensor/Camera and the caps value lists
                // scoped by the mode) take the filter; every other
                // row takes the typed prompt.
                if !app.open_row_filter(settings_ui)
                    && !settings_ui.open_prompt(&app.displayed(), &app.meta())
                {
                    app.warning = Some(("no typed value for this row".to_string(), Instant::now()));
                }
            }
            Focus::Files => app.open_file_filter(),
        },
        KeyCode::Enter => match app.focus {
            Focus::Files => {
                app.activate_file();
                auto_preview(app, settings_ui, cmd_tx);
            }
            Focus::Settings => app.step_row(settings_ui, 1),
        },
        KeyCode::Left | KeyCode::Char('h') => {
            if let Focus::Settings = app.focus {
                app.step_row(settings_ui, -1);
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if let Focus::Settings = app.focus {
                app.step_row(settings_ui, 1);
            }
        }
        _ => {}
    }
}

/// Fire a preview for the highlighted RAF with the active mode's
/// values, if the camera is free. The values carry whatever the one
/// store holds (recipe overlay or hand edits) with caps-off rows
/// skipped.
fn auto_preview(app: &mut App, settings_ui: &mut SettingsUi, cmd_tx: &mpsc::Sender<WorkerCommand>) {
    let values = app.send_values(settings_ui);
    if let Some(path) = app.request_preview() {
        let _ = cmd_tx.send(WorkerCommand::Preview(path, values));
    }
}

/// Owns the camera session for its whole lifetime. The UI sends
/// commands; the worker replies with events. A USB failure while a
/// session is open drops the session and is reported as a lost camera
/// on the next command. A panic in a command handler is caught and
/// reported the same way, so the pane explains the death instead of
/// the thread vanishing silently.
fn camera_worker(cmds: mpsc::Receiver<WorkerCommand>, events: mpsc::Sender<WorkerEvent>) {
    let mut camera: Option<rawst_link::Camera> = None;
    while let Ok(cmd) = cmds.recv() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle_command(cmd, &mut camera, &events);
        }));
        if let Err(panic) = result {
            let reason = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "worker panicked".to_string());
            log::line("worker", &format!("panic: {reason}"));
            camera = None;
            let _ = events.send(WorkerEvent::Lost(format!("worker panicked: {reason}")));
        }
    }
}

fn handle_command(
    cmd: WorkerCommand,
    camera: &mut Option<rawst_link::Camera>,
    events: &mpsc::Sender<WorkerEvent>,
) {
    match cmd {
        WorkerCommand::Attach => {
            if camera.is_some() {
                return;
            }
            match rawst_link::Camera::open() {
                Ok(mut cam) => {
                    let model = cam.product_name().trim().to_string();
                    // The tether condition code (0xD186) keys the
                    // capability table. A failed or empty read is
                    // not an attach failure: there is simply no
                    // code, which the pane treats as an unknown
                    // body.
                    let condition_code = cam
                        .get_device_prop_string(rawst_link::ops::PROP_TETHER_CONDITION)
                        .ok()
                        .filter(|s| !s.is_empty());
                    if let Some(code) = &condition_code {
                        log::line("attach", &format!("condition code {code:?}"));
                    } else {
                        log::line(
                            "attach",
                            &format!("condition code read failed or empty ({model:?})"),
                        );
                    }
                    *camera = Some(cam);
                    let _ = events.send(WorkerEvent::Attached(Ok((model, condition_code))));
                }
                Err(e) => {
                    log::line("attach", &format!("failed: {e}"));
                    let _ = events.send(WorkerEvent::Attached(Err(e.to_string())));
                }
            }
        }
        WorkerCommand::Detach => {
            log::line("detach", "session closed");
            *camera = None;
            let _ = events.send(WorkerEvent::Detached);
        }
        WorkerCommand::Quit => {
            // Drop the Camera so its Drop sends CloseSession, then
            // confirm the worker is idle so quit cannot strand an
            // open session on the camera.
            *camera = None;
            let _ = events.send(WorkerEvent::QuitDone);
        }
        WorkerCommand::Convert(job) => {
            let Some(cam) = camera.as_mut() else {
                log::line("convert", "lost: camera session gone");
                let _ = events.send(WorkerEvent::Lost("camera session gone".into()));
                return;
            };
            log::line("convert", &format!("request {}", job.input.display()));
            let started = Instant::now();
            // A leftover output from an earlier run blocks new
            // conversions with "busy"; clear it first.
            if let Err(e) = cam.clear_leftover_outputs() {
                let reason = format!("cleanup failed: {e}");
                log::line("convert", &format!("lost: {reason}"));
                *camera = None;
                let _ = events.send(WorkerEvent::Lost(reason));
                return;
            }
            let result = convert_one(cam, &job);
            // A transport failure means the session is dead: drop
            // it so the next command forces a new attach.
            match &result {
                Err(reason) => {
                    log::line("convert", &format!("lost: {reason}"));
                    *camera = None;
                    let _ = events.send(WorkerEvent::Lost(reason.clone()));
                    return;
                }
                Ok(Ok(msg)) => {
                    log::line(
                        "convert",
                        &format!("done in {}ms: {msg}", started.elapsed().as_millis()),
                    );
                }
                Ok(Err(reason)) => {
                    log::line(
                        "convert",
                        &format!("failed in {}ms: {reason}", started.elapsed().as_millis()),
                    );
                }
            }
            let _ = events.send(WorkerEvent::Finished(result.unwrap()));
        }
        WorkerCommand::Preview(path, settings) => {
            let Some(cam) = camera.as_mut() else {
                log::line("preview", "lost: camera session gone");
                let _ = events.send(WorkerEvent::Lost("camera session gone".into()));
                return;
            };
            log::line("preview", &format!("request {}", path.display()));
            let started = Instant::now();
            // Upload, read the file's as-shot profile, run a
            // reduced-resolution render with the pane's settings,
            // and decode it for the preview pane.
            let result = std::fs::read(&path)
                .map_err(|e| format!("read failed: {e}"))
                .and_then(|raf| {
                    cam.clear_leftover_outputs()
                        .map_err(|e| format!("cleanup: {e}"))?;
                    cam.upload_raf(&raf).map_err(|e| e.to_string())?;
                    let timeout = Duration::from_millis(rawst_link::CONVERSION_TIMEOUT_MS);
                    let (shot, data) = cam
                        .preview(Some(&settings), timeout)
                        .map_err(|e| e.to_string())?;
                    let img = image::load_from_memory(&data)
                        .map_err(|e| format!("decode failed: {e}"))?;
                    Ok((shot, img))
                });
            match result {
                Ok((shot, img)) => {
                    log::line(
                        "preview",
                        &format!("done in {}ms", started.elapsed().as_millis()),
                    );
                    let _ = events.send(WorkerEvent::LoadedAsShot(path.clone(), shot));
                    let _ = events.send(WorkerEvent::Preview(path, Ok(img)));
                }
                Err(reason) => {
                    log::line(
                        "preview",
                        &format!("failed in {}ms: {reason}", started.elapsed().as_millis()),
                    );
                    let _ = events.send(WorkerEvent::Preview(path, Err(reason)));
                }
            }
        }
    }
}

/// Convert the job's one RAF. Err = transport lost (session dead);
/// Ok(Err(..)) = this file failed for a per-file reason.
fn convert_one(
    camera: &mut rawst_link::Camera,
    job: &app::Job,
) -> Result<Result<String, String>, String> {
    let input = &job.input;
    let raf = match std::fs::read(input) {
        Ok(b) => b,
        Err(e) => return Ok(Err(format!("{}: read failed: {e}", input.display()))),
    };
    let timeout = Duration::from_millis(rawst_link::CONVERSION_TIMEOUT_MS);
    let converted = match camera.convert(&raf, Some(&job.changes), timeout) {
        Ok(c) => c,
        Err(e) if e.is_transport() => return Err(e.to_string()),
        Err(e) => return Ok(Err(format!("{}: conversion failed: {e}", input.display()))),
    };
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_string());
    let out_path = job
        .output_dir
        .join(format!("{}.{}", stem, job.changes.file_type.extension()));
    match std::fs::write(&out_path, &converted) {
        Ok(()) => Ok(Ok(format!("{} -> {}", input.display(), out_path.display()))),
        Err(e) => Ok(Err(format!("save to {} failed: {e}", out_path.display()))),
    }
}
