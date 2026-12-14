//! App state shared between the event loop and the camera worker thread.

use std::path::PathBuf;
use std::time::Instant;

use image::DynamicImage;
use rawst_link::profile::RawSettingsView;
use rawst_link::settings::{
    ColorSpace, FilmSimulation, Grain, OutputFormat, WhiteBalance, DRANGE_PRIORITIES, EFFECTS,
    FILM_SIMULATIONS, GRAIN_EFFECTS, KELVIN_MAX, KELVIN_MIN, OUTPUT_FORMATS, PORTRAIT_ENHANCERS,
    WB_KELVIN_PRESETS, WHITE_BALANCES,
};
use rawst_link::WhiteBalanceSource;

use crate::caps::{self, Element, PropertyGroup};
use crate::db::{url_for_title, RecipeDb, RecipeHit, RecipeMeta};

/// One conversion the worker carries: the values the user changed,
/// applied on top of the file's as-shot profile.
#[derive(Debug, Clone)]
pub struct Job {
    /// The RAF file to convert.
    pub input: PathBuf,
    /// Differences from the as-shot profile are what gets written to
    /// the camera.
    pub changes: RawSettingsView,
    /// Directory where the converted file is written.
    pub output_dir: PathBuf,
}

/// Commands the event loop sends to the camera worker thread.
#[derive(Debug)]
pub enum WorkerCommand {
    /// Open the camera: find, claim, OpenSession.
    Attach,
    /// Close the camera session, if any.
    Detach,
    /// Close the session and report back; the UI quits once the reply
    /// (or a short grace period) has passed.
    Quit,
    /// Convert one RAF; refused unless a camera session is open.
    Convert(Job),
    /// Fast preview conversion of one RAF with the pane's current
    /// settings, rendered in the preview pane.
    Preview(PathBuf, RawSettingsView),
}

#[derive(Debug, Default)]
pub enum JobState {
    #[default]
    Idle,
    /// The file being converted.
    Running {
        current: String,
        /// When the operation started, for the spinner and elapsed time.
        started: Instant,
    },
    Finished(Result<String, String>),
}

impl JobState {
    pub fn status_line(&self) -> String {
        match self {
            JobState::Idle => "Ready.".to_string(),
            JobState::Running { current, started } => {
                format!(
                    "{} {current} ({}s)",
                    spinner(*started),
                    started.elapsed().as_secs()
                )
            }
            JobState::Finished(Ok(msg)) => format!("Done. {msg}"),
            JobState::Finished(Err(reason)) => format!("Failed: {reason}"),
        }
    }
}

/// Spinner frame: advances every 150 ms of elapsed time.
pub fn spinner(started: Instant) -> char {
    const FRAMES: [char; 4] = ['|', '/', '-', '\\'];
    let step = started.elapsed().as_millis() / 150;
    FRAMES[(step % FRAMES.len() as u128) as usize]
}

/// State of the preview pane.
#[derive(Debug, Default)]
pub enum PreviewState {
    #[default]
    Idle,
    /// A preview conversion was requested; the camera is working.
    Pending {
        name: String,
        /// When the request was sent, for the spinner and elapsed time.
        started: Instant,
    },
    /// The image of the last successful preview is displayed.
    Ready {
        name: String,
    },
    Failed(String),
}

/// Camera session lifecycle.
#[derive(Debug, Default)]
pub enum CameraState {
    #[default]
    Disconnected,
    Connecting,
    Connected {
        model: String,
    },
    Failed {
        reason: String,
    },
}

impl CameraState {
    pub fn label(&self) -> String {
        match self {
            CameraState::Disconnected => "no camera".to_string(),
            CameraState::Connecting => "connecting...".to_string(),
            CameraState::Connected { model } => model.clone(),
            CameraState::Failed { reason } => reason.clone(),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, CameraState::Connected { .. })
    }
}

/// Worker -> UI updates.
#[derive(Debug)]
pub enum WorkerEvent {
    /// Attach finished; the camera model and its tether condition code
    /// (0xD186) on success. No code is not an attach failure: the body
    /// is simply unknown to the capability table.
    Attached(Result<(String, Option<String>), String>),
    /// Session closed (detach always succeeds; the session may have
    /// been gone already).
    Detached,
    /// The session is closed; the worker is idle, safe to exit.
    QuitDone,
    /// The USB session died (cable pulled, camera off). The job is
    /// abandoned; the UI must require a new attach.
    Lost(String),
    /// Conversion finished; the outcome for the file.
    Finished(Result<String, String>),
    /// Preview finished; the decoded image on success.
    Preview(PathBuf, Result<DynamicImage, String>),
    /// The as-shot settings of the RAF a preview just loaded. The app
    /// applies them only when this file was not in the pane before.
    LoadedAsShot(PathBuf, RawSettingsView),
}

impl WorkerEvent {
    pub fn apply(self, app: &mut App, settings_ui: &mut SettingsUi) {
        match self {
            WorkerEvent::Attached(Ok((model, condition_code))) => {
                let group = condition_code.as_deref().and_then(caps::caps_for);
                match (&condition_code, group) {
                    (Some(_), Some(group)) => settings_ui.set_caps(Some(group)),
                    (Some(code), None) => {
                        // The code is not in the vendored capability
                        // table: offer everything and say so.
                        settings_ui.set_caps(None);
                        app.warning = Some((
                            "unknown camera, offering all values".to_string(),
                            Instant::now(),
                        ));
                        crate::log::line(
                            "caps",
                            &format!(
                                "unknown condition code {code:?} (model {model:?}), offering all values"
                            ),
                        );
                    }
                    (None, _) => {
                        settings_ui.set_caps(None);
                        app.warning = Some((
                            "unknown camera, offering all values".to_string(),
                            Instant::now(),
                        ));
                    }
                }
                app.camera = CameraState::Connected { model };
            }
            WorkerEvent::Attached(Err(reason)) => {
                app.camera = CameraState::Failed { reason };
            }
            WorkerEvent::Detached => {
                settings_ui.set_caps(None);
                app.camera = CameraState::Disconnected;
            }
            WorkerEvent::QuitDone => {
                // Consumed in main at exit, never applied to the app.
            }
            WorkerEvent::Lost(reason) => {
                settings_ui.set_caps(None);
                app.camera = CameraState::Failed { reason };
                app.job = JobState::Idle;
                app.preview = PreviewState::Idle;
            }
            WorkerEvent::Finished(result) => {
                app.job = JobState::Finished(result);
            }
            WorkerEvent::Preview(path, result) => {
                app.preview = match result {
                    Ok(img) => {
                        app.preview_pane.set_image(img);
                        PreviewState::Ready {
                            name: path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        }
                    }
                    Err(reason) => PreviewState::Failed(reason),
                };
            }
            WorkerEvent::LoadedAsShot(path, shot) => {
                // First select of this file: the pane takes its as-shot
                // values. Re-selecting the same file keeps the user's
                // edits, so a settings-tweak preview does not wipe them.
                if app.loaded_file.as_deref() != Some(path.as_path()) {
                    app.base = shot;
                }
                app.loaded_file = Some(path);
                app.as_shot = shot;
            }
        }
        app.show_force_hint = false;
    }
}

/// Which pane receives navigation keys and clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Files,
    Settings,
}

/// The settings pane's state machine, cycled by `m` in the order
/// Camera -> Recipe -> Storage -> Camera. Each variant owns its
/// substate, so an open save flow or recipe search cannot exist
/// outside its mode. The values the pane shows (and the camera is
/// sent) are one store, `App::base`: cycling writes nothing; the
/// modes differ in what they do with it, not in copies of it.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// The camera pane: the ordinary rows and the output knob edit
    /// `base` directly; the attached body applies them. Needs a
    /// connected camera.
    Camera,
    /// The recipe pane: the loaded recipe (if any) displays here,
    /// and the open `/` search. Browsing writes nothing; loading a
    /// recipe is a plain edit of `base` and stays there in every
    /// mode until something changes it.
    Recipe(RecipePane),
    /// The storage pane: the DB session. Its rows edit `base` too,
    /// metadata included; the entry snapshot `r`/`R` reset to, the
    /// session's metadata, and the in-flight save flow live here.
    Storage(EditPane),
}

impl Mode {
    /// The pane-title name of the mode.
    pub fn title(&self) -> &'static str {
        match self {
            Mode::Camera => "Camera",
            Mode::Recipe(_) => "Recipe",
            Mode::Storage(_) => "Storage",
        }
    }

    /// Which row classes the mode edits, before the camera and caps
    /// gates: Camera edits the ordinary rows and the output knob
    /// (rows 4-25), Storage everything but the output knob (a
    /// recipe never carries the output row). Recipe edits nothing:
    /// its rows are the recipe's, and the pane is where you pick
    /// one, not where you edit. Metadata rows are a recipe's
    /// identity; they edit only in Storage. The capture rows (26-29)
    /// are read-only in the reference app and edit only in Storage.
    pub fn edits(&self, class: RowClass) -> bool {
        matches!(
            (self, class),
            (Mode::Camera, RowClass::Ordinary | RowClass::OutputFormat)
                | (
                    Mode::Storage(_),
                    RowClass::Metadata | RowClass::Ordinary | RowClass::Capture
                )
        )
    }

    /// Camera mode's rows are applied by the attached body, so its
    /// edits are the camera's business. Recipe search is a DB read
    /// and Storage edits the shared store; neither needs a session.
    fn requires_camera(&self) -> bool {
        matches!(self, Mode::Camera)
    }
}

/// The Recipe mode's substate.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecipePane {
    /// The open `/` search, while it is the pane's one interaction.
    /// Nothing else lives here: a load writes the UI stores
    /// (`App::base`, `App::meta`) directly, like any other edit.
    pub search: Option<RecipeSearch>,
}

/// The UI stores at Storage-mode entry: what `r`/`R` restore.
#[derive(Debug, Clone, PartialEq)]
pub struct EntrySnapshot {
    /// The value store at entry.
    pub values: RawSettingsView,
    /// The metadata store at entry.
    pub meta: RecipeMeta,
}

/// The Storage mode's substate.
#[derive(Debug, Clone, PartialEq)]
pub struct EditPane {
    /// The UI stores at mode entry: `r`/`R` reset the shared stores
    /// to this and the save states its diff against it. The values
    /// being edited are `App::base` and `App::meta` themselves.
    pub snapshot: EntrySnapshot,
    /// The in-flight save flow.
    pub save: Option<SaveFlow>,
}

impl EditPane {
    /// A storage session: the stores' entry values as the reset
    /// snapshot.
    fn fresh(values: RawSettingsView, meta: RecipeMeta) -> Self {
        Self {
            snapshot: EntrySnapshot { values, meta },
            save: None,
        }
    }
}

/// The world the pane's rules read: whether a camera session feeds
/// the mode, and the capability group the attached body offers.
/// Built at the call boundary (keypress, frame) and passed down as
/// one value; new inputs (a busy flag, ...) grow this struct and
/// land in `row_is_editable` without touching any call site.
pub struct Env<'a> {
    pub connected: bool,
    pub caps: &'a Option<PropertyGroup>,
}

/// What a row is, not when it is editable: the mode rules in
/// `Mode::edits` read this. Metadata = Title/Sensor/Camera, entries
/// with no wire cell; Capture = the four capture-decision rows;
/// OutputFormat = the TUI-only conversion knob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowClass {
    Metadata,
    Ordinary,
    Capture,
    OutputFormat,
}

/// The one editability decision in the app: a row is bright exactly
/// when the mode edits its class, the camera gate passes (Camera
/// needs a session), and every capability element the row needs is
/// offered by the attached body. Draw shades by it; step, Enter,
/// `/`, and `r` refuse on it; nothing else decides.
pub fn row_is_editable(mode: &Mode, row: &Row, env: &Env) -> bool {
    mode.edits(row.class)
        && (!mode.requires_camera() || env.connected)
        && caps_gate(env.caps, row.elements)
}

/// The open recipe search in Recipe mode: the typed query, the FTS
/// matches in rank order, and the highlighted match. Typing reruns
/// the query; Up/Down moves through matches, Enter loads the
/// highlighted one, Esc leaves nothing loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct RecipeSearch {
    pub text: String,
    /// FTS matches, best first; empty until text is typed.
    pub hits: Vec<RecipeHit>,
    /// Index into `hits`; -1 means no match highlighted yet.
    pub cursor: i32,
}

impl RecipeSearch {
    /// Open the search with empty text: no matches until the first
    /// character is typed, mirroring the FTS empty-query rule.
    pub fn new() -> Self {
        Self {
            text: String::new(),
            hits: Vec::new(),
            cursor: -1,
        }
    }

    /// Adopt recomputed matches, resetting the cursor to an existing
    /// match or none.
    pub fn apply_hits(&mut self, hits: Vec<RecipeHit>) {
        self.hits = hits;
        self.cursor = if self.hits.is_empty() { -1 } else { 0 };
    }

    /// The highlighted match, if any.
    pub fn highlighted(&self) -> Option<&RecipeHit> {
        self.hits.get(self.cursor as usize)
    }

    /// Move the cursor within the matches, wrapping at the ends.
    pub fn move_cursor(&mut self, delta: i32) {
        let len = self.hits.len() as i32;
        if len == 0 {
            self.cursor = -1;
            return;
        }
        // Entering from no-match highlights the first (or last) hit.
        if self.cursor < 0 {
            self.cursor = if delta > 0 { 0 } else { len - 1 };
            return;
        }
        self.cursor = (self.cursor + delta).rem_euclid(len);
    }
}

/// The save flow (Storage mode, Ctrl+S): prompts for a title when
/// the metadata is empty, then asks y/n when a recipe with the same
/// url exists (replace on yes), else inserts. `e` at the
/// confirmation goes back to editing the title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveFlow {
    /// Typing the title; Enter moves to the overwrite check (or the
    /// insert when no same-url recipe exists).
    Title(String),
    /// A recipe with this url exists: `y` replaces it, `n`/Esc
    /// cancels, `e` goes back to editing the title.
    Confirm { url: String },
}

/// The answer to the save flow's overwrite confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveAnswer {
    /// Replace the existing row with the same url.
    Yes,
    /// Cancel the save entirely.
    No,
    /// Go back to editing the title.
    EditTitle,
}

/// Fuzzy-rank `items` against `query`, case-insensitive: the
/// indices of every entry the skim matcher accepts, paired with
/// its score, with no tie-break — the caller decides order among
/// equal scores. An empty query accepts everything at score 0.
/// Both `/` filters rank through this so their semantics cannot
/// drift apart.
fn skim_ranked(query: &str, items: &[String]) -> Vec<(usize, i64)> {
    if query.is_empty() {
        return items.iter().enumerate().map(|(i, _)| (i, 0)).collect();
    }
    use fuzzy_matcher::skim::SkimMatcherV2;
    use fuzzy_matcher::FuzzyMatcher;
    let matcher = SkimMatcherV2::default().ignore_case();
    items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| matcher.fuzzy_match(item, query).map(|score| (i, score)))
        .collect()
}

/// The open fuzzy filter over the file pane: the typed text and the
/// indices into `entries` that match it, best match first. The cursor
/// (`App::selected`) moves within the matches while the filter is
/// open; Enter activates, Esc closes.
#[derive(Debug, Clone)]
pub struct FileFilter {
    pub text: String,
    /// Indices into `App::entries`, sorted best-match first.
    pub matches: Vec<usize>,
}

impl FileFilter {
    /// Compute the matches for `text` over `entries`: every entry the
    /// skim matcher accepts, best score first, directories keeping
    /// their lead over files (the pane's own sort order).
    pub fn new(text: &str, entries: &[(String, bool)]) -> Self {
        let names = entries
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        let mut matches = skim_ranked(text, &names);
        // An empty query keeps pane order untouched: the directory
        // lead is the pane's own sort and must not reshuffle it.
        if !text.is_empty() {
            matches.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| match (entries[a.0].1, entries[b.0].1) {
                        (true, false) => std::cmp::Ordering::Less,
                        (false, true) => std::cmp::Ordering::Greater,
                        _ => entries[a.0].cmp(&entries[b.0]),
                    })
            });
        }
        Self {
            text: text.to_string(),
            matches: matches.into_iter().map(|(i, _)| i).collect(),
        }
    }

    /// Extend the filter text and recompute the matches.
    pub fn push(&mut self, c: char, entries: &[(String, bool)]) {
        self.text.push(c);
        self.matches = Self::new(&self.text, entries).matches;
    }

    /// Drop the last typed character and recompute the matches.
    pub fn backspace(&mut self, entries: &[(String, bool)]) {
        self.text.pop();
        self.matches = Self::new(&self.text, entries).matches;
    }
}

/// Everything the event loop reads and mutates.
pub struct App {
    /// Directory currently listed in the file picker.
    pub dir: PathBuf,
    /// Sorted entries of `dir`: (name, is_dir).
    pub entries: Vec<(String, bool)>,
    pub selected: usize,
    /// The one value store every mode shows and edits: the loaded
    /// file's as-shot values plus the user's edits (a loaded recipe
    /// writes its columns here at load, like any other edit).
    /// Storage's `r`/`R` reset to its entry snapshot; Camera's to
    /// the as-shot values.
    pub base: RawSettingsView,
    /// The one metadata store the Title/Sensor/Camera rows show: a
    /// loaded recipe writes it at load, the Storage save flow
    /// overwrites it when the user types a title. Like `base`, it
    /// is mode-independent: cycling cannot empty it.
    pub meta: RecipeMeta,
    /// The file whose as-shot values or edits the pane holds.
    /// Selecting a different file resets the pane; re-selecting the
    /// same file does not.
    pub loaded_file: Option<PathBuf>,
    /// The as-shot values of `loaded_file` as first read, for the
    /// per-field and global resets and the send's caps-refusal
    /// restoration.
    pub as_shot: RawSettingsView,
    pub focus: Focus,
    /// The settings pane's state machine; each variant owns its
    /// substate and `cycle_mode` is the only transition.
    pub mode: Mode,
    /// The DB the recipe search and save run against; None when no
    /// settings DB is reachable, in which case search finds nothing
    /// and save reports "no settings DB".
    pub db: Option<RecipeDb>,
    pub output_dir: PathBuf,
    pub job: JobState,
    pub camera: CameraState,
    /// Preview pane state (busy, image name, failure text) and renderer.
    pub preview: PreviewState,
    pub preview_pane: crate::preview::PreviewPane,
    pub quit: bool,
    /// Set when the user pressed q while an operation was running:
    /// the status line shows the Ctrl+C hint until the next input.
    pub show_force_hint: bool,
    /// Refused-operation notice ("camera busy"): shown for a couple of
    /// seconds after a preview or convert request was rejected.
    pub warning: Option<(String, Instant)>,
    /// The open `/` file filter, when the file pane is being searched.
    pub file_filter: Option<FileFilter>,
    /// Rendered pane rectangles, updated each frame for mouse hit testing.
    pub files_area: Option<ratatui::layout::Rect>,
    pub settings_area: Option<ratatui::layout::Rect>,
}

impl App {
    pub fn new(start_dir: PathBuf, preview_pane: crate::preview::PreviewPane) -> Self {
        let output_dir = start_dir.clone();
        let mut app = Self {
            dir: start_dir,
            entries: Vec::new(),
            selected: 0,
            base: RawSettingsView::default(),
            meta: RecipeMeta::default(),
            loaded_file: None,
            as_shot: RawSettingsView::default(),
            focus: Focus::Files,
            mode: Mode::Camera,
            db: RecipeDb::open_default(),
            output_dir,
            job: JobState::Idle,
            camera: CameraState::Disconnected,
            preview: PreviewState::Idle,
            preview_pane,
            quit: false,
            show_force_hint: false,
            warning: None,
            file_filter: None,
            files_area: None,
            settings_area: None,
        };
        app.reload_dir();
        app
    }

    pub fn reload_dir(&mut self) {
        let mut entries = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.dir) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.path().is_dir();
                entries.push((name, is_dir));
            }
        }
        entries.sort_by(|a, b| match (a.1, b.1) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.0.cmp(&b.0),
        });
        entries.insert(0, ("..".to_string(), true));
        self.entries = entries;
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
        // An open filter's match indices point into the old listing;
        // recompute against the new one.
        if let Some(f) = &mut self.file_filter {
            *f = FileFilter::new(&f.text, &self.entries);
            self.selected = self.selected.min(f.matches.len().saturating_sub(1));
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        let len = self
            .file_filter
            .as_ref()
            .map_or(self.entries.len(), |f| f.matches.len());
        if len == 0 {
            return;
        }
        let len = len as i32;
        let next = (self.selected as i32 + delta).rem_euclid(len);
        self.selected = next as usize;
    }

    /// Open the `/` fuzzy filter over the file pane; a no-op when a
    /// filter is already open.
    pub fn open_file_filter(&mut self) {
        if self.file_filter.is_none() {
            self.file_filter = Some(FileFilter::new("", &self.entries));
            self.selected = 0;
        }
    }

    /// Close the filter, keeping the cursor on the entry it rested on
    /// so the pane does not jump.
    pub fn close_file_filter(&mut self) {
        if let Some(idx) = self
            .file_filter
            .as_ref()
            .and_then(|f| f.matches.get(self.selected))
        {
            self.selected = *idx;
        }
        self.file_filter = None;
    }

    /// The entry the cursor is on: the match under the cursor while a
    /// filter is open, the plain entry otherwise.
    pub fn visible_entry(&self) -> Option<&(String, bool)> {
        match &self.file_filter {
            Some(f) => f
                .matches
                .get(self.selected)
                .and_then(|i| self.entries.get(*i)),
            None => self.entries.get(self.selected),
        }
    }

    /// Open the selected directory, or start a preview of the selected
    /// RAF (the file pane and the preview share one highlighted file).
    /// With a filter open, activates the match under the cursor and
    /// closes the filter.
    pub fn activate_file(&mut self) {
        let Some((name, is_dir)) = self.visible_entry().cloned() else {
            return;
        };
        let filter_open = self.file_filter.is_some();
        if is_dir {
            let target = if name == ".." {
                self.dir
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| self.dir.clone())
            } else {
                self.dir.join(&name)
            };
            if target.is_dir() {
                self.dir = target;
                self.selected = 0;
                self.reload_dir();
                // Entering a directory closes the filter: the match
                // list belonged to the previous listing.
                self.file_filter = None;
            }
        } else if filter_open {
            // A file match closes the filter and leaves the cursor on
            // that file; the caller's auto-preview follows.
            self.close_file_filter();
        }
    }

    /// Path of the highlighted RAF, when the cursor rests on one.
    pub fn selected_raf(&self) -> Option<PathBuf> {
        let (name, is_dir) = self.visible_entry()?;
        if *is_dir || !name.to_lowercase().ends_with(".raf") {
            return None;
        }
        Some(self.dir.join(name))
    }

    pub fn set_output_dir(&mut self) {
        self.output_dir = self.dir.clone();
    }

    /// The attached camera's model name, when a session is open.
    pub fn attached_model(&self) -> Option<String> {
        match &self.camera {
            CameraState::Connected { model } => Some(model.clone()),
            _ => None,
        }
    }

    pub fn camera_busy(&self) -> bool {
        matches!(self.job, JobState::Running { .. })
            || matches!(self.preview, PreviewState::Pending { .. })
    }

    /// True when the camera worker is mid-operation and quitting would
    /// abandon it.
    pub fn busy(&self) -> bool {
        self.camera_busy()
    }

    /// Cycle the pane mode, the only mode transition: Camera ->
    /// Recipe -> Storage -> Camera. Cycling is navigation only: it
    /// writes no values and no metadata. Storage snapshots both UI
    /// stores at entry, so `r`/`R` there reach back to what the
    /// stores held before the mode was entered.
    pub fn cycle_mode(&mut self) {
        let mode = std::mem::replace(&mut self.mode, Mode::Camera);
        self.mode = match mode {
            Mode::Camera => Mode::Recipe(RecipePane::default()),
            Mode::Recipe(_) => Mode::Storage(EditPane::fresh(self.base, self.meta.clone())),
            Mode::Storage(_) => Mode::Camera,
        };
    }

    /// The values the pane displays and the camera is sent: the one
    /// store, `base`. The modes show it as it is; a loaded recipe
    /// wrote itself into it at load.
    pub fn displayed(&self) -> RawSettingsView {
        self.base
    }

    /// The Env snapshot for the current camera and the given caps:
    /// the context every pane rule (`row_is_editable`) and every
    /// row action reads. Built once per keypress and per frame.
    pub fn env<'a>(&self, caps: &'a Option<PropertyGroup>) -> Env<'a> {
        Env {
            connected: self.camera.is_connected(),
            caps,
        }
    }

    /// Reset the highlighted settings row: to its as-shot value, or
    /// in Storage to its entry value in the mode. A row bright in
    /// this mode accepts the reset, a dark one is a no-op. The
    /// metadata rows reset to the RecipeMeta of the same baseline;
    /// every other row's reset restores its value cell only.
    pub fn reset_field(&mut self, settings_ui: &SettingsUi) {
        let env = self.env(&settings_ui.caps);
        let base = self.reset_base();
        let Some(row) = settings_ui.rows.get(settings_ui.selected) else {
            return;
        };
        if !row_is_editable(&self.mode, row, &env) {
            return;
        }
        if row.meta.is_some() {
            // A metadata row's reset restores the metadata store of
            // the same baseline (one identity, not three fields).
            self.meta = base.meta;
            return;
        }
        let Some(reset) = row.reset else {
            return;
        };
        reset(&mut self.base, &base.values);
    }

    /// Reset every settings row: to the as-shot values, or in
    /// Storage to its entry values. The metadata store resets with
    /// them, to the same baseline: a reset restores both stores,
    /// it does not half-undo.
    pub fn reset_all(&mut self) {
        let base = self.reset_base();
        self.base = base.values;
        self.meta = base.meta;
    }

    /// The baseline `r`/`R` reset both stores to in the active
    /// mode: the entry snapshot in Storage, the as-shot values and
    /// empty metadata elsewhere (as-shot carries no recipe
    /// identity). Recipe has no reset: nothing on its pane accepts
    /// one.
    fn reset_base(&self) -> EntrySnapshot {
        match &self.mode {
            Mode::Storage(pane) => pane.snapshot.clone(),
            Mode::Camera | Mode::Recipe(_) => EntrySnapshot {
                values: self.as_shot,
                meta: RecipeMeta::default(),
            },
        }
    }

    /// Step the highlighted row, gated by the one editability rule:
    /// a dark row's key is a no-op. A bright value row's step writes
    /// the one store; Recipe has no bright rows, so nothing steps
    /// there. Sensor and Camera step through their DB choice lists;
    /// the Title has nothing to step (its text comes from `/`).
    pub fn step_row(&mut self, settings_ui: &SettingsUi, dir: i32) {
        let env = self.env(&settings_ui.caps);
        let Some(row) = settings_ui.rows.get(settings_ui.selected) else {
            return;
        };
        if !row_is_editable(&self.mode, row, &env) {
            return;
        }
        match row.meta {
            Some(MetaField::Title) => {}
            Some(MetaField::Sensor) => {
                self.meta.sensor = stepped_choice(&self.meta.sensor, &settings_ui.sensors, dir);
            }
            Some(MetaField::Camera) => {
                self.meta.camera = stepped_choice(&self.meta.camera, &settings_ui.cameras, dir);
            }
            None => (row.step)(&mut self.base, dir, &settings_ui.caps),
        }
    }

    /// Apply the open `/` prompt to its row, gated by the same rule;
    /// a dark row's typed value never lands (silently, like its
    /// steps). Metadata rows take the text as-is into their
    /// `App::meta` field; number rows parse and clamp into the value
    /// store, and unparsable text is an error whatever the gate.
    pub fn apply_prompt(&mut self, settings_ui: &mut SettingsUi) -> Result<(), String> {
        let env = self.env(&settings_ui.caps);
        let Some(prompt) = settings_ui.prompt.take() else {
            return Ok(());
        };
        let Some(row) = settings_ui.rows.get(prompt.row) else {
            return Ok(());
        };
        if let Some(field) = row.meta {
            if !row_is_editable(&self.mode, row, &env) {
                return Ok(());
            }
            let text = prompt.text.trim().to_string();
            match field {
                MetaField::Title => self.meta.title = text,
                MetaField::Sensor => self.meta.sensor = text,
                MetaField::Camera => self.meta.camera = text,
            }
            return Ok(());
        }
        let value = prompt.parse()?;
        if !row_is_editable(&self.mode, row, &env) {
            return Ok(());
        }
        let Some(typed) = &row.typed else {
            return Ok(());
        };
        (typed.apply)(&mut self.base, value, &settings_ui.caps);
        Ok(())
    }

    /// Open the recipe search prompt in Recipe mode. Returns false in
    /// the other modes or when no settings DB is reachable, so the
    /// caller can warn instead of silently ignoring the key. In
    /// Recipe mode with a DB the search replaces whatever prompt was
    /// open, as the pane's one interaction at a time.
    pub fn open_recipe_search(&mut self) -> bool {
        let Mode::Recipe(pane) = &mut self.mode else {
            return false;
        };
        if self.db.is_none() {
            return false;
        }
        pane.search = Some(RecipeSearch::new());
        true
    }

    /// The open recipe search, Recipe mode's one substate the event
    /// loop reads for its dedicated key block.
    pub fn recipe_search(&self) -> Option<&RecipeSearch> {
        match &self.mode {
            Mode::Recipe(pane) => pane.search.as_ref(),
            _ => None,
        }
    }

    /// The open recipe search, mutable, for the typing keys.
    pub fn recipe_search_mut(&mut self) -> Option<&mut RecipeSearch> {
        match &mut self.mode {
            Mode::Recipe(pane) => pane.search.as_mut(),
            _ => None,
        }
    }

    /// Close the recipe search, leaving whatever is loaded loaded.
    pub fn close_recipe_search(&mut self) {
        if let Mode::Recipe(pane) = &mut self.mode {
            pane.search = None;
        }
    }

    /// The in-flight save flow, Storage mode's substate the event
    /// loop reads for its dedicated key block.
    pub fn save_flow(&self) -> Option<&SaveFlow> {
        match &self.mode {
            Mode::Storage(pane) => pane.save.as_ref(),
            _ => None,
        }
    }

    /// Cancel the save flow (Esc): the flow dies, nothing changes.
    pub fn cancel_save(&mut self) {
        if let Mode::Storage(pane) = &mut self.mode {
            pane.save = None;
        }
    }

    /// The metadata rows' identity: the UI-wide metadata, one value
    /// like `base`. A recipe load writes it, every mode shows it,
    /// and the Storage save flow's typed title overwrites it. It
    /// does not empty on exiting Recipe mode.
    pub fn meta(&self) -> RecipeMeta {
        self.meta.clone()
    }

    /// Load the highlighted search match: the recipe's columns
    /// overwrite the store's matching values and its metadata fills
    /// the first rows, in this mode and every other until something
    /// changes them. Esc is the way out of the search with nothing
    /// loaded, so this is the only load path.
    pub fn load_highlighted_recipe(&mut self) {
        let Mode::Recipe(pane) = &mut self.mode else {
            return;
        };
        let Some(id) = pane
            .search
            .as_ref()
            .and_then(|s| s.highlighted())
            .map(|h| h.id)
        else {
            return;
        };
        let Some(loaded) = self.db.as_ref().and_then(|db| db.load(id)) else {
            return;
        };
        // Loading is a plain edit: the recipe's columns write the
        // value store (NULL columns keep the store's value) and its
        // metadata writes the metadata store, exactly as if the
        // values were stepped in by hand. The pane keeps nothing;
        // the stores are the UI.
        self.meta = loaded.meta.clone();
        self.base = loaded.values_over(&self.base);
        // The recipe's values now hold; close the search so a second
        // `/` or further typing cannot silently drop the load.
        pane.search = None;
    }

    /// Start the save flow in Storage mode: prompt for the title
    /// when the metadata is empty, else jump straight to the
    /// overwrite check. Returns false outside Storage mode or with
    /// no settings DB, so the caller can warn instead of silently
    /// ignoring the key.
    pub fn start_save(&mut self) -> bool {
        let db_present = self.db.is_some();
        let Some(pane) = Self::edit_pane(&mut self.mode) else {
            return false;
        };
        if !db_present {
            return false;
        };
        let title = self.meta.title.trim().to_string();
        if title.is_empty() {
            pane.save = Some(SaveFlow::Title(String::new()));
        } else {
            // The DB read cannot overlap the mode borrow; compute
            // the flow from the title alone.
            let flow = confirm_flow_for(self.db.as_ref(), &title);
            pane.save = flow;
        }
        true
    }

    /// The save stage for a title: the overwrite confirmation when a
    /// recipe with the same url exists, else the insert.
    fn confirm_flow_for(&self, title: &str) -> Option<SaveFlow> {
        confirm_flow_for(self.db.as_ref(), title)
    }

    /// Push one character into the open title prompt.
    pub fn save_title_push(&mut self, c: char) {
        if let Some(pane) = Self::edit_pane(&mut self.mode) {
            if let Some(SaveFlow::Title(text)) = &mut pane.save {
                text.push(c);
            }
        }
    }

    /// Backspace in the open title prompt.
    pub fn save_title_backspace(&mut self) {
        if let Some(pane) = Self::edit_pane(&mut self.mode) {
            if let Some(SaveFlow::Title(text)) = &mut pane.save {
                text.pop();
            }
        }
    }

    /// Submit the typed title: with no same-url recipe this lands the
    /// insert directly; an existing url moves to the confirmation.
    /// A whitespace-only title stays in the prompt. The camera
    /// prefills from the attached model when present.
    pub fn save_title_submit(&mut self) -> Result<Option<String>, String> {
        // Capture the pane's data before the DB reads: the mode
        // borrow and the self reads cannot overlap.
        let Some((text, snapshot)) =
            Self::edit_pane(&mut self.mode).and_then(|pane| match pane.save.take() {
                Some(SaveFlow::Title(text)) => Some((text, pane.snapshot.values)),
                _ => None,
            })
        else {
            return Ok(None);
        };
        let title = text.trim().to_string();
        if title.is_empty() {
            if let Some(pane) = Self::edit_pane(&mut self.mode) {
                pane.save = Some(SaveFlow::Title(text));
            }
            return Ok(None);
        }
        let mut meta = self.meta.clone();
        meta.title = title.clone();
        if let Some(model) = self.attached_model() {
            meta.camera = model;
        }
        if let Some(flow) = self.confirm_flow_for(&title) {
            if let Some(pane) = Self::edit_pane(&mut self.mode) {
                pane.save = Some(flow);
            }
            return Ok(None);
        }
        let saved = self.save_insert(&meta, &snapshot)?;
        self.meta = meta;
        Ok(Some(saved))
    }

    /// Answer the overwrite confirmation and, when it lands on save,
    /// perform the insert: `y` saves (replacing the existing row with
    /// the same url), `n`/Esc cancels, `e` goes back to editing the
    /// title prefilled with the current one. Returns the saved title
    /// on success for the status line.
    pub fn save_confirm(&mut self, answer: SaveAnswer) -> Result<Option<String>, String> {
        let snapshot = match (&mut self.mode, answer) {
            (Mode::Storage(pane), SaveAnswer::EditTitle) => {
                let text = self.meta.title.trim().to_string();
                pane.save = Some(SaveFlow::Title(text));
                return Ok(None);
            }
            (Mode::Storage(pane), SaveAnswer::No) => {
                pane.save = None;
                let reason = "save cancelled".to_string();
                self.warning = Some((reason, Instant::now()));
                return Ok(None);
            }
            (Mode::Storage(pane), SaveAnswer::Yes) => pane.snapshot.values,
            _ => return Ok(None),
        };
        let saved = self.save_insert(&self.meta, &snapshot)?;
        if let Some(pane) = Self::edit_pane(&mut self.mode) {
            pane.save = None;
        }
        Ok(Some(saved))
    }

    /// The Storage mode's pane, when the machine is in Storage.
    fn edit_pane(mode: &mut Mode) -> Option<&mut EditPane> {
        match mode {
            Mode::Storage(pane) => Some(pane),
            _ => None,
        }
    }

    /// Perform the insert the save flow arrived at: the store's
    /// current values against the entry snapshot, with the current
    /// metadata. Saving never touches the loaded file; its as-shot
    /// values stay as they are. Returns the saved title for the
    /// status line.
    fn save_insert(
        &self,
        meta: &crate::db::RecipeMeta,
        snapshot: &RawSettingsView,
    ) -> Result<String, String> {
        let title = meta.title.trim().to_string();
        if title.is_empty() {
            return Err("no title".to_string());
        }
        let Some(db) = self.db.as_ref() else {
            return Err("no settings DB".to_string());
        };
        db.save(meta, &self.base, snapshot)
            .map_err(|e| e.to_string())?;
        Ok(title)
    }

    /// Ask the worker for a preview of the selected file. Refused
    /// while the camera is busy or detached; returns the file when
    /// accepted. The values to send are the caller's business:
    /// `send_values` needs the settings UI, which this &mut borrow
    /// cannot take.
    pub fn request_preview(&mut self) -> Option<PathBuf> {
        if !self.camera.is_connected() {
            return None;
        }
        let (name, is_dir) = self.entries.get(self.selected).cloned()?;
        if is_dir || !name.to_lowercase().ends_with(".raf") {
            return None;
        }
        if self.camera_busy() {
            self.warn_busy();
            return None;
        }
        let path = self.dir.join(&name);
        self.preview = PreviewState::Pending {
            name,
            started: Instant::now(),
        };
        Some(path)
    }

    /// Mark a conversion of one RAF as running. Refused while another
    /// conversion runs or the camera is detached.
    pub fn start_job(&mut self, name: String) -> bool {
        if matches!(self.job, JobState::Running { .. }) {
            return false;
        }
        if !self.camera.is_connected() {
            return false;
        }
        if self.camera_busy() {
            self.warn_busy();
            return false;
        }
        self.job = JobState::Running {
            current: name,
            started: Instant::now(),
        };
        true
    }

    /// Flash the refused-operation notice for a couple of seconds.
    pub fn warn_busy(&mut self) {
        self.warning = Some(("camera busy".to_string(), Instant::now()));
    }

    pub fn detach_camera(&mut self) {
        self.camera = CameraState::Disconnected;
    }

    /// The values preview and convert send: the store with every
    /// caps-refused row restored to the file's as-shot value, so the
    /// worker's diff against the uploaded profile skips those rows
    /// (MODES-PLAN.md section 2: a caps-refused row keeps its value
    /// on the pane but is never sent). One store means every mode
    /// sends the same thing: what the pane shows.
    pub fn send_values(&self, settings_ui: &SettingsUi) -> RawSettingsView {
        let mut sent = self.displayed();
        if settings_ui.caps.is_some() {
            for row in &settings_ui.rows {
                let refused = row.elements.iter().any(|e| !offered(&settings_ui.caps, e));
                if refused {
                    if let Some(reset) = row.reset {
                        reset(&mut sent, &self.as_shot);
                    }
                }
            }
        }
        sent
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            Focus::Files => Focus::Settings,
            Focus::Settings => Focus::Files,
        };
    }
}

/// The save stage for a title: the overwrite confirmation when a
/// recipe with the same url exists, else the insert.
fn confirm_flow_for(db: Option<&RecipeDb>, title: &str) -> Option<SaveFlow> {
    let url = url_for_title(title);
    match db {
        Some(db) if db.existing_for_url(&url).is_some() => Some(SaveFlow::Confirm { url }),
        _ => None,
    }
}

/// Typed input for a row: how the `/` prompt prefills from the current
/// value, and how a typed number lands on the row's grid.
#[derive(Clone, Copy)]
pub struct TypedValue {
    /// Plain-number form of the current value, for the prefill.
    pub current: fn(&RawSettingsView) -> String,
    /// Parse-and-clamp the typed number into the settings.
    pub apply: fn(&mut RawSettingsView, i32, &Option<PropertyGroup>),
}

/// One editable row in the settings pane: a label, a way to show the
/// current value, a way to step it left or right, and the as-shot
/// value to restore on a field reset. The value list a row cycles
/// through is a function of the row and the attached camera's
/// capability group, computed when the row is drawn or stepped.
pub struct Row {
    pub label: &'static str,
    pub render: fn(&RawSettingsView, &Option<PropertyGroup>) -> String,
    pub step: fn(&mut RawSettingsView, i32, &Option<PropertyGroup>),
    /// The reset closure; None on metadata rows, which have no cell
    /// in the view to restore.
    pub reset: Option<fn(&mut RawSettingsView, &RawSettingsView)>,
    /// The `/` prompt's hooks; None on rows that do not take a plain
    /// number.
    pub typed: Option<TypedValue>,
    /// What kind of row this is, the one input to the pane's mode
    /// rules (`row_is_editable`): a row says what it is, not when it
    /// is editable.
    pub class: RowClass,
    /// Some on the Title/Sensor/Camera rows: the RecipeMeta field the
    /// row displays. The render closure ignores the settings view
    /// for these rows; the pane reads meta from its mode state.
    pub meta: Option<MetaField>,
    /// The capability elements gating the row: every one must be
    /// offered by the attached camera (see `offered`), or the row is
    /// dark in every mode. Empty on the metadata rows, which have no
    /// wire cell to refuse, and on the rows every group in
    /// ConversionCaps.xml carries.
    pub elements: &'static [&'static str],
}

/// Which RecipeMeta field a metadata row shows, when it is one: the
/// Title/Sensor/Camera rows render from the mode's recipe metadata,
/// not from the settings view, so draw consults this discriminator
/// instead of the render closure for those rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaField {
    Title,
    Sensor,
    Camera,
}

/// Restore both the WB source and the mode to their as-shot pair: the
/// two cells travel together (see apply_settings in the library).
fn wb_reset(s: &mut RawSettingsView, as_shot: &RawSettingsView) {
    s.wb_source = as_shot.wb_source;
    s.white_balance = as_shot.white_balance;
}

/// Build a field-reset closure for one `RawSettingsView` field.
macro_rules! field_reset {
    ($field:ident) => {
        |s, as_shot| s.$field = as_shot.$field
    };
}

pub struct SettingsUi {
    pub rows: Vec<Row>,
    pub selected: usize,
    /// The attached camera's capability group: rows the camera ignores
    /// are dark in every mode and value lists follow its variants.
    /// None offers the full unfiltered lists (before attach, or an
    /// unknown body).
    pub caps: Option<PropertyGroup>,
    /// The open `/` prompt, when a value is being typed.
    pub prompt: Option<Prompt>,
    /// The open `/` row filter (Sensor/Camera).
    pub row_filter: Option<RowFilter>,
    /// The Sensor row's choice list: the DB's distinct sensor tokens.
    pub sensors: Vec<String>,
    /// The Camera row's choice list: the DB's distinct camera models.
    pub cameras: Vec<String>,
}

impl SettingsUi {
    /// Remember the choice lists the metadata rows step through. The
    /// DB's own values are the vocabulary; calling with None (no DB)
    /// leaves the rows unsteppable, like every other DB-dead action.
    pub fn set_choice_lists(&mut self, db: Option<&RecipeDb>) {
        if let Some(db) = db {
            self.sensors = db.sensors();
            self.cameras = db.cameras();
        }
    }
}

/// The open `/` prompt: the row it edits and the raw text so far.
/// The text is applied only on Enter, so intermediate typing never
/// touches the settings. Number rows parse via `parse`; the Title
/// row's text lands as-is in `apply_prompt`'s metadata branch.
pub struct Prompt {
    /// Index of the edited row in the pane's row list.
    pub row: usize,
    /// The raw text typed so far.
    pub text: String,
}

impl Prompt {
    /// Open the prompt on a row, prefilled with its current value.
    pub fn open(row: usize, current: String) -> Self {
        Self { row, text: current }
    }

    /// Append one typed character.
    pub fn push(&mut self, c: char) {
        self.text.push(c);
    }

    /// Delete the last typed character.
    pub fn backspace(&mut self) {
        self.text.pop();
    }

    /// Parse the text into a number; the raw text is the error message
    /// when it does not parse.
    pub fn parse(&self) -> Result<i32, String> {
        self.text.trim().parse().map_err(|_| self.text.clone())
    }
}

/// The open `/` filter over a metadata row's choice list (Sensor or
/// Camera): the typed query, the entries whose text fuzzily contains
/// it in rank order, and the highlighted entry. Enter applies the
/// highlight to the field, Esc leaves it untouched. Like the recipe
/// search, typing narrows; unlike it, the list is the row's own
/// vocabulary, not the whole DB.
#[derive(Debug, Clone, PartialEq)]
pub struct RowFilter {
    /// The row the filter edits (`ui.rows` index).
    pub row: usize,
    /// The typed query so far.
    pub text: String,
    /// The full choice list, copied once at open; filtering never
    /// re-reads the DB.
    pub choices: Vec<String>,
    /// The indices into `choices` that match the query, best first.
    pub matches: Vec<usize>,
    /// Index into `matches`; -1 means none highlighted.
    pub cursor: i32,
}

impl RowFilter {
    /// Open the filter on a row over its choice list. The list is
    /// required: a row with no list takes no filter (its `/` is
    /// refused, like a number row's).
    pub fn open(row: usize, current: &str, choices: Vec<String>) -> Option<Self> {
        if choices.is_empty() {
            return None;
        }
        let mut filter = Self {
            row,
            text: String::new(),
            choices,
            matches: Vec::new(),
            cursor: -1,
        };
        // The empty query matches everything; start the highlight on
        // the current value when the list holds it, else the first
        // match, so Enter right away is a no-op confirmation.
        filter.refilter();
        if let Some(i) = filter.choices.iter().position(|c| c == current) {
            filter.cursor = filter.matches.iter().position(|&m| m == i).unwrap_or(0) as i32;
        }
        Some(filter)
    }

    /// Rerun the query over the choices: every entry the skim
    /// matcher accepts, best score first, ties by the list's own
    /// order. Every entry matches the empty query. The cursor
    /// restarts at the best match, or none when nothing matched.
    pub fn refilter(&mut self) {
        let mut scored = skim_ranked(&self.text, &self.choices);
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.matches = scored.into_iter().map(|(i, _)| i).collect();
        self.cursor = if self.matches.is_empty() { -1 } else { 0 };
    }

    /// The highlighted choice, when the query matched anything.
    pub fn highlighted(&self) -> Option<&str> {
        let i = *self.matches.get(self.cursor.max(0) as usize)?;
        self.choices.get(i).map(|s| s.as_str())
    }

    /// Extend the query and rerun it.
    pub fn push(&mut self, c: char) {
        self.text.push(c);
        self.refilter();
    }

    /// Drop the last typed character and rerun the query.
    pub fn backspace(&mut self) {
        self.text.pop();
        self.refilter();
    }

    /// Move the highlight within the matches, wrapping; one page
    /// per PgUp/PgDn like the recipe search.
    pub fn move_cursor(&mut self, dir: i32) {
        let len = self.matches.len() as i32;
        if len == 0 {
            self.cursor = -1;
            return;
        }
        if self.cursor < 0 {
            self.cursor = if dir > 0 { 0 } else { len - 1 };
            return;
        }
        self.cursor = (self.cursor + dir).rem_euclid(len);
    }
}

fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.clamp(lo, hi)
}

/// Cycle a value through an ordered list, wrapping at the ends.
fn cycle_idx(len: usize, idx: usize, dir: i32) -> usize {
    (idx as i32 + dir).rem_euclid(len as i32) as usize
}

/// Step a string choice through its list: the next or previous
/// entry, wrapping. A current value not on the list (empty, or
/// carried from a hand-typed save) starts from the first entry,
/// like the Output format row's not-on-list wire value. An empty
/// list refuses to move.
fn stepped_choice(current: &str, list: &[String], dir: i32) -> String {
    if list.is_empty() {
        return current.to_string();
    }
    let idx = list.iter().position(|v| v == current).unwrap_or(0);
    list[cycle_idx(list.len(), idx, dir)].clone()
}

/// Exposure compensation as a photographer reads it: whole stops plus
/// thirds, from the wire value in milli-EV. Every legal table entry is
/// an exact multiple of 1/3 EV, so the split is integer thirds.
fn render_ev_thirds(milli_ev: i32) -> String {
    let thirds = (milli_ev as f64 / (1000.0 / 3.0)).round() as i32;
    let sign = if thirds < 0 {
        '-'
    } else {
        if thirds == 0 {
            return "0".into();
        } else {
            '+'
        }
    };
    let thirds = thirds.abs();
    let (whole, frac) = (thirds / 3, thirds % 3);
    match (whole, frac) {
        (0, f) => format!("{sign}{f}/3"),
        (w, 0) => format!("{sign}{w}"),
        (w, f) => format!("{sign}{w} {f}/3"),
    }
}

/// Highlight or shadow tone in half stops: the field carries the wire
/// value (x10, so 15 is +1.5), and half-step cells print the fraction.
/// The sign is taken from the value and the digits from its absolute
/// value: -5 divided by 10 truncates to 0, so a plain format of the
/// quotient would print "+0.5" for a minus half step.
fn render_halves(wire: i32) -> String {
    let sign = if wire < 0 { '-' } else { '+' };
    let mag = wire.abs();
    if mag % 10 == 0 {
        format!("{sign}{}", mag / 10)
    } else {
        format!("{sign}{}.5", mag / 10)
    }
}

/// Step a tone field within the camera's grid: -2..+4 in 0.5 steps on
/// Std2 bodies, whole steps on Std1. Without a group the grid is
/// unknown and the pane keeps its whole-step reach.
fn step_tone(v: i32, dir: i32, caps: &Option<PropertyGroup>, element: &str) -> i32 {
    let step = match variant(caps, element) {
        Some("Std2") => 5,
        _ => 10,
    };
    let (lo, hi) = if caps.is_some() { (-20, 40) } else { (-40, 40) };
    clamp(v + step * dir, lo, hi)
}

/// The dynamic-range row steps through the wire values the library
/// validates (rawst_link::profile::DYNAMIC_RANGE_STEPS); the unused
/// default view value (0) cycles as if it were 100.
const DR_STEPS: [i32; 3] = rawst_link::profile::DYNAMIC_RANGE_STEPS;

/// The caps element a row is gated on, if any. `None` on the metadata
/// rows (they have no wire cell to refuse) and on rows every group in
/// the table carries (`Color`, `Sharpness`, `Color space`): their
/// element column is universal in ConversionCaps.xml.
fn caps_gate(caps: &Option<PropertyGroup>, elements: &[&'static str]) -> bool {
    elements.is_empty() || elements.iter().all(|e| offered(caps, e))
}

/// The warm-cool dial limit of the attached body: 18 on
/// MonochromaticColor bodies, 9 on BlackImageTone ones (the same
/// axis under its legacy element name). Without a group the wider
/// limit; the camera drops what it does not honor.
fn mono_dial_max(caps: &Option<PropertyGroup>) -> i32 {
    if offered(caps, "MonochromaticColor") {
        18
    } else if offered(caps, "BlackImageTone") {
        9
    } else {
        18
    }
}

/// The capability element a row is gated on.
fn offered(caps: &Option<PropertyGroup>, element: &str) -> bool {
    match caps {
        None => true,
        Some(group) => !matches!(group.get(element), Element::AbsentOrFalse),
    }
}

/// The variant label of an element when the group gives it one.
fn variant<'a>(caps: &'a Option<PropertyGroup>, element: &str) -> Option<&'a str> {
    caps.as_ref()?.variant(element)
}

/// The exposure-bias grid the group's range token declares. The token
/// ("M2P3") is in stops; the pane's grid is the same range at 1/3-EV
/// steps in milli-EV. Without a group, or for an unparsable token, the
/// library's measured table is the grid.
fn exposure_grid(caps: &Option<PropertyGroup>) -> Vec<i32> {
    use rawst_link::profile::EXPOSURE_BIAS_STEPS_MILLI_EV;
    let Some(group) = caps else {
        return EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec();
    };
    let Element::Text(token) = group.get("ExposureBiasRange") else {
        return EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec();
    };
    let Some((lo, hi)) = range_stops(&token) else {
        return EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec();
    };
    (-lo * 3..=hi * 3)
        .map(|thirds| ((thirds as f64) * (1000.0 / 3.0)).round() as i32)
        .collect()
}

/// Parse a range token: "M2P3" is minus 2 to plus 3 EV.
fn range_stops(token: &str) -> Option<(i32, i32)> {
    let p = token.find('P')?;
    if !token.starts_with('M') {
        return None;
    }
    Some((token[1..p].parse().ok()?, token[p + 1..].parse().ok()?))
}

/// Where an off-grid exposure-bias value sits in the grid when first
/// stepping: the zero-EV entry, so an unusual as-shot value still
/// steps onto the grid at the center.
fn default_grid_index(grid: &[i32]) -> usize {
    grid.iter().position(|v| *v == 0).unwrap_or(0)
}

/// Largest film-simulation wire code the camera's variant offers:
/// Std1 spans the 15 classic codes and each later variant adds exactly
/// one (Std6 ends at Reala, code 20).
fn film_max_code(caps: &Option<PropertyGroup>) -> Option<i32> {
    let label = variant(caps, "FilmSimulation")?;
    let n = label.strip_prefix("Std")?.parse::<i32>().ok()?;
    Some(14 + n)
}

/// The subset of `all` whose wire code is at most `max`, order kept.
/// Filtered by code, never by position, so a reorder of the menu
/// cannot change which sims are offered.
fn films_offered(all: &[FilmSimulation], max: i32) -> Vec<FilmSimulation> {
    all.iter().filter(|v| v.wire() <= max).copied().collect()
}

/// Film entries the camera's variant offers; the full list without a
/// variant or without capability data.
fn film_list(caps: &Option<PropertyGroup>) -> Vec<FilmSimulation> {
    match film_max_code(caps) {
        Some(max) => films_offered(&FILM_SIMULATIONS, max),
        None => FILM_SIMULATIONS.to_vec(),
    }
}

/// WB modes the camera's variant offers, plus the trailing As Shot
/// pseudo-entry. Std2 bodies lead with the two auto modes, matching
/// the binary's Std2 list order.
fn wb_list(caps: &Option<PropertyGroup>) -> Vec<WhiteBalance> {
    let mut list: Vec<WhiteBalance> = WHITE_BALANCES.to_vec();
    if variant(caps, "WhiteBalance") == Some("Std2") {
        list.insert(0, WhiteBalance::AutoWhite);
        list.insert(2, WhiteBalance::AutoAmbience);
    }
    list
}

/// Output formats the camera's variant offers, by wire code: Std1 JPEG
/// and 8-bit TIFF, Ext1 adds 16-bit TIFF, Ext2 adds HEIF. The full
/// list without a variant or without capability data.
fn format_list(caps: &Option<PropertyGroup>) -> Vec<OutputFormat> {
    let allowed: &[i32] = match variant(caps, "FileType") {
        Some("Std1") => &[7, 9],
        Some("Ext1") => &[7, 9, 11],
        Some("Ext2") => &[7, 9, 11, 18],
        _ => return OUTPUT_FORMATS.to_vec(),
    };
    OUTPUT_FORMATS
        .iter()
        .filter(|v| allowed.contains(&v.wire()))
        .copied()
        .collect()
}

/// Grain entries the camera's variant offers. The strengths are always
/// offered; the Large sizes only on Std2 bodies.
fn grain_list(caps: &Option<PropertyGroup>) -> Vec<Grain> {
    match variant(caps, "GrainEffect") {
        Some("Std1") => GRAIN_EFFECTS
            .iter()
            .filter(|v| v.wire() <= 3)
            .copied()
            .collect(),
        _ => GRAIN_EFFECTS.to_vec(),
    }
}

/// Index of the Kelvin preset ladder nearest the value: the exact
/// index when the value is a preset, which stepping maintains.
fn kelvin_preset_index(value: i32) -> usize {
    if let Some(i) = WB_KELVIN_PRESETS.iter().position(|p| *p == value) {
        return i;
    }
    WB_KELVIN_PRESETS
        .iter()
        .enumerate()
        .min_by_key(|(_, p)| (*p - value).abs())
        .map(|(i, _)| i)
        .unwrap_or(0)
}

impl SettingsUi {
    /// Open the `/` prompt on the highlighted row. Number rows offer
    /// the typed-number prompt; the Title row offers free text (a
    /// recipe's name is not a list). Sensor and Camera are choice
    /// lists: their `/` opens the list filter instead
    /// (`open_row_filter`). Returns false when the row takes
    /// none, so the caller can say so.
    pub fn open_prompt(&mut self, settings: &RawSettingsView, meta: &RecipeMeta) -> bool {
        let Some(row) = self.rows.get(self.selected) else {
            return false;
        };
        let current = match row.meta {
            Some(MetaField::Title) => meta.title.clone(),
            Some(MetaField::Sensor | MetaField::Camera) => return false,
            None => {
                let Some(typed) = &row.typed else {
                    return false;
                };
                (typed.current)(settings)
            }
        };
        self.prompt = Some(Prompt::open(self.selected, current));
        true
    }

    /// Open the `/` filter over the highlighted metadata row's
    /// choice list (Sensor or Camera), with the highlight starting
    /// on the row's current value when the list holds it. Returns
    /// false when the row is not a choice-list row or its list is
    /// empty (no DB), so the caller can warn instead.
    pub fn open_row_filter(&mut self, meta: &RecipeMeta) -> bool {
        let Some(row) = self.rows.get(self.selected) else {
            return false;
        };
        let (current, choices) = match row.meta {
            Some(MetaField::Sensor) => (meta.sensor.clone(), self.sensors.clone()),
            Some(MetaField::Camera) => (meta.camera.clone(), self.cameras.clone()),
            _ => return false,
        };
        match RowFilter::open(self.selected, &current, choices) {
            Some(filter) => {
                self.row_filter = Some(filter);
                true
            }
            None => false,
        }
    }

    /// Apply the open row filter's highlighted entry to its
    /// field: plain edit of the one metadata cell. Closing with
    /// nothing highlighted applies nothing. Returns false when no
    /// filter is open, so the caller can fall through.
    pub fn apply_row_filter(&mut self, meta: &mut RecipeMeta) -> bool {
        let Some(filter) = self.row_filter.take() else {
            return false;
        };
        let Some(choice) = filter.highlighted().map(str::to_string) else {
            return true;
        };
        let Some(row) = self.rows.get(filter.row) else {
            return true;
        };
        match row.meta {
            Some(MetaField::Sensor) => meta.sensor = choice,
            Some(MetaField::Camera) => meta.camera = choice,
            _ => {}
        }
        true
    }
}

/// All 29 pane rows, each tagged with the capability element(s) that
/// gate it, in pane order (MODES-PLAN.md section 1).
fn all_rows() -> Vec<Row> {
    vec![
        // Metadata rows: recipe identity, carried by `App::meta`, not
        // by RawSettingsView. Bright only in Storage; their step and
        // typed hooks are stubs — `step_row` and `apply_prompt` route
        // metadata rows through the stores (`row.meta` decides).
        Row {
            label: "Title",
            render: |_s, _caps| String::new(),
            step: |_s, _d, _caps| {},
            reset: None,
            typed: None,
            class: RowClass::Metadata,
            meta: Some(MetaField::Title),
            elements: &[],
        },
        Row {
            label: "Sensor",
            render: |_s, _caps| String::new(),
            step: |_s, _d, _caps| {},
            reset: None,
            typed: None,
            class: RowClass::Metadata,
            meta: Some(MetaField::Sensor),
            elements: &[],
        },
        Row {
            label: "Camera",
            render: |_s, _caps| String::new(),
            step: |_s, _d, _caps| {},
            reset: None,
            typed: None,
            class: RowClass::Metadata,
            meta: Some(MetaField::Camera),
            elements: &[],
        },
        Row {
            label: "Output format",
            render: |s, caps| {
                format_list(caps)
                    .iter()
                    .find(|v| **v == s.file_type)
                    .map(|v| v.label().to_string())
                    .unwrap_or_default()
            },
            step: |s, d, caps| {
                let list = format_list(caps);
                let i = list.iter().position(|v| *v == s.file_type).unwrap_or(0);
                s.file_type = list[cycle_idx(list.len(), i, d)];
            },
            reset: Some(field_reset!(file_type)),
            typed: None,
            class: RowClass::OutputFormat,
            meta: None,
            elements: &["FileType"],
        },
        Row {
            label: "Film simulation",
            render: |s, caps| {
                film_list(caps)
                    .iter()
                    .find(|v| **v == s.film_simulation)
                    .map(|v| v.label().to_string())
                    .unwrap_or_default()
            },
            step: |s, d, caps| {
                let list = film_list(caps);
                let i = list
                    .iter()
                    .position(|v| *v == s.film_simulation)
                    .unwrap_or(0);
                s.film_simulation = list[cycle_idx(list.len(), i, d)];
            },
            reset: Some(field_reset!(film_simulation)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["FilmSimulation"],
        },
        Row {
            label: "White balance",
            render: |s, caps| {
                if s.wb_source == WhiteBalanceSource::AsShot {
                    "As Shot".to_string()
                } else {
                    wb_list(caps)
                        .iter()
                        .find(|v| **v == s.white_balance)
                        .map(|v| v.label().to_string())
                        .unwrap_or_default()
                }
            },
            step: |s, d, caps| {
                let list = wb_list(caps);
                let last = list.len() - 1;
                if s.wb_source == WhiteBalanceSource::AsShot {
                    // Step from As Shot into the mode list: right
                    // enters at the first mode, left wraps from the
                    // far end.
                    s.wb_source = WhiteBalanceSource::CameraMode;
                    s.white_balance = if d >= 0 { list[0] } else { list[last - 1] };
                    return;
                }
                let i = list.iter().position(|v| *v == s.white_balance).unwrap_or(0);
                let j = cycle_idx(list.len(), i, d);
                if j == last {
                    // Wrapped past the last mode back onto "As
                    // Shot"; the source follows the pseudo-entry.
                    s.wb_source = WhiteBalanceSource::AsShot;
                } else {
                    s.white_balance = list[j];
                }
            },
            reset: Some(wb_reset),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["WhiteBalance"],
        },
        Row {
            label: "Color temperature",
            render: |s, _caps| format!("{} K", s.color_temperature),
            step: |s, d, caps| match variant(caps, "WBColorTemp") {
                // Fine-Kelvin bodies step 10 K across the range.
                // An off-grid as-shot value first moves to the
                // adjacent grid point in the stepped direction
                // (ceil stepping up, floor stepping down), so the
                // pane only ever shows a value the camera honors.
                Some("Std2") => {
                    let v = s.color_temperature;
                    let target = if v % 10 == 0 {
                        v + 10 * d
                    } else if d >= 0 {
                        (v + 9) / 10 * 10
                    } else {
                        v / 10 * 10
                    };
                    s.color_temperature = clamp(target, KELVIN_MIN, KELVIN_MAX);
                }
                // Preset-only bodies step the 31-preset ladder.
                Some("Std1") => {
                    let i = kelvin_preset_index(s.color_temperature);
                    let j = (i as i32 + d).clamp(0, WB_KELVIN_PRESETS.len() as i32 - 1) as usize;
                    s.color_temperature = WB_KELVIN_PRESETS[j];
                }
                _ => {
                    s.color_temperature =
                        clamp(s.color_temperature + 100 * d, KELVIN_MIN, KELVIN_MAX)
                }
            },
            reset: Some(field_reset!(color_temperature)),
            typed: Some(TypedValue {
                current: |s| s.color_temperature.to_string(),
                // A typed value lands on what the body honors, the
                // same way stepping does: clamped to the range,
                // snapped to the 10 K grid on fine-Kelvin bodies,
                // snapped to the nearest preset on preset bodies.
                apply: |s, value, caps| {
                    let v = value.clamp(KELVIN_MIN, KELVIN_MAX);
                    s.color_temperature = match variant(caps, "WBColorTemp") {
                        Some("Std2") => (v + 5) / 10 * 10,
                        Some("Std1") => WB_KELVIN_PRESETS[kelvin_preset_index(v)],
                        _ => v,
                    };
                },
            }),
            class: RowClass::Ordinary,
            meta: None,
            elements: &["WBColorTemp"],
        },
        Row {
            label: "WB shift R",
            render: |s, _caps| format!("{:+}", s.wb_shift_r),
            step: |s, d, _caps| s.wb_shift_r = clamp(s.wb_shift_r + d, -9, 9),
            reset: Some(field_reset!(wb_shift_r)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["WBShift_RB"],
        },
        Row {
            label: "WB shift B",
            render: |s, _caps| format!("{:+}", s.wb_shift_b),
            step: |s, d, _caps| s.wb_shift_b = clamp(s.wb_shift_b + d, -9, 9),
            reset: Some(field_reset!(wb_shift_b)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["WBShift_RB"],
        },
        Row {
            label: "Exposure bias",
            render: |s, _caps| render_ev_thirds(s.exposure_bias_milli_ev),
            step: |s, d, caps| {
                let grid = exposure_grid(caps);
                let i = grid
                    .iter()
                    .position(|v| *v == s.exposure_bias_milli_ev)
                    .unwrap_or_else(|| default_grid_index(&grid));
                let i = (i as i32 + d).clamp(0, grid.len() as i32 - 1) as usize;
                s.exposure_bias_milli_ev = grid[i];
            },
            reset: Some(field_reset!(exposure_bias_milli_ev)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["ExposureBias"],
        },
        Row {
            label: "Highlight tone",
            render: |s, _caps| render_halves(s.highlight_tone),
            step: |s, d, caps| {
                s.highlight_tone = step_tone(s.highlight_tone, d, caps, "HighlightTone")
            },
            reset: Some(field_reset!(highlight_tone)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["HighlightTone"],
        },
        Row {
            label: "Shadow tone",
            render: |s, _caps| render_halves(s.shadow_tone),
            step: |s, d, caps| s.shadow_tone = step_tone(s.shadow_tone, d, caps, "ShadowTone"),
            reset: Some(field_reset!(shadow_tone)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["ShadowTone"],
        },
        Row {
            label: "Color",
            render: |s, _caps| format!("{:+}", s.color),
            step: |s, d, _caps| s.color = clamp(s.color + d, -4, 4),
            reset: Some(field_reset!(color)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &[],
        },
        Row {
            label: "Sharpness",
            render: |s, _caps| format!("{:+}", s.sharpness),
            step: |s, d, _caps| s.sharpness = clamp(s.sharpness + d, -4, 4),
            reset: Some(field_reset!(sharpness)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &[],
        },
        Row {
            label: "Noise reduction",
            render: |s, _caps| format!("{:+}", s.noise_reduction),
            step: |s, d, _caps| s.noise_reduction = clamp(s.noise_reduction + d, -4, 4),
            reset: Some(field_reset!(noise_reduction)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["NoiseReduction"],
        },
        Row {
            label: "Grain effect",
            render: |s, caps| {
                // Strength Off renders regardless of the size cell.
                grain_list(caps)
                    .iter()
                    .find(|v| **v == s.grain)
                    .map(|v| v.label().to_string())
                    .unwrap_or_default()
            },
            step: |s, d, _caps| {
                // Cycles the strength only, keeping the size the
                // size row set: Off carries no size, Large stays
                // Large across the strength change.
                let strengths = [Grain::Off, Grain::WeakSmall, Grain::StrongSmall];
                let cur = s.grain;
                let large = matches!(cur, Grain::WeakLarge | Grain::StrongLarge);
                let base = match cur {
                    Grain::WeakLarge => Grain::WeakSmall,
                    Grain::StrongLarge => Grain::StrongSmall,
                    g => g,
                };
                let i = strengths.iter().position(|g| *g == base).unwrap_or(0);
                let next = strengths[cycle_idx(3, i, d)];
                s.grain = match (next, large) {
                    (Grain::WeakSmall, true) => Grain::WeakLarge,
                    (Grain::StrongSmall, true) => Grain::StrongLarge,
                    _ => next,
                };
            },
            reset: Some(field_reset!(grain)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["GrainEffect"],
        },
        Row {
            label: "Grain size",
            render: |s, caps| {
                // Strength Off renders as if size were Off too.
                if s.grain == Grain::Off {
                    return "Off".to_string();
                }
                // Large is Std2-only; a Std1 list has no Large.
                let large = grain_list(caps)
                    .iter()
                    .any(|v| matches!(v, Grain::StrongLarge));
                if large && matches!(s.grain, Grain::WeakLarge | Grain::StrongLarge) {
                    "Large".to_string()
                } else {
                    "Small".to_string()
                }
            },
            step: |s, d, caps| {
                // A strength of Off carries no size to change.
                if s.grain == Grain::Off {
                    return;
                }
                let large = grain_list(caps)
                    .iter()
                    .any(|v| matches!(v, Grain::StrongLarge));
                if !large {
                    return;
                }
                s.grain = match (s.grain, d >= 0) {
                    (Grain::WeakSmall, true) | (Grain::WeakLarge, false) => Grain::WeakSmall,
                    (Grain::StrongSmall, true) | (Grain::StrongLarge, false) => Grain::StrongSmall,
                    (Grain::WeakSmall, false) | (Grain::WeakLarge, true) => Grain::WeakLarge,
                    (Grain::StrongSmall, false) | (Grain::StrongLarge, true) => Grain::StrongLarge,
                    _ => s.grain,
                };
            },
            reset: Some(field_reset!(grain)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["GrainEffect"],
        },
        Row {
            label: "Color chrome",
            render: |s, _caps| s.color_chrome.label().to_string(),
            step: |s, d, _caps| {
                let i = EFFECTS
                    .iter()
                    .position(|v| *v == s.color_chrome)
                    .unwrap_or(0);
                s.color_chrome = EFFECTS[cycle_idx(EFFECTS.len(), i, d)];
            },
            reset: Some(field_reset!(color_chrome)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["ChromeEffect"],
        },
        Row {
            label: "Color chrome blue",
            render: |s, _caps| s.color_chrome_blue.label().to_string(),
            step: |s, d, _caps| {
                let i = EFFECTS
                    .iter()
                    .position(|v| *v == s.color_chrome_blue)
                    .unwrap_or(0);
                s.color_chrome_blue = EFFECTS[cycle_idx(EFFECTS.len(), i, d)];
            },
            reset: Some(field_reset!(color_chrome_blue)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["ColorChromeBlue"],
        },
        Row {
            label: "Smooth skin",
            render: |s, _caps| s.smooth_skin.label().to_string(),
            step: |s, d, _caps| {
                let i = EFFECTS
                    .iter()
                    .position(|v| *v == s.smooth_skin)
                    .unwrap_or(0);
                s.smooth_skin = EFFECTS[cycle_idx(EFFECTS.len(), i, d)];
            },
            reset: Some(field_reset!(smooth_skin)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["SmoothSkinEffect"],
        },
        Row {
            label: "Clarity",
            render: |s, _caps| format!("{:+}", s.clarity),
            step: |s, d, _caps| s.clarity = clamp(s.clarity + d, -5, 5),
            reset: Some(field_reset!(clarity)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["Clarity"],
        },
        Row {
            label: "Portrait enhancer",
            render: |s, _caps| s.portrait_enhancer.label().to_string(),
            step: |s, d, _caps| {
                let i = PORTRAIT_ENHANCERS
                    .iter()
                    .position(|v| *v == s.portrait_enhancer)
                    .unwrap_or(0);
                s.portrait_enhancer = PORTRAIT_ENHANCERS[cycle_idx(PORTRAIT_ENHANCERS.len(), i, d)];
            },
            reset: Some(field_reset!(portrait_enhancer)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["PortraitEnhancer"],
        },
        Row {
            // The warm-cool axis: MonochromaticColor bodies (dial 18),
            // BlackImageTone bodies (the element's legacy name, dial
            // 9). No group carries both elements true.
            label: "Mono warm-cool",
            render: |s, _caps| format!("{:+}", s.mono_warm_cool),
            step: |s, d, caps| {
                let hi = mono_dial_max(caps);
                s.mono_warm_cool = clamp(s.mono_warm_cool + d, -hi, hi);
            },
            reset: Some(field_reset!(mono_warm_cool)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["MonochromaticColor", "BlackImageTone"],
        },
        Row {
            label: "Mono magenta-green",
            render: |s, _caps| format!("{:+}", s.mono_green_magenta),
            step: |s, d, _caps| s.mono_green_magenta = clamp(s.mono_green_magenta + d, -18, 18),
            reset: Some(field_reset!(mono_green_magenta)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &["MonochromaticColor"],
        },
        Row {
            label: "Color space",
            render: |s, _caps| s.color_space.label().to_string(),
            step: |s, _d, _caps| {
                s.color_space = if s.color_space == ColorSpace::AdobeRgb {
                    ColorSpace::Srgb
                } else {
                    ColorSpace::AdobeRgb
                }
            },
            reset: Some(field_reset!(color_space)),
            typed: None,
            class: RowClass::Ordinary,
            meta: None,
            elements: &[],
        },
        Row {
            label: "Dynamic range",
            render: |s, _caps| format!("{}", s.dynamic_range),
            step: |s, d, _caps| {
                let i = match DR_STEPS.iter().position(|v| *v == s.dynamic_range) {
                    Some(i) => i,
                    // The default view's 0 (and any unset value)
                    // enters the cycle as if it were 100.
                    None if d >= 0 => DR_STEPS.len() - 1,
                    None => 0,
                };
                s.dynamic_range = DR_STEPS[cycle_idx(DR_STEPS.len(), i, d)];
            },
            reset: Some(field_reset!(dynamic_range)),
            typed: None,
            class: RowClass::Capture,
            meta: None,
            elements: &["DynamicRange"],
        },
        Row {
            label: "D-Range priority",
            render: |s, _caps| s.d_range_priority.label().to_string(),
            step: |s, d, _caps| {
                let i = DRANGE_PRIORITIES
                    .iter()
                    .position(|v| *v == s.d_range_priority)
                    .unwrap_or(0);
                s.d_range_priority = DRANGE_PRIORITIES[cycle_idx(DRANGE_PRIORITIES.len(), i, d)];
            },
            reset: Some(field_reset!(d_range_priority)),
            typed: None,
            class: RowClass::Capture,
            meta: None,
            elements: &["WideDynamicRange"],
        },
        Row {
            label: "Lens modulation",
            render: |s, _caps| if s.lens_modulation_on { "On" } else { "Off" }.to_string(),
            step: |s, _d, _caps| s.lens_modulation_on = !s.lens_modulation_on,
            reset: Some(field_reset!(lens_modulation_on)),
            typed: None,
            class: RowClass::Capture,
            meta: None,
            elements: &["LensModulationOpt"],
        },
        Row {
            label: "Teleconverter",
            render: |s, _caps| if s.digital_teleconv_on { "On" } else { "Off" }.to_string(),
            step: |s, _d, _caps| s.digital_teleconv_on = !s.digital_teleconv_on,
            reset: Some(field_reset!(digital_teleconv_on)),
            typed: None,
            class: RowClass::Capture,
            meta: None,
            elements: &["DigitalTeleConv"],
        },
    ]
}

/// Every pane row, all 29, in pane order. Caps never remove a row
/// (MODES-PLAN.md section 2): value lists keep their caps filtering,
/// the row list does not.
fn rows_for(_caps: &Option<PropertyGroup>) -> Vec<Row> {
    all_rows()
}

impl SettingsUi {
    pub fn new() -> Self {
        let caps = None;
        Self {
            rows: rows_for(&caps),
            selected: 0,
            caps,
            prompt: None,
            row_filter: None,
            sensors: Vec::new(),
            cameras: Vec::new(),
        }
    }

    /// Apply the attached camera's capability group, or clear it.
    /// Value lists follow its variants; rows it refuses stay but go
    /// dark in every mode (`row_is_editable`). The cursor is clamped
    /// into the row list: main.rs indexes rows[selected] on every
    /// key, so an index left past the end would panic.
    pub fn set_caps(&mut self, group: Option<PropertyGroup>) {
        self.caps = group;
        self.rows = rows_for(&self.caps);
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        // The prompt edits a row by index; after a rebuild the index
        // may point elsewhere, so an open prompt is cancelled. The
        // choice filter edits one row the same way.
        self.prompt = None;
        self.row_filter = None;
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.rows.is_empty() {
            return;
        }
        let len = self.rows.len() as i32;
        self.selected = (self.selected as i32 + delta).rem_euclid(len) as usize;
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawst_link::settings::{DRangePriority, PortraitEnhancer, KELVIN_MAX};

    fn x_t5_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-T5_0200")
    }

    fn x_h1_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-H1_0100")
    }

    fn row<'a>(ui: &'a SettingsUi, label: &str) -> &'a Row {
        ui.rows.iter().find(|r| r.label == label).unwrap()
    }

    fn camera_mode() -> Mode {
        Mode::Camera
    }

    fn recipe_mode() -> Mode {
        Mode::Recipe(RecipePane::default())
    }

    fn storage_mode() -> Mode {
        Mode::Storage(EditPane {
            snapshot: EntrySnapshot {
                values: RawSettingsView::default(),
                meta: RecipeMeta::default(),
            },
            save: None,
        })
    }

    /// The one editability rule, as the tests read it: mode, row,
    /// camera, caps.
    fn editable(mode: &Mode, row: &Row, connected: bool, caps: &Option<PropertyGroup>) -> bool {
        row_is_editable(mode, row, &Env { connected, caps })
    }

    #[test]
    fn file_filter_ranks_and_filters() {
        let entries = vec![
            ("..".to_string(), true),
            ("DSCF0001.RAF".to_string(), false),
            ("DSCF0002.JPG".to_string(), false),
            ("xt5-raw-study".to_string(), true),
            ("notes.txt".to_string(), false),
        ];
        // Empty text matches everything in pane order.
        let f = FileFilter::new("", &entries);
        assert_eq!(f.matches, vec![0, 1, 2, 3, 4]);
        // Subsequence match, case-insensitive.
        let f = FileFilter::new("XT5", &entries);
        assert_eq!(f.matches, vec![3]);
        let f = FileFilter::new("dscf0", &entries);
        assert!(!f.matches.is_empty());
        // A prefix hit on the RAF files ranks ahead of a scattered
        // one, and ties keep pane order.
        let f = FileFilter::new("dscf000", &entries);
        assert_eq!(f.matches, vec![1, 2]);
        // No match at all.
        let f = FileFilter::new("zzz", &entries);
        assert!(f.matches.is_empty());
    }

    #[test]
    fn file_filter_editing_recomputes() {
        let entries = vec![
            ("DSCF0001.RAF".to_string(), false),
            ("DSCF0002.RAF".to_string(), false),
        ];
        let mut f = FileFilter::new("", &entries);
        assert_eq!(f.matches.len(), 2);
        f.push('0', &entries);
        f.push('1', &entries);
        assert_eq!(f.matches, vec![0], "01 hits only DSCF0001");
        f.backspace(&entries);
        f.backspace(&entries);
        assert_eq!(f.matches.len(), 2, "back to the full list");
    }

    #[test]
    fn app_filter_lifecycle() {
        let dir = std::env::temp_dir().join("rawst-filter-test");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["DSCF0001.RAF", "DSCF0002.RAF"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let mut app = App::new(dir.clone(), crate::preview::PreviewPane::default());
        // reload_dir with an open filter recomputes matches.
        app.open_file_filter();
        if let Some(f) = app.file_filter.as_mut() {
            f.push('2', &app.entries);
        }
        app.selected = 0;
        assert_eq!(app.visible_entry().unwrap().0, "DSCF0002.RAF");
        app.move_selection(1);
        assert_eq!(app.selected, 0, "one match, wrap stays put");
        // Closing keeps the cursor on the entry it rested on.
        app.close_file_filter();
        assert!(app.file_filter.is_none());
        assert_eq!(app.visible_entry().unwrap().0, "DSCF0002.RAF");
        assert_eq!(
            app.selected_raf().unwrap().file_name().unwrap(),
            "DSCF0002.RAF"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_caps_keeps_the_full_pane() {
        let ui = SettingsUi::new();
        assert_eq!(ui.rows.len(), 29);
        let mut ui = SettingsUi::new();
        ui.selected = 28;
        ui.set_caps(None);
        assert_eq!(ui.rows.len(), 29);
        assert_eq!(ui.selected, 28);
        assert_eq!(film_list(&ui.caps).len(), 20);
        assert_eq!(format_list(&ui.caps).len(), 4);
        // The two extra pre-Std2 auto modes beyond the base 13.
        assert_eq!(wb_list(&ui.caps).len(), 13);
        assert_eq!(grain_list(&ui.caps).len(), 5);
    }

    #[test]
    fn x_t5_keeps_all_rows_but_filters_value_lists() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        assert_eq!(ui.rows.len(), 29, "caps never remove rows");
        // Std6 films, Ext2 formats, Std2 WB with both auto modes.
        assert_eq!(film_list(&ui.caps).len(), 20);
        assert_eq!(format_list(&ui.caps).len(), 4);
        assert_eq!(wb_list(&ui.caps).len(), 15);
        assert_eq!(grain_list(&ui.caps).len(), 5);
    }

    #[test]
    fn x_h1_keeps_all_rows_but_darkens_caps_refused() {
        // Caps never hide rows (MODES-PLAN.md section 2): X-H1's
        // absent elements leave the row present, dark in every mode.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps());
        let labels: Vec<&str> = ui.rows.iter().map(|r| r.label).collect();
        for present in [
            "Output format",
            "Color chrome",
            "Color chrome blue",
            "Smooth skin",
            "Clarity",
        ] {
            assert!(labels.contains(&present), "{present} must stay on X-H1");
        }
        assert_eq!(ui.rows.len(), 29);
        // Caps-refused rows are dark in every mode, value rows bright
        // where the mode allows edits.
        for label in [
            "Clarity",
            "Smooth skin",
            "Portrait enhancer",
            "Mono warm-cool",
            "Mono magenta-green",
            "Teleconverter",
        ] {
            let r = row(&ui, label);
            for mode in [camera_mode(), recipe_mode(), storage_mode()] {
                assert!(
                    !editable(&mode, r, true, &ui.caps),
                    "{label} must be dark in {mode:?}"
                );
            }
        }
        let hl = row(&ui, "Highlight tone");
        assert!(editable(&camera_mode(), hl, true, &ui.caps));
        let dr = row(&ui, "D-Range priority");
        assert!(
            !editable(&camera_mode(), dr, true, &ui.caps),
            "WideDynamicRange rows stay dark in Camera"
        );
    }

    #[test]
    fn set_caps_moves_cursor_into_range() {
        let mut ui = SettingsUi::new();
        let clarity = ui.rows.iter().position(|r| r.label == "Clarity").unwrap();
        ui.selected = clarity;
        ui.set_caps(x_h1_caps());
        assert!(ui.selected < ui.rows.len());
        // Stepping from the clamped cursor must not panic; the pre-fix
        // behavior indexed a row that no longer exists.
        let mut s = RawSettingsView::default();
        (ui.rows[ui.selected].step)(&mut s, 1, &ui.caps);
        (ui.rows[ui.selected].step)(&mut s, -1, &ui.caps);
    }

    #[test]
    fn tone_steps_halves_on_std2_whole_on_std1() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let hl = row(&ui, "Highlight tone");
        let mut s = RawSettingsView::default();
        (hl.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.highlight_tone, 5);
        (hl.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.highlight_tone, 10);
        // Half-step rendering and the variant clamp.
        assert_eq!((hl.render)(&s, &ui.caps), "+1");
        s.highlight_tone = 15;
        assert_eq!((hl.render)(&s, &ui.caps), "+1.5");
        (hl.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.highlight_tone, 10);
        s.highlight_tone = 50;
        (hl.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.highlight_tone, 40, "variant grid ends at +4");
        s.highlight_tone = -30;
        (hl.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.highlight_tone, -20, "variant grid starts at -2");

        // Std1 bodies step whole stops.
        ui.set_caps(x_h1_caps());
        let hl = row(&ui, "Highlight tone");
        let mut s = RawSettingsView::default();
        (hl.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.highlight_tone, 10);
    }

    #[test]
    fn wb_offers_std2_auto_modes() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let list = wb_list(&ui.caps);
        let names: Vec<&str> = list.iter().map(|v| v.label()).collect();
        assert!(names.contains(&"Auto White"));
        assert!(names.contains(&"Auto Ambience"));
        // The binary's Std2 order: the two auto modes lead.
        assert_eq!(names[0], "Auto White");
        assert_eq!(names[1], "Auto");
        assert_eq!(names[2], "Auto Ambience");
        assert_eq!(list.last().unwrap().label(), "As Shot");
        // Cycling from As Shot through every mode and back reaches the
        // two additions and returns to the As Shot source.
        let wb_row = row(&ui, "White balance");
        let mut s = RawSettingsView::default();
        let mut seen = Vec::new();
        for _ in 0..list.len() {
            (wb_row.step)(&mut s, 1, &ui.caps);
            if s.wb_source == WhiteBalanceSource::CameraMode {
                seen.push(s.white_balance);
            }
        }
        assert_eq!(seen.len(), 14);
        assert!(seen.contains(&WhiteBalance::AutoWhite));
        assert!(seen.contains(&WhiteBalance::AutoAmbience));
        assert_eq!(s.wb_source, WhiteBalanceSource::AsShot);
    }

    fn x_m5_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-M5_0100")
    }

    fn x_t3_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-T3_0100")
    }

    #[test]
    fn d_range_priority_steps_in_edit_scope() {
        // WideDynamicRange is true on both the X-T5 and the X-H1.
        // The row still refuses edits outside Storage mode (the
        // reference app renders it read-only); within scope it
        // cycles Off/Weak/Strong/Auto.
        for caps in [x_t5_caps(), x_h1_caps()] {
            let mut ui = SettingsUi::new();
            ui.set_caps(caps);
            let dr_row = row(&ui, "D-Range priority");
            assert!(!editable(&camera_mode(), dr_row, true, &ui.caps));
            assert!(editable(&storage_mode(), dr_row, true, &ui.caps));
            let mut s = RawSettingsView::default();
            assert_eq!(s.d_range_priority, DRangePriority::Off);
            (dr_row.step)(&mut s, 1, &ui.caps);
            assert_eq!(s.d_range_priority, DRangePriority::Weak);
            (dr_row.step)(&mut s, 1, &ui.caps);
            assert_eq!(s.d_range_priority, DRangePriority::Strong);
            (dr_row.step)(&mut s, 1, &ui.caps);
            assert_eq!(s.d_range_priority, DRangePriority::Auto);
            (dr_row.step)(&mut s, 1, &ui.caps);
            assert_eq!(s.d_range_priority, DRangePriority::Off);
            assert_eq!((dr_row.render)(&s, &ui.caps), "Off");
        }
    }

    #[test]
    fn read_only_rows_step_within_their_edit_scope() {
        // Dynamic range, D-Range priority, lens modulation, and
        // teleconverter are read-only in the reference app: the pane
        // refuses them outside Storage mode and steps them only there.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let mut s = RawSettingsView {
            dynamic_range: 200,
            lens_modulation_on: true,
            digital_teleconv_on: true,
            ..Default::default()
        };
        for label in [
            "Dynamic range",
            "D-Range priority",
            "Lens modulation",
            "Teleconverter",
        ] {
            let r = row(&ui, label);
            assert!(
                !editable(&camera_mode(), r, true, &ui.caps),
                "{label} dark in Camera"
            );
            assert!(
                !editable(&recipe_mode(), r, true, &ui.caps),
                "{label} dark in Recipe"
            );
            assert!(
                editable(&storage_mode(), r, true, &ui.caps),
                "{label} bright in Storage"
            );
        }
        // Dynamic range cycles 100/200/400; 200 steps to 400 and back.
        let dr = row(&ui, "Dynamic range");
        (dr.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.dynamic_range, 400);
        (dr.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.dynamic_range, 100);
        // Lens modulation and teleconverter toggle, D-Range priority
        // cycles from the as-shot value the row starts from.
        let lm = row(&ui, "Lens modulation");
        (lm.step)(&mut s, 1, &ui.caps);
        assert!(!s.lens_modulation_on);
        let tc = row(&ui, "Teleconverter");
        (tc.step)(&mut s, 1, &ui.caps);
        assert!(!s.digital_teleconv_on);
        let dp = row(&ui, "D-Range priority");
        (dp.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.d_range_priority, DRangePriority::Weak);
    }

    #[test]
    fn portrait_enhancer_editable_only_with_the_element() {
        // The XML carries PortraitEnhancer true only on the X-M5 and
        // X-T30III groups; older bodies keep the row but it is dark
        // in every mode.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_m5_caps());
        let pe_row = row(&ui, "Portrait enhancer");
        let mut s = RawSettingsView::default();
        assert_eq!((pe_row.render)(&s, &ui.caps), "Off");
        (pe_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.portrait_enhancer, PortraitEnhancer::Soft);
        (pe_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.portrait_enhancer, PortraitEnhancer::Medium);
        (pe_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.portrait_enhancer, PortraitEnhancer::Hard);
        (pe_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.portrait_enhancer, PortraitEnhancer::Off);
        for caps in [x_t5_caps(), x_h1_caps()] {
            let mut ui = SettingsUi::new();
            ui.set_caps(caps);
            let pe = row(&ui, "Portrait enhancer");
            assert!(ui.rows.iter().any(|r| r.label == "Portrait enhancer"));
            for mode in [camera_mode(), recipe_mode(), storage_mode()] {
                assert!(
                    !editable(&mode, pe, true, &ui.caps),
                    "dark in every mode without the element"
                );
            }
        }
    }

    #[test]
    fn mono_warm_cool_clamps_by_era() {
        // MonochromaticColor-era bodies clamp at +-18; BlackImageTone
        // (the element's legacy name) bodies at +-9.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let wc_row = row(&ui, "Mono warm-cool");
        let mut s = RawSettingsView {
            mono_warm_cool: 18,
            ..Default::default()
        };
        (wc_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.mono_warm_cool, 18, "Std-era clamp is 18");
        s.mono_warm_cool = -18;
        (wc_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.mono_warm_cool, -18);
        assert_eq!((wc_row.render)(&s, &ui.caps), "-18");

        ui.set_caps(x_t3_caps());
        let wc_row = row(&ui, "Mono warm-cool");
        let mut s = RawSettingsView {
            mono_warm_cool: 9,
            ..Default::default()
        };
        (wc_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.mono_warm_cool, 9, "legacy clamp is 9");
        s.mono_warm_cool = -9;
        (wc_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.mono_warm_cool, -9);
    }

    #[test]
    fn mono_magenta_green_gates_on_monochromatic_color() {
        // Only MonochromaticColor-era bodies have the magenta-green
        // axis; the BlackImageTone X-T3 has the warm-cool dial but
        // keeps the magenta-green row dark.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let mg_row = row(&ui, "Mono magenta-green");
        let mut s = RawSettingsView {
            mono_green_magenta: 18,
            ..Default::default()
        };
        (mg_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.mono_green_magenta, 18);
        assert_eq!((mg_row.render)(&s, &ui.caps), "+18");

        ui.set_caps(x_t3_caps());
        let mg = row(&ui, "Mono magenta-green");
        for mode in [camera_mode(), recipe_mode(), storage_mode()] {
            assert!(
                !editable(&mode, mg, true, &ui.caps),
                "BlackImageTone bodies have no magenta-green axis"
            );
        }
    }

    #[test]
    fn teleconverter_row_dark_outside_storage_mode() {
        // DigitalTeleConv renders the crop state; the reference app
        // marks it read-only, so it is dark outside Edit. Within
        // scope it toggles.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let tc_row = row(&ui, "Teleconverter");
        assert!(!editable(&camera_mode(), tc_row, true, &ui.caps));
        assert!(editable(&storage_mode(), tc_row, true, &ui.caps));
        let mut s = RawSettingsView::default();
        assert!(!s.digital_teleconv_on);
        (tc_row.step)(&mut s, 1, &ui.caps);
        assert!(s.digital_teleconv_on, "toggles in scope");
        assert_eq!((tc_row.render)(&s, &ui.caps), "On");
        (tc_row.step)(&mut s, 1, &ui.caps);
        assert!(!s.digital_teleconv_on);
        assert_eq!((tc_row.render)(&s, &ui.caps), "Off");

        // X-H1 lacks the element: the row stays, dark in every mode.
        ui.set_caps(x_h1_caps());
        let tc = row(&ui, "Teleconverter");
        for mode in [camera_mode(), recipe_mode(), storage_mode()] {
            assert!(
                !editable(&mode, tc, true, &ui.caps),
                "dark in every mode without the element"
            );
        }
    }

    #[test]
    fn warm_cool_off_grid_as_shot_renders_untruncated() {
        // The view carries dial units (the 1/10 of the wire cell), so
        // an as-shot +7 renders untruncated, unlike the tone cells'
        // old truncated storage.
        let ui = SettingsUi::new();
        let wc_row = row(&ui, "Mono warm-cool");
        let s = RawSettingsView {
            mono_warm_cool: 7,
            ..Default::default()
        };
        assert_eq!((wc_row.render)(&s, &ui.caps), "+7");
    }

    #[test]
    fn wb_std1_list_is_the_pane_list_unchanged() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps());
        assert_eq!(wb_list(&ui.caps), WHITE_BALANCES.to_vec());
    }

    #[test]
    fn film_cannot_cycle_past_the_variant_on_x_h1() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps()); // FilmSimulation Std2: Eterna is the last
        let film_row = row(&ui, "Film simulation");
        let mut s = RawSettingsView {
            film_simulation: FilmSimulation::Eterna,
            ..Default::default()
        };
        (film_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(
            s.film_simulation,
            FilmSimulation::Provia,
            "must wrap at Eterna"
        );
        for _ in 0..film_list(&ui.caps).len() * 2 {
            (film_row.step)(&mut s, 1, &ui.caps);
            assert!(s.film_simulation.wire() <= 16);
        }
    }

    #[test]
    fn film_filter_is_by_code_not_position() {
        // An arbitrarily ordered array filtered to Std2 (max code 16)
        // keeps exactly the Std2 codes, not a positional prefix.
        let shuffled: [FilmSimulation; 20] = [
            FilmSimulation::RealaAce,           // 20
            FilmSimulation::Provia,             // 1
            FilmSimulation::NostalgicNegative,  // 19
            FilmSimulation::Velvia,             // 2
            FilmSimulation::EternaBleachBypass, // 18
            FilmSimulation::Astia,              // 3
            FilmSimulation::ClassicNegative,    // 17
            FilmSimulation::Eterna,             // 16
            FilmSimulation::Acros,              // 12
            FilmSimulation::Sepia,              // 10
            FilmSimulation::Monochrome,         // 6
            FilmSimulation::MonochromeR,        // 8
            FilmSimulation::AcrosG,             // 15
            FilmSimulation::ProNegHi,           // 4
            FilmSimulation::MonochromeG,        // 9
            FilmSimulation::ClassicChrome,      // 11
            FilmSimulation::MonochromeYe,       // 7
            FilmSimulation::ProNegStd,          // 5
            FilmSimulation::AcrosR,             // 14
            FilmSimulation::AcrosYe,            // 13
        ];
        let codes: Vec<i32> = films_offered(&shuffled, 16)
            .iter()
            .map(|v| v.wire())
            .collect();
        assert_eq!(codes.len(), 16);
        for code in 1..=16 {
            assert!(codes.contains(&code), "code {code} must be offered");
        }
        for code in 17..=20 {
            assert!(!codes.contains(&code), "code {code} must be filtered out");
        }
    }

    #[test]
    fn grain_cannot_reach_large_on_std1() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps()); // GrainEffect Std1: strengths only
        let grain_row = row(&ui, "Grain effect");
        let mut s = RawSettingsView::default();
        for _ in 0..8 {
            (grain_row.step)(&mut s, 1, &ui.caps);
            assert!(
                !matches!(s.grain, Grain::WeakLarge | Grain::StrongLarge),
                "Std1 grain has no Large sizes, reached {s:?}"
            );
        }
    }

    #[test]
    fn kelvin_variants_step_differently() {
        // Std2: any Kelvin in 10 K steps, snapping to the grid so an
        // off-grid as-shot value stays steppable in lockstep.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let kelvin_row = row(&ui, "Color temperature");
        let mut s = RawSettingsView {
            color_temperature: 5550,
            ..Default::default()
        };
        (kelvin_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.color_temperature, 5560);
        (kelvin_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.color_temperature, 5550);
        s.color_temperature = 5555; // an off-grid as-shot value
        (kelvin_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.color_temperature, 5560); // up: next grid point
        (kelvin_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.color_temperature, 5550); // on-grid stepping resumes
        s.color_temperature = 5555;
        (kelvin_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.color_temperature, 5550); // down: grid point below
        s.color_temperature = 9999;
        (kelvin_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.color_temperature, KELVIN_MAX);

        // Std1: the 31-preset ladder, landing only on presets.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps());
        let kelvin_row = row(&ui, "Color temperature");
        let mut s = RawSettingsView {
            color_temperature: 5555,
            ..Default::default()
        };
        for _ in 0..3 {
            (kelvin_row.step)(&mut s, 1, &ui.caps);
            assert!(WB_KELVIN_PRESETS.contains(&s.color_temperature));
        }
        assert_eq!(s.color_temperature, 6700); // 5600 -> 5900 -> 6300 -> 6700
        (kelvin_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.color_temperature, 6300);

        // No caps: unchanged 100 K steps.
        let ui = SettingsUi::new();
        let kelvin_row = row(&ui, "Color temperature");
        s.color_temperature = 5500;
        (kelvin_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.color_temperature, 5600);
    }

    #[test]
    fn render_halves_prints_half_steps() {
        assert_eq!(render_halves(0), "+0");
        assert_eq!(render_halves(10), "+1");
        assert_eq!(render_halves(15), "+1.5");
        assert_eq!(render_halves(-15), "-1.5");
        assert_eq!(render_halves(40), "+4");
        assert_eq!(render_halves(-20), "-2");
        // The whole -0.x band keeps its sign: the quotient truncates
        // to 0 there, so a naive format would print "+0.5".
        assert_eq!(render_halves(-5), "-0.5");
        assert_eq!(render_halves(-1), "-0.5");
        assert_eq!(render_halves(-9), "-0.5");
    }

    #[test]
    fn exposure_grid_follows_the_range_token() {
        use rawst_link::profile::EXPOSURE_BIAS_STEPS_MILLI_EV;
        // M2P3, the token every group in the table carries, builds the
        // same 16-value grid the library table holds.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        assert_eq!(
            exposure_grid(&ui.caps),
            EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec()
        );
        assert_eq!(range_stops("M5P5"), Some((5, 5)));
        assert_eq!(exposure_grid(&None), EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec());
        // Stepping the row with M2P3 caps stays on the grid.
        let ev_row = row(&ui, "Exposure bias");
        let mut s = RawSettingsView::default();
        (ev_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.exposure_bias_milli_ev, 333);
        (ev_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.exposure_bias_milli_ev, 667);
        (ev_row.step)(&mut s, -20, &ui.caps);
        assert_eq!(
            s.exposure_bias_milli_ev, -2000,
            "clamped at the range floor"
        );
    }

    #[test]
    fn typed_kelvin_clamps_and_snaps_per_variant() {
        // Std2: clamped to range and snapped to the 10 K grid.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let kelvin = row(&ui, "Color temperature");
        let typed = kelvin.typed.expect("kelvin row takes typed input");
        let s = RawSettingsView {
            color_temperature: 5500,
            ..Default::default()
        };
        assert_eq!((typed.current)(&s), "5500");
        let mut s = RawSettingsView::default();
        (typed.apply)(&mut s, 5555, &ui.caps);
        assert_eq!(s.color_temperature, 5560);
        (typed.apply)(&mut s, 20000, &ui.caps);
        assert_eq!(s.color_temperature, KELVIN_MAX);
        (typed.apply)(&mut s, 100, &ui.caps);
        assert_eq!(s.color_temperature, 2500);
        // Std1: snaps to the nearest preset.
        ui.set_caps(x_h1_caps());
        (typed.apply)(&mut s, 5555, &ui.caps);
        assert_eq!(s.color_temperature, 5600);
        // No caps: kept as typed, clamped only.
        let ui = SettingsUi::new();
        (typed.apply)(&mut s, 5555, &ui.caps);
        assert_eq!(s.color_temperature, 5555);
    }

    #[test]
    fn prompt_life_cycle() {
        // Open, type, apply; the prompt prefills with the current value.
        let (mut app, mut ui) = app_with_test_db("prompt-life-cycle");
        ui.set_caps(x_t5_caps());
        let kelvin = ui
            .rows
            .iter()
            .position(|r| r.label == "Color temperature")
            .unwrap();
        ui.selected = kelvin;
        let s = RawSettingsView {
            color_temperature: 5500,
            ..Default::default()
        };
        assert!(ui.open_prompt(&s, &RecipeMeta::default()));
        let prompt = ui.prompt.as_ref().unwrap();
        assert_eq!(prompt.row, kelvin);
        assert_eq!(prompt.text, "5500");
        let prompt = ui.prompt.as_mut().unwrap();
        prompt.push('0');
        prompt.backspace();
        prompt.backspace();
        prompt.push('3');
        app.base = s;
        app.apply_prompt(&mut ui).unwrap();
        // "5503" on a Std2 body snaps to the 10 K grid.
        assert_eq!(app.base.color_temperature, 5500);
        assert!(ui.prompt.is_none());
        // Apply with unparsable text reports the text and keeps the
        // value untouched.
        assert!(ui.open_prompt(&app.base, &app.meta()));
        let prompt = ui.prompt.as_mut().unwrap();
        for _ in 0..5 {
            prompt.backspace();
        }
        prompt.push('x');
        let before = app.base.color_temperature;
        let err = app.apply_prompt(&mut ui).unwrap_err();
        assert_eq!(err, "x");
        assert_eq!(app.base.color_temperature, before);
        assert!(
            ui.prompt.is_none(),
            "a failed apply still closes the prompt"
        );
        // Rows without a number form do not open a prompt.
        ui.selected = ui
            .rows
            .iter()
            .position(|r| r.label == "Film simulation")
            .unwrap();
        assert!(!ui.open_prompt(&app.base, &app.meta()));
        assert!(ui.prompt.is_none());
        // A caps change cancels an open prompt.
        ui.selected = kelvin;
        assert!(ui.open_prompt(&app.base, &app.meta()));
        assert!(ui.prompt.is_some());
        ui.set_caps(x_h1_caps());
        assert!(ui.prompt.is_none());
    }

    /// Every pane row in the plan's order, all 29, no row hidden by
    /// caps: X-H1 keeps Clarity and Smooth skin, dark instead.
    #[test]
    fn row_list_is_29_rows_in_plan_order_regardless_of_caps() {
        let expected = [
            "Title",
            "Sensor",
            "Camera",
            "Output format",
            "Film simulation",
            "White balance",
            "Color temperature",
            "WB shift R",
            "WB shift B",
            "Exposure bias",
            "Highlight tone",
            "Shadow tone",
            "Color",
            "Sharpness",
            "Noise reduction",
            "Grain effect",
            "Grain size",
            "Color chrome",
            "Color chrome blue",
            "Smooth skin",
            "Clarity",
            "Portrait enhancer",
            "Mono warm-cool",
            "Mono magenta-green",
            "Color space",
            "Dynamic range",
            "D-Range priority",
            "Lens modulation",
            "Teleconverter",
        ];
        for ui in [SettingsUi::new(), {
            let mut u = SettingsUi::new();
            u.set_caps(x_h1_caps());
            u
        }] {
            let labels: Vec<&str> = ui.rows.iter().map(|r| r.label).collect();
            assert_eq!(labels, expected, "same rows every mode, caps never hide");
        }
    }

    /// The per-mode editability table from the plan, with the camera
    /// dimension: Camera edits rows 4-25 with a camera attached (dark
    /// all while detached), Recipe edits nothing (the pane picks a
    /// recipe), Storage edits everything but Output format (the
    /// conversion knob is never part of a recipe, so it stays dark
    /// there). Rows 1-3 and 26-29 follow the plan's mode table. A
    /// caps-refused row is dark in every mode.
    #[test]
    fn edits_mode_row_table() {
        let ui = SettingsUi::new();
        let idx =
            |ui: &SettingsUi, label: &str| ui.rows.iter().position(|r| r.label == label).unwrap();
        // The plan's mode table: (row, bright in Camera when attached,
        // bright in Recipe, bright in Storage).
        for (label, in_free, in_recipe, in_edit) in [
            ("Title", false, false, true),
            ("Sensor", false, false, true),
            ("Camera", false, false, true),
            ("Output format", true, false, false),
            ("Film simulation", true, false, true),
            ("White balance", true, false, true),
            ("Color temperature", true, false, true),
            ("WB shift R", true, false, true),
            ("WB shift B", true, false, true),
            ("Exposure bias", true, false, true),
            ("Highlight tone", true, false, true),
            ("Shadow tone", true, false, true),
            ("Color", true, false, true),
            ("Sharpness", true, false, true),
            ("Noise reduction", true, false, true),
            ("Grain effect", true, false, true),
            ("Grain size", true, false, true),
            ("Color chrome", true, false, true),
            ("Color chrome blue", true, false, true),
            ("Smooth skin", true, false, true),
            ("Clarity", true, false, true),
            ("Portrait enhancer", true, false, true),
            ("Mono warm-cool", true, false, true),
            ("Mono magenta-green", true, false, true),
            ("Color space", true, false, true),
            ("Dynamic range", false, false, true),
            ("D-Range priority", false, false, true),
            ("Lens modulation", false, false, true),
            ("Teleconverter", false, false, true),
        ] {
            let r = &ui.rows[idx(&ui, label)];
            assert_eq!(
                editable(&camera_mode(), r, true, &ui.caps),
                in_free,
                "{label} in Camera, attached"
            );
            assert_eq!(
                editable(&recipe_mode(), r, true, &ui.caps),
                in_recipe,
                "{label} in Recipe"
            );
            assert_eq!(
                editable(&storage_mode(), r, true, &ui.caps),
                in_edit,
                "{label} in Storage"
            );
        }
        // Detached, every Camera-mode row refuses edits (the pane has
        // no attached body to edit against); Recipe and Edit are
        // camera-independent and keep their table. Dynamic range is
        // dark in Camera attached or not (its row edits only in Storage).
        for (label, detached_free) in [
            ("Highlight tone", false),
            ("Output format", false),
            ("Dynamic range", false),
        ] {
            let r = &ui.rows[idx(&ui, label)];
            assert_eq!(
                editable(&camera_mode(), r, false, &ui.caps),
                detached_free,
                "{label} detached in Camera"
            );
        }
        // Output format is dark in Storage attached or not.
        let of = &ui.rows[idx(&ui, "Output format")];
        for connected in [true, false] {
            assert!(
                !editable(&storage_mode(), of, connected, &ui.caps),
                "Output format is dark in Storage (connected={connected})"
            );
        }
        // A caps-refused row is dark in every mode: X-H1 has no
        // Clarity element.
        let mut h1 = SettingsUi::new();
        h1.set_caps(x_h1_caps());
        let clarity = &h1.rows[idx(&h1, "Clarity")];
        for mode in [camera_mode(), recipe_mode(), storage_mode()] {
            assert!(
                !editable(&mode, clarity, true, &h1.caps),
                "caps-refused row is dark in {mode:?}"
            );
        }
    }

    /// Grain is two rows that merge into the single wire cell: the
    /// strength row cycles Off/Weak/Strong, the size row Off/Small/
    /// Large, and strength Off wins over whatever the size says.
    #[test]
    fn grain_rows_split_and_merge() {
        let ui = SettingsUi::new();
        let strength_idx = ui
            .rows
            .iter()
            .position(|r| r.label == "Grain effect")
            .unwrap();
        let size_idx = ui
            .rows
            .iter()
            .position(|r| r.label == "Grain size")
            .unwrap();
        // Two distinct rows.
        assert_ne!(strength_idx, size_idx);
        // The strength row cycles only strengths.
        let strength_row = &ui.rows[strength_idx];
        let mut s = RawSettingsView::default();
        for expected in [Grain::WeakSmall, Grain::StrongSmall, Grain::Off] {
            (strength_row.step)(&mut s, 1, &ui.caps);
            assert!(
                matches!(s.grain, Grain::Off | Grain::WeakSmall | Grain::StrongSmall),
                "strength row must not set a size: {:?}",
                s.grain
            );
            if let Grain::Off = s.grain {
            } else {
                assert_eq!(s.grain, expected);
            }
        }
        // The size row cycles sizes, strength Off winning on output:
        // read All rows render through merge_grain.
        let size_row = &ui.rows[size_idx];
        (size_row.step)(&mut s, 1, &ui.caps);
        assert!(
            matches!(s.grain, Grain::WeakLarge | Grain::StrongLarge | Grain::Off),
            "size row must only change the size: {:?}",
            s.grain
        );
    }

    /// A test app with an isolated settings DB, so the mode
    /// lifecycle tests never touch the repo's own settings.db.
    /// Returns the app, the settings UI, and a seed helper.
    fn app_with_test_db(tag: &str) -> (App, SettingsUi) {
        std::env::set_var("RAWST_SETTINGS_DB", "no-such-db");
        let dir = std::env::temp_dir().join("rawst-mode-test");
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::new(dir, crate::preview::PreviewPane::default());
        app.db = Some(crate::db::test_support::test_db(tag));
        (app, SettingsUi::new())
    }

    /// Insert one seed row through the test DB; the mode tests use
    /// it instead of poking the private connection.
    fn seed_recipe(app: &App, url: &str, title: &str, film: &str, cols: &[(&str, &str)]) {
        let db = app.db.as_ref().unwrap();
        crate::db::test_support::seed(db, url, title, film, cols);
    }

    #[test]
    fn mode_cycle_snapshots_on_edit_entry() {
        let (mut app, _settings_ui) = app_with_test_db("cycle");
        // Editing before the cycle: the store carries the edit.
        app.base.highlight_tone = 20;
        app.cycle_mode();
        assert!(matches!(app.mode, Mode::Recipe(_)));
        app.cycle_mode();
        let Mode::Storage(pane) = &app.mode else {
            panic!("must be Storage");
        };
        // The snapshot holds both stores at entry, including the
        // earlier edits.
        assert_eq!(pane.snapshot.values, app.base);
        assert_eq!(pane.snapshot.values.highlight_tone, 20);
        assert_eq!(pane.snapshot.meta, app.meta);
        // An edit after entry: `R` resets both stores to the
        // snapshot, not as-shot.
        app.base.highlight_tone = 40;
        app.meta.title = "tmp".into();
        app.reset_all();
        assert!(matches!(app.mode, Mode::Storage(_)), "stays in Storage");
        assert_eq!(app.base.highlight_tone, 20);
        assert_eq!(app.meta().title, "", "R restores the metadata too");
        // Cycling back to Camera keeps the store untouched.
        app.cycle_mode();
        assert!(matches!(app.mode, Mode::Camera));
        assert_eq!(app.base.highlight_tone, 20);
    }

    #[test]
    fn recipe_load_and_search_lifecycle() {
        let (mut app, _settings_ui) = app_with_test_db("recipe-search-lifecycle");
        seed_recipe(
            &app,
            "t:1",
            "HP4 Monochrome",
            "ACROS +R",
            &[("highlight_tone", "-10")],
        );
        app.cycle_mode(); // Camera -> Recipe
        assert!(app.open_recipe_search());
        {
            let search = app.recipe_search_mut().unwrap();
            search.text.push_str("hp4");
        }
        let hits = app.db.as_ref().map(|d| d.search("hp4")).unwrap_or_default();
        if let Some(search) = app.recipe_search_mut() {
            search.apply_hits(hits);
        }
        let hits = app.recipe_search().map(|s| s.hits.clone()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "HP4 Monochrome");
        app.load_highlighted_recipe();
        // Loading is a plain edit of the one store: the recipe's
        // columns land in it, sparse columns keep the prior value.
        assert_eq!(app.displayed().highlight_tone, -10);
        assert_eq!(app.meta().title, "HP4 Monochrome");
        assert_eq!(
            app.displayed().film_simulation,
            FilmSimulation::AcrosR,
            "the recipe's film sim column wins"
        );
        assert!(app.recipe_search().is_none(), "a load closes the search");
        // The loaded values stay in the store for the other panes;
        // Storage's snapshot sees them as ordinary entry values.
        app.cycle_mode(); // Recipe -> Storage
        assert!(matches!(app.mode, Mode::Storage(_)));
        assert_eq!(app.base.highlight_tone, -10, "the load reached the store");
        assert_eq!(app.meta().title, "HP4 Monochrome");
        app.cycle_mode(); // Storage -> Camera
        assert_eq!(app.base.highlight_tone, -10, "the store keeps the load");
        assert_eq!(
            app.meta().title,
            "HP4 Monochrome",
            "metadata keeps the load in Camera too"
        );
        // `/` outside Recipe mode does not open the recipe search.
        assert!(!app.open_recipe_search());
    }

    /// The metadata rows edit in Storage: the Title types free text
    /// via `/`; Sensor and Camera step through the DB's choice
    /// lists and take no free text.
    #[test]
    fn metadata_rows_type_in_storage() {
        // The Title row types in Storage mode; the prompt prefills
        // empty.
        let (mut app, mut ui) = app_with_test_db("meta-typing");
        // Two recipes state the sensors the Sensor row steps
        // through.
        seed_recipe(&app, "t:a", "Alpha", "ACROS", &[("sensor", "'X-TRANS V'")]);
        seed_recipe(&app, "t:b", "Beta", "CC", &[("sensor", "'X-TRANS VI'")]);
        ui.set_choice_lists(app.db.as_ref());
        assert_eq!(ui.sensors, vec!["X-TRANS V", "X-TRANS VI"]);
        app.cycle_mode(); // Camera -> Recipe
        app.cycle_mode(); // Recipe -> Storage
        ui.selected = 0;
        assert!(ui.open_prompt(&app.displayed(), &app.meta()));
        let prompt = ui.prompt.as_mut().unwrap();
        for c in "Sea Caves".chars() {
            prompt.push(c);
        }
        app.apply_prompt(&mut ui).unwrap();
        assert_eq!(app.meta().title, "Sea Caves");
        assert!(ui.prompt.is_none());
        // The Sensor row steps through the DB's sensor tokens; free
        // text on it is refused (a choice list is not typed).
        ui.selected = 1;
        assert!(!ui.open_prompt(&app.displayed(), &app.meta()));
        assert!(ui.prompt.is_none());
        let first = ui.sensors[0].clone();
        let second = ui.sensors[1].clone();
        app.step_row(&ui, 1);
        assert_eq!(app.meta().sensor, second, "empty steps to the next entry");
        app.step_row(&ui, -1);
        assert_eq!(app.meta().sensor, first, "a step back returns");
        // The typed title is what Ctrl+S now offers to save: no
        // title prompt, straight toward the insert.
        app.start_save();
        assert!(
            matches!(app.save_flow(), Some(SaveFlow::Title(t)) if t.is_empty())
                || app.save_flow().is_none()
        );
        // A dark metadata row in Camera mode: the prompt opens but
        // the typed text never lands.
        app.cancel_save();
        app.cycle_mode(); // Storage -> Camera
        ui.selected = 0;
        assert!(
            ui.open_prompt(&app.displayed(), &app.meta()),
            "the prompt opens"
        );
        for c in "Nope".chars() {
            ui.prompt.as_mut().unwrap().push(c);
        }
        app.apply_prompt(&mut ui).unwrap();
        assert_eq!(
            app.meta().title,
            "Sea Caves",
            "a dark row's typed text never lands"
        );
    }

    /// The Sensor/Camera rows filter in Storage: `/` opens the list
    /// overlay with every entry matching the empty query and the
    /// highlight on the current value, typing narrows it, Enter
    /// applies the highlight, Esc leaves the value untouched.
    #[test]
    fn row_filter_edits_sensor_and_camera() {
        let (mut app, mut ui) = app_with_test_db("choice-filter");
        seed_recipe(&app, "t:a", "Alpha", "ACROS", &[("sensor", "'X-TRANS V'")]);
        seed_recipe(&app, "t:b", "Beta", "CC", &[("sensor", "'X-TRANS VI'")]);
        ui.set_choice_lists(app.db.as_ref());
        app.cycle_mode(); // Camera -> Recipe
        app.cycle_mode(); // Recipe -> Storage
                          // The empty sensor takes the first entry at open (not-on-list
                          // starts at index 0, the same rule as stepping).
        ui.selected = ui.rows.iter().position(|r| r.label == "Sensor").unwrap();
        assert!(ui.open_row_filter(&app.meta()));
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.matches.len(), ui.sensors.len());
            assert_eq!(filter.highlighted(), Some("X-TRANS V"));
        }
        // Narrowing to a query only one entry matches; the cursor
        // restarts at the best match.
        for c in "vi".chars() {
            ui.row_filter.as_mut().unwrap().push(c);
        }
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.matches.len(), 1);
            assert_eq!(filter.highlighted(), Some("X-TRANS VI"));
        }
        assert!(ui.apply_row_filter(&mut app.meta));
        assert_eq!(app.meta().sensor, "X-TRANS VI");
        assert!(ui.row_filter.is_none());
        // Esc keeps the current value: open, close, nothing changed.
        ui.selected = ui.rows.iter().position(|r| r.label == "Sensor").unwrap();
        assert!(ui.open_row_filter(&app.meta()));
        ui.row_filter = None;
        assert_eq!(app.meta().sensor, "X-TRANS VI");
        // A non-choice row (Title) opens no filter.
        ui.selected = ui.rows.iter().position(|r| r.label == "Title").unwrap();
        assert!(!ui.open_row_filter(&app.meta()));
        // With no DB lists the filter refuses to open: a row with no
        // list takes no filter, like a number row takes no stepping.
        let mut dead_ui = SettingsUi::new();
        dead_ui.selected = 1;
        assert!(!dead_ui.open_row_filter(&app.meta()));
    }

    #[test]
    fn save_flow_titles_confirms_and_overwrites() {
        let (mut app, _settings_ui) = app_with_test_db("save");
        app.cycle_mode(); // Camera -> Recipe
        app.cycle_mode(); // Recipe -> Storage
                          // An edit after entry: the store moves off the snapshot, so
                          // the save states the diff.
        app.base.highlight_tone = 25;
        assert_eq!(app.displayed().highlight_tone, 25);
        // Ctrl+S with empty metadata opens the title prompt.
        assert!(app.start_save());
        assert!(matches!(app.save_flow(), Some(SaveFlow::Title(_))));
        for c in "My Edit".chars() {
            app.save_title_push(c);
        }
        // No same-url recipe: submit lands the insert directly.
        let saved = app.save_title_submit().unwrap();
        assert_eq!(saved, Some("My Edit".to_string()));
        assert!(app.save_flow().is_none());
        // The row saved the store's values against the Storage entry
        // snapshot.
        let db = app.db.as_ref().unwrap();
        let id = db.existing_for_url(&url_for_title("My Edit")).unwrap();
        let loaded = db.load(id).unwrap();
        assert_eq!(loaded.meta.title, "My Edit");
        assert_eq!(
            loaded
                .values_over(&RawSettingsView::default())
                .highlight_tone,
            25
        );
        // Saving the same title again runs into the confirmation.
        app.meta.title = "My Edit".into();
        assert!(app.start_save());
        assert!(matches!(app.save_flow(), Some(SaveFlow::Confirm { .. })));
        // `n` cancels; `e` reopens the title prompt.
        let _ = app.save_confirm(SaveAnswer::No);
        assert!(app.save_flow().is_none());
        assert!(app.start_save());
        let _ = app.save_confirm(SaveAnswer::EditTitle);
        assert!(matches!(app.save_flow(), Some(SaveFlow::Title(t)) if t == "My Edit"));
        // Ctrl+S outside Storage mode is refused.
        app.cancel_save();
        app.cycle_mode(); // Storage -> Camera
        assert!(!app.start_save());
    }

    #[test]
    fn send_values_skips_caps_refused_rows() {
        // A caps-off row is never sent. A recipe states Clarity but
        // the X-H1 refuses the cell: the pane keeps the value, the
        // send restores the as-shot one so the worker's diff skips
        // it.
        let (mut app, mut settings_ui) = app_with_test_db("send");
        settings_ui.set_caps(x_h1_caps());
        // X-H1 also refuses FileType, GrainEffect's Large sizes ride
        // Std1, and PortraitEnhancer/mono axes are absent: set a
        // value the pane holds but the body refuses.
        app.as_shot = RawSettingsView {
            clarity: 0,
            ..Default::default()
        };
        app.base = RawSettingsView {
            clarity: 5,
            ..Default::default()
        };
        let sent = app.send_values(&settings_ui);
        assert_eq!(sent.clarity, 0, "caps-refused row is not sent");
        assert_eq!(app.displayed().clarity, 5, "the pane keeps its value");
        // A row the caps accept passes through untouched.
        app.base.highlight_tone = 25;
        let sent = app.send_values(&settings_ui);
        assert_eq!(sent.highlight_tone, 25);
        // Without caps nothing is refused.
        settings_ui.set_caps(None);
        let sent = app.send_values(&settings_ui);
        assert_eq!(sent.clarity, 5);
    }

    #[test]
    fn edit_and_recipe_step_detached() {
        // Storage mode edits every row's class and recipe search is
        // a DB read; neither needs a camera. With no camera attached
        // (caps None, camera Disconnected) the rows still accept step
        // and Enter in those modes, and `r`/`R` reset against the
        // entry snapshot.
        let (mut app, mut settings_ui) = app_with_test_db("detached");
        assert!(!app.camera.is_connected());

        // Recipe mode: nothing steps there — the pane picks a
        // recipe, it does not edit.
        app.cycle_mode(); // Camera -> Recipe
        let fmt_idx = settings_ui
            .rows
            .iter()
            .position(|r| r.label == "Output format")
            .unwrap();
        settings_ui.selected = fmt_idx;
        let before = app.displayed().file_type;
        app.step_row(&settings_ui, 1);
        assert_eq!(
            app.displayed().file_type,
            before,
            "Recipe mode steps nothing, Output format included"
        );

        // Storage mode: every settings row steps detached.
        app.cycle_mode(); // Recipe -> Storage
        let hl_idx = settings_ui
            .rows
            .iter()
            .position(|r| r.label == "Highlight tone")
            .unwrap();
        settings_ui.selected = hl_idx;
        app.step_row(&settings_ui, 1);
        assert_ne!(
            app.displayed().highlight_tone,
            0,
            "tone rows step detached in Storage"
        );

        // The snapshot was taken at entry; R restores it.
        app.reset_all();
        assert_eq!(
            app.displayed().highlight_tone,
            0,
            "R resets to the entry snapshot"
        );

        // Search opens and runs detached, a pure DB read.
        app.cycle_mode(); // Storage -> Camera
        app.cycle_mode(); // Camera -> Recipe
        assert!(app.open_recipe_search(), "search needs no camera");
    }
}
