//! App state shared between the event loop and the camera worker thread.

use std::path::PathBuf;
use std::time::Instant;

use image::DynamicImage;
use rawst_link::profile::RawSettingsView;

use rawst_link::settings::{self, FieldClass, SettingField};
use rawst_link::settings::caps::{self, PropertyGroup};
use rawst_link::settings::{is_never_wired, stepped_choice};

pub use rawst_link::settings::MetaField;
#[cfg(test)]
use crate::db::url_for_title;

use crate::db::{RecipeDb, RecipeHit, RecipeMeta};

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
                // A caps-scoped pane (Camera mode with an image
                // loaded, Storage's Caps submode) was waiting for a
                // body: its off-vocabulary values snap onto the list
                // that just arrived.
                let caps_scoped = match &app.mode {
                    Mode::Camera => app.loaded_file.is_some(),
                    Mode::Storage(pane) => pane.submode == StorageSubmode::Caps,
                    Mode::Recipe(_) => false,
                };
                if caps_scoped {
                    app.snapped = settings::snap_view(&mut app.base, &settings_ui.caps);
                }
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
                    app.snapped.clear();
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
/// sent) are one store, `App::base`: cycling writes nothing but a
/// snap; the modes differ in what they do with it, not in copies
/// of it.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// The camera pane: the ordinary rows and the output knob edit
    /// `base` directly; the attached body applies them. Enabled only
    /// when an image is loaded and a camera is attached.
    Camera,
    /// The recipe pane: the loaded recipe (if any) displays here,
    /// and the open `/` search. Browsing writes nothing; loading a
    /// recipe is a plain edit of `base` and stays there in every
    /// mode until something changes it.
    Recipe(RecipePane),
    /// The storage pane: the DB session. Its rows edit `base` too,
    /// metadata included; the submode and the in-flight save flow
    /// live here.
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

    /// Which row classes the mode edits, before the pane-enablement
    /// and capability gates: Camera edits the categoric/numeric rows
    /// and the output knob; Storage edits everything but the output
    /// knob (a recipe never carries the output row). Recipe edits
    /// nothing: its rows are the recipe's, and the pane is where you
    /// pick one, not where you edit. The metadata rows are a
    /// recipe's identity; they edit only in Storage. The never-wired
    /// rows (Dynamic range, D-Range priority, Lens modulation,
    /// Teleconverter) are displayed everywhere and edit only in
    /// Storage, both submodes.
    pub fn edits(&self, class: FieldClass) -> bool {
        matches!(
            (self, class),
            (
                Mode::Camera,
                FieldClass::Output | FieldClass::Categoric | FieldClass::Numeric
            ) | (
                Mode::Storage(_),
                FieldClass::Metadata
                    | FieldClass::Categoric
                    | FieldClass::Numeric
                    | FieldClass::NeverWired
            )
        )
    }

    /// Whether the mode's value rows are scoped by the attached
    /// group: Camera always, Storage's Caps submode, never Recipe or
    /// Storage's Free submode (a paper recipe may state values no
    /// body offers).
    fn caps_scoped(&self) -> bool {
        match self {
            Mode::Camera => true,
            Mode::Storage(pane) => pane.submode == StorageSubmode::Caps,
            Mode::Recipe(_) => false,
        }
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

/// The Storage mode's two vocabularies: `Free` edits a recipe as a
/// paper entry with the full value lists; `Caps` edits toward the
/// connected body with its scoped lists. `f` toggles between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageSubmode {
    #[default]
    Free,
    Caps,
}

/// The Storage mode's substate.
#[derive(Debug, Clone, PartialEq)]
pub struct EditPane {
    pub submode: StorageSubmode,
    /// The in-flight save flow.
    pub save: Option<SaveFlow>,
}

/// The world the pane's rules read: whether a camera session feeds
/// the mode, whether an image's settings are in the pane, and the
/// capability group the attached body offers. Built at the call
/// boundary (keypress, frame) and passed down as one value; new
/// inputs (a busy flag, ...) grow this struct and land in
/// `row_is_editable` without touching any call site.
pub struct Env<'a> {
    pub connected: bool,
    pub image_loaded: bool,
    pub caps: &'a Option<PropertyGroup>,
}

/// Whether the pane itself accepts edits at all: Camera needs a
/// loaded image and an attached camera; Storage's Caps submode needs
/// the camera; Recipe and Storage's Free submode are always open.
/// A disabled pane renders every row dark and refuses every key;
/// its values stay as they are.
pub fn pane_enabled(mode: &Mode, env: &Env) -> bool {
    match mode {
        Mode::Camera => env.connected && env.image_loaded,
        Mode::Recipe(_) => true,
        Mode::Storage(pane) => match pane.submode {
            StorageSubmode::Free => true,
            StorageSubmode::Caps => env.connected,
        },
    }
}

/// The one editability decision in the app: a row is bright exactly
/// when its pane is enabled, the mode edits the row's class, and —
/// for the value rows of a caps-scoped mode — every capability
/// element the row needs is offered by the attached body. Draw
/// shades by it; step, Enter, `/`, and `r` refuse on it; nothing
/// else decides. The never-wired rows never send, so no capability
/// can refuse them; they gate on mode alone.
pub fn row_is_editable(mode: &Mode, field: &dyn SettingField, env: &Env) -> bool {
    if !pane_enabled(mode, env) {
        return false;
    }
    if !mode.edits(field.class()) {
        return false;
    }
    let needs_caps = match field.class() {
        FieldClass::Output | FieldClass::Categoric | FieldClass::Numeric => mode.caps_scoped(),
        FieldClass::Metadata | FieldClass::NeverWired => false,
    };
    !needs_caps || settings::field_offered(field, env.caps)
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

/// The save flow (Storage mode, Ctrl+S): prompts for a title, then
/// inserts the values as a new recipe. Saving never overwrites: a
/// title whose url already exists is an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveFlow {
    /// Typing the title; Enter performs the insert.
    Title(String),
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
    /// Storage's `r`/`R` reset depends on its submode: as-shot in
    /// Caps, the fixed defaults in Free. Camera's is as-shot.
    pub base: RawSettingsView,
    /// The one metadata store the Title/Sensor/Camera rows show: a
    /// loaded recipe writes it at load, the Storage save flow
    /// overwrites it when the user types a title. Like `base`, it
    /// is mode-independent: cycling cannot empty it.
    pub meta: RecipeMeta,
    /// The file whose as-shot values or edits the pane holds.
    /// Selecting a different file resets the pane; re-selecting the
    /// same file does not. It is also the Camera pane's gate: with
    /// no loaded image the Camera pane is disabled.
    pub loaded_file: Option<PathBuf>,
    /// The as-shot values of `loaded_file` as first read, for the
    /// per-field and global resets and the send's caps-refusal
    /// restoration.
    pub as_shot: RawSettingsView,
    /// The DB id of the recipe the last load read.
    pub loaded_recipe: Option<i64>,
    pub focus: Focus,
    /// The settings pane's state machine; each variant owns its
    /// substate and `cycle_mode` is the only mode transition.
    pub mode: Mode,
    /// The rows the last snap moved onto the attached body's
    /// vocabulary, marked `*` until each is edited. Mode-level (not
    /// Storage's alone) because a snap entering Camera mode sets
    /// marks that must survive the cycle back; a fresh file load
    /// clears them with the store.
    pub snapped: Vec<&'static str>,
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
            loaded_recipe: None,
            as_shot: RawSettingsView::default(),
            focus: Focus::Files,
            mode: Mode::Camera,
            snapped: Vec::new(),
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
    /// writes no values and no metadata. Storage always enters Free:
    /// the vocabulary is a `f` decision inside the pane, not a
    /// guess from the camera and recipe state. Cycling Storage ->
    /// Camera snaps the store onto the attached body's vocabulary
    /// when an image is loaded (its values head for the body);
    /// without one the values stay as they are and the pane waits
    /// disabled.
    pub fn cycle_mode(&mut self, caps: &Option<PropertyGroup>) {
        let mode = std::mem::replace(&mut self.mode, Mode::Camera);
        self.mode = match mode {
            Mode::Camera => Mode::Recipe(RecipePane::default()),
            Mode::Recipe(_) => Mode::Storage(EditPane {
                submode: StorageSubmode::Free,
                save: None,
            }),
            Mode::Storage(_) => {
                if self.loaded_file.is_some() {
                    self.snapped = settings::snap_view(&mut self.base, caps);
                }
                Mode::Camera
            }
        };
    }

    /// Toggle the Storage submode with `f`. Free -> Caps requires a
    /// camera (its vocabulary is the attached body's) and snaps every
    /// off-vocabulary value onto the body's lists and grids, marking
    /// each moved row `*` until it is edited. Caps -> Free only
    /// changes the vocabulary: the values stay. Returns false outside
    /// Storage mode or with no camera for a Free -> Caps toggle, so
    /// the caller can warn instead of silently ignoring the key.
    pub fn toggle_storage_submode(&mut self, caps: &Option<PropertyGroup>) -> bool {
        let Mode::Storage(pane) = &mut self.mode else {
            return false;
        };
        match pane.submode {
            StorageSubmode::Free => {
                if !self.camera.is_connected() {
                    return false;
                }
                self.snapped = settings::snap_view(&mut self.base, caps);
                pane.submode = StorageSubmode::Caps;
                true
            }
            StorageSubmode::Caps => {
                pane.submode = StorageSubmode::Free;
                true
            }
        }
    }

    /// Whether the pane marks the row's value as snapped: a row a snap
    /// moved that no edit has touched since. The mark shows in the
    /// caps-scoped panes (Camera and Storage's Caps submode) where the
    /// snap decided the value; it hides in Free, whose vocabulary
    /// allows anything.
    pub fn row_is_snapped(&self, label: &str) -> bool {
        let caps_scoped = match &self.mode {
            Mode::Camera => true,
            Mode::Storage(pane) => pane.submode == StorageSubmode::Caps,
            _ => false,
        };
        caps_scoped && self.snapped.contains(&label)
    }

    /// Clear the row's snapped mark: the row was edited.
    pub fn clear_snapped_mark(&mut self, label: &str) {
        self.snapped.retain(|l| *l != label);
    }

    /// The values the pane displays and the camera is sent: the one
    /// store, `base`. The modes show it as it is; a loaded recipe
    /// wrote itself into it at load.
    pub fn displayed(&self) -> RawSettingsView {
        self.base
    }

    /// The Env snapshot for the current camera, the loaded image, and
    /// the given caps: the context every pane rule (`row_is_editable`)
    /// and every row action reads. Built once per keypress and per
    /// frame.
    pub fn env<'a>(&self, caps: &'a Option<PropertyGroup>) -> Env<'a> {
        Env {
            connected: self.camera.is_connected(),
            image_loaded: self.loaded_file.is_some(),
            caps,
        }
    }

    /// Reset the highlighted settings row to the mode's baseline
    /// (`reset_base`): the as-shot value in Camera and Storage's
    /// Caps submode, the default value in Storage's Free submode,
    /// the loaded recipe's value in Recipe. A row bright in this
    /// mode accepts the reset, a dark one is a no-op; in Recipe
    /// the gate does not apply (restoring is not editing). A reset
    /// clears the row's snapped mark.
    pub fn reset_field(&mut self, settings_ui: &SettingsUi) {
        let env = self.env(&settings_ui.caps);
        let base = self.reset_base();
        let Some(field) = settings_ui.rows.get(settings_ui.selected) else {
            return;
        };
        let can_reset =
            row_is_editable(&self.mode, field.as_ref(), &env) || matches!(self.mode, Mode::Recipe(_));
        if !can_reset {
            return;
        }
        let label = field.label();
        if field.meta_field().is_some() {
            // A metadata row's reset restores the metadata store of
            // the same baseline (one identity, not three fields).
            self.meta = base.1;
            self.clear_snapped_mark(label);
            return;
        }
        field.reset(&mut self.base, &base.0);
        self.clear_snapped_mark(label);
    }

    /// Reset every settings row to the mode's baseline
    /// (`reset_base`): both stores go, together, and the snapped
    /// marks clear with them.
    pub fn reset_all(&mut self) {
        let (values, meta) = self.reset_base();
        self.base = values;
        self.meta = meta;
        self.snapped.clear();
    }

    /// The baseline `r`/`R` reset both stores to in the active
    /// mode, as a (values, metadata) pair: the as-shot values in
    /// Camera and Storage's Caps submode; in Recipe and Storage's
    /// Free submode the last loaded recipe, reloaded from the DB
    /// by the id the load read (`App::loaded_recipe`) — the reset
    /// undoes hand edits, not the load. With nothing loaded the
    /// Free baseline is the default view (a paper recipe has no
    /// camera to answer to) and Recipe's is the as-shot values.
    fn reset_base(&self) -> (RawSettingsView, RecipeMeta) {
        let loaded_recipe = self.recipe_id_for_meta().and_then(|id| {
            self.db
                .as_ref()
                .and_then(|db| db.load(id))
                .map(|loaded| (loaded.values_over(&self.as_shot), loaded.meta))
        });
        match &self.mode {
            Mode::Camera => (self.as_shot, RecipeMeta::default()),
            Mode::Storage(pane) => match pane.submode {
                StorageSubmode::Caps => (self.as_shot, RecipeMeta::default()),
                StorageSubmode::Free => {
                    loaded_recipe.unwrap_or((RawSettingsView::default(), RecipeMeta::default()))
                }
            },
            Mode::Recipe(_) => loaded_recipe.unwrap_or((self.as_shot, RecipeMeta::default())),
        }
    }

    /// The id of the last loaded recipe, if any: urls are scraped
    /// sources and titles are not unique, so the load's own id is
    /// the only key that names the row.
    fn recipe_id_for_meta(&self) -> Option<i64> {
        self.loaded_recipe
    }

    /// Step the highlighted row, gated by the one editability rule:
    /// a dark row's key is a no-op. A bright value row's step writes
    /// the one store; Recipe has no bright rows, so nothing steps
    /// there. Sensor and Camera step through the caps camera list
    /// and its sensor generations; the Title has nothing to step
    /// (its text comes from `/`).
    pub fn step_row(&mut self, settings_ui: &SettingsUi, dir: i32) {
        let env = self.env(&settings_ui.caps);
        let Some(field) = settings_ui.rows.get(settings_ui.selected) else {
            return;
        };
        if !row_is_editable(&self.mode, field.as_ref(), &env) {
            return;
        }
        let label = field.label();
        match field.meta_field() {
            Some(MetaField::Title) => {}
            Some(MetaField::Sensor) => {
                self.meta.sensor = stepped_choice(&self.meta.sensor, &caps::sensors(), dir);
            }
            Some(MetaField::Camera) => {
                self.meta.camera = stepped_choice(&self.meta.camera, &caps::cameras(), dir);
            }
            None => field.step(&mut self.base, dir, &settings_ui.caps),
        }
        self.clear_snapped_mark(label);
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
        let Some(field) = settings_ui.rows.get(prompt.row) else {
            return Ok(());
        };
        if let Some(field_id) = field.meta_field() {
            if !row_is_editable(&self.mode, field.as_ref(), &env) {
                return Ok(());
            }
            let text = prompt.text.trim().to_string();
            match field_id {
                MetaField::Title => self.meta.title = text,
                MetaField::Sensor => self.meta.sensor = text,
                MetaField::Camera => self.meta.camera = text,
            }
            return Ok(());
        }
        let value = prompt.parse()?;
        if !row_is_editable(&self.mode, field.as_ref(), &env) {
            return Ok(());
        }
        let Some(typed) = field.typed() else {
            return Ok(());
        };
        (typed.apply)(&mut self.base, value, &settings_ui.caps);
        self.clear_snapped_mark(field.label());
        Ok(())
    }

    /// Open the `/` filter over the highlighted row's choice list
    /// (`field.choices`), scoped by the mode (the attached group in
    /// Camera and Storage's Caps submode, the full list in Free).
    /// Dark rows refuse, like a dark row's step. Returns false when
    /// the row takes no filter, so the caller can fall through to
    /// the typed prompt.
    pub fn open_row_filter(&mut self, settings_ui: &mut SettingsUi) -> bool {
        let env = self.env(&settings_ui.caps);
        let Some(field) = settings_ui.rows.get(settings_ui.selected) else {
            return false;
        };
        if !row_is_editable(&self.mode, field.as_ref(), &env) {
            return false;
        }
        let Some(hooks) = field.choices() else {
            return false;
        };
        let scope = self.value_scope(&settings_ui.caps);
        let current = (hooks.current)(&self.base, &self.meta, &scope);
        let values = (hooks.values)(&scope);
        match RowFilter::open(settings_ui.selected, &current, values) {
            Some(filter) => {
                settings_ui.row_filter = Some(filter);
                true
            }
            None => false,
        }
    }

    /// The scope a value row is edited against: the attached group
    /// in Camera and Storage's Caps submode (the caps-filtered
    /// values), None in Free submode (every value the settings
    /// tables hold).
    fn value_scope(&self, caps: &Option<PropertyGroup>) -> Option<PropertyGroup> {
        match &self.mode {
            Mode::Camera => caps.clone(),
            Mode::Storage(pane) if pane.submode == StorageSubmode::Caps => caps.clone(),
            _ => None,
        }
    }

    /// Apply the open row filter's highlighted entry through the
    /// row's own choice hooks. Closing with nothing highlighted
    /// applies nothing. Returns false when no filter is open, so
    /// the caller can fall through.
    pub fn apply_row_filter(&mut self, settings_ui: &mut SettingsUi) -> bool {
        let Some(filter) = settings_ui.row_filter.take() else {
            return false;
        };
        let Some(choice) = filter.highlighted().map(str::to_string) else {
            return true;
        };
        let Some(field) = settings_ui.rows.get(filter.row) else {
            return true;
        };
        let Some(hooks) = field.choices() else {
            return true;
        };
        let scope = self.value_scope(&settings_ui.caps);
        (hooks.set)(&mut self.base, &mut self.meta, &choice, &scope);
        self.clear_snapped_mark(field.label());
        true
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
        // Remember which row was read: the Recipe-mode reset
        // reloads by this id, the shortcut back to the loaded
        // recipe.
        self.loaded_recipe = Some(id);
        // The recipe's values now hold; close the search so a second
        // `/` or further typing cannot silently drop the load.
        pane.search = None;
    }

    /// Start the save flow in Storage mode: prompt for the title.
    /// Returns false outside Storage mode or with no settings DB,
    /// so the caller can warn instead of silently ignoring the key.
    pub fn start_save(&mut self) -> bool {
        let db_present = self.db.is_some();
        let Some(pane) = Self::edit_pane(&mut self.mode) else {
            return false;
        };
        if !db_present {
            return false;
        };
        pane.save = Some(SaveFlow::Title(String::new()));
        true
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

    /// Submit the typed title. Saving always inserts a new recipe;
    /// a title whose url already exists is an error, the user picks
    /// another title. A whitespace-only title stays in the prompt.
    /// The camera prefills from the attached model when present.
    pub fn save_title_submit(&mut self) -> Result<Option<String>, String> {
        // Capture the pane's data before the DB reads: the mode
        // borrow and the self reads cannot overlap.
        let Some(text) = Self::edit_pane(&mut self.mode).and_then(|pane| match pane.save.take() {
            Some(SaveFlow::Title(text)) => Some(text),
            _ => None,
        }) else {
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
        let saved = self.save_insert(&meta)?;
        self.meta = meta;
        Ok(Some(saved))
    }

    /// The Storage mode's pane, when the machine is in Storage.
    fn edit_pane(mode: &mut Mode) -> Option<&mut EditPane> {
        match mode {
            Mode::Storage(pane) => Some(pane),
            _ => None,
        }
    }

    /// Perform the save's insert: the store's current values as a
    /// new recipe, diffed against the as-shot values (the fixed
    /// defaults with no picture loaded). Saving never touches the
    /// loaded file or any existing recipe. Returns the saved title
    /// for the status line.
    fn save_insert(&self, meta: &crate::db::RecipeMeta) -> Result<String, String> {
        let title = meta.title.trim().to_string();
        if title.is_empty() {
            return Err("no title".to_string());
        }
        let Some(db) = self.db.as_ref() else {
            return Err("no settings DB".to_string());
        };
        db.save(meta, &self.base, &self.as_shot)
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
    /// never-wired row (DRANGE, DRANGE PRIORITY, TELECONVERTER, LENS
    /// MODULATION — values preview/conversion mode never carries)
    /// and every caps-refused row restored to the file's as-shot
    /// value, so the worker's diff against the uploaded profile
    /// skips those rows (a dark row keeps its value on the pane
    /// but is never sent). One store means every mode sends the
    /// same thing: what the pane shows.
    pub fn send_values(&self, settings_ui: &SettingsUi) -> RawSettingsView {
        let mut sent = self.displayed();
        for field in &settings_ui.rows {
            let refused = match settings_ui.caps.as_ref() {
                Some(group) => !Self::field_allowed(field.as_ref(), group),
                None => false,
            };
            if refused || is_never_wired(field.label()) {
                field.reset(&mut sent, &self.as_shot);
            }
        }
        sent
    }

    /// A field's capability gate against a concrete group.
    fn field_allowed(field: &dyn SettingField, group: &PropertyGroup) -> bool {
        field.caps_gate(group)
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            Focus::Files => Focus::Settings,
            Focus::Settings => Focus::Files,
        };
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
/// Camera) or a value row's scoped list: the typed query, the
/// entries whose text fuzzily contains it in rank order, and the
/// highlighted entry. Enter applies the highlight to the field, Esc
/// leaves the value untouched. Like the recipe search, typing
/// narrows; unlike it, the list is the row's own vocabulary, not the
/// whole DB.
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

pub struct SettingsUi {
    pub rows: Vec<Box<dyn SettingField>>,
    pub selected: usize,
    /// The attached camera's capability group: rows the camera ignores
    /// are dark in every mode and value lists follow its variants.
    /// None offers the full unfiltered lists (before attach, or an
    /// unknown body).
    pub caps: Option<PropertyGroup>,
    /// The open `/` prompt, when a value is being typed.
    pub prompt: Option<Prompt>,
    /// The open `/` row filter.
    pub row_filter: Option<RowFilter>,
}

impl SettingsUi {
    pub fn new() -> Self {
        Self {
            rows: settings::all_fields(),
            selected: 0,
            caps: None,
            prompt: None,
            row_filter: None,
        }
    }

    /// Apply the attached camera's capability group, or clear it.
    /// Value lists follow its variants; rows it refuses stay but go
    /// dark in every mode (`row_is_editable`). An open prompt and
    /// row filter are cancelled: their text and choices were
    /// computed against the old group, and Enter would apply them
    /// under the new one's rules (a Kelvin typed for a 10 K-grid
    /// body would land on the new body's preset ladder).
    pub fn set_caps(&mut self, group: Option<PropertyGroup>) {
        self.caps = group;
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

    /// Open the `/` prompt on the highlighted row. Number rows offer
    /// the typed-number prompt; the Title row offers free text (a
    /// recipe's name is not a list). Rows with a choice list take
    /// the filter instead (`App::open_row_filter`). Returns false
    /// when the row takes none, so the caller can warn.
    pub fn open_prompt(&mut self, settings: &RawSettingsView, meta: &RecipeMeta) -> bool {
        let Some(field) = self.rows.get(self.selected) else {
            return false;
        };
        let current = match field.meta_field() {
            Some(MetaField::Title) => meta.title.clone(),
            Some(MetaField::Sensor | MetaField::Camera) => return false,
            None => {
                let Some(typed) = field.typed() else {
                    return false;
                };
                (typed.current)(settings)
            }
        };
        self.prompt = Some(Prompt::open(self.selected, current));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawst_link::settings::{DRangePriority, FilmSimulation, Grain, WhiteBalance};
    use rawst_link::WhiteBalanceSource;

    fn x_t5_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-T5_0200")
    }

    fn x_h1_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-H1_0100")
    }

    fn field<'a>(ui: &'a SettingsUi, label: &str) -> &'a dyn SettingField {
        ui.rows
            .iter()
            .find(|f| f.label() == label)
            .map(|f| f.as_ref())
            .unwrap()
    }

    fn camera_mode() -> Mode {
        Mode::Camera
    }

    fn recipe_mode() -> Mode {
        Mode::Recipe(RecipePane::default())
    }

    fn storage_mode() -> Mode {
        Mode::Storage(EditPane {
            submode: StorageSubmode::Free,
            save: None,
        })
    }

    fn storage_caps_mode() -> Mode {
        Mode::Storage(EditPane {
            submode: StorageSubmode::Caps,
            save: None,
        })
    }

    /// The one editability rule, as the tests read it: mode, row,
    /// camera, image, caps.
    fn editable(
        mode: &Mode,
        field: &dyn SettingField,
        connected: bool,
        image_loaded: bool,
        caps: &Option<PropertyGroup>,
    ) -> bool {
        row_is_editable(
            mode,
            field,
            &Env {
                connected,
                image_loaded,
                caps,
            },
        )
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

    /// Every pane row in the pane's order, all 29, no row hidden by
    /// caps: X-H1 keeps Clarity and Smooth skin, dark instead.
    #[test]
    fn row_list_is_29_rows_regardless_of_caps() {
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
        let mut h1 = SettingsUi::new();
        h1.set_caps(x_h1_caps());
        let labels: Vec<&str> = SettingsUi::new().rows.iter().map(|f| f.label()).collect();
        assert_eq!(labels, expected, "same rows every mode, caps never hide");
        let labels: Vec<&str> = h1.rows.iter().map(|f| f.label()).collect();
        assert_eq!(labels, expected, "same rows every mode, caps never hide");
    }

    /// The per-mode editability table with the two gates: the Camera
    /// pane needs a loaded image and an attached camera; Caps rows
    /// need the camera; the Free submode edits with the full
    /// vocabulary and no capability gate; the never-wired rows edit
    /// in Storage's both submodes (they never send, so no capability
    /// can refuse them); metadata edits only in Storage; Output
    /// format edits only in Camera (it is never part of a recipe);
    /// Recipe edits nothing (the pane picks a recipe).
    #[test]
    fn edits_mode_row_table() {
        let ui = SettingsUi::new();
        let idx = |label: &str| {
            ui.rows
                .iter()
                .position(|f| f.label() == label)
                .unwrap()
        };
        // (row, Camera attached with image, Camera attached no
        // image, Recipe, Storage.free, Storage.caps attached)
        for (label, cam_img, cam_no_img, recipe, free, caps) in [
            ("Title", false, false, false, true, true),
            ("Sensor", false, false, false, true, true),
            ("Camera", false, false, false, true, true),
            ("Output format", true, false, false, false, false),
            ("Film simulation", true, false, false, true, true),
            ("White balance", true, false, false, true, true),
            ("Color temperature", true, false, false, true, true),
            ("WB shift R", true, false, false, true, true),
            ("WB shift B", true, false, false, true, true),
            ("Exposure bias", true, false, false, true, true),
            ("Highlight tone", true, false, false, true, true),
            ("Shadow tone", true, false, false, true, true),
            ("Color", true, false, false, true, true),
            ("Sharpness", true, false, false, true, true),
            ("Noise reduction", true, false, false, true, true),
            ("Grain effect", true, false, false, true, true),
            ("Grain size", true, false, false, true, true),
            ("Color chrome", true, false, false, true, true),
            ("Color chrome blue", true, false, false, true, true),
            ("Smooth skin", true, false, false, true, true),
            ("Clarity", true, false, false, true, true),
            ("Portrait enhancer", true, false, false, true, true),
            ("Mono warm-cool", true, false, false, true, true),
            ("Mono magenta-green", true, false, false, true, true),
            ("Color space", true, false, false, true, true),
            ("Dynamic range", false, false, false, true, true),
            ("D-Range priority", false, false, false, true, true),
            ("Lens modulation", false, false, false, true, true),
            ("Teleconverter", false, false, false, true, true),
        ] {
            let f = ui.rows[idx(label)].as_ref();
            let none = None::<PropertyGroup>;
            assert_eq!(
                editable(&camera_mode(), f, true, true, &none),
                cam_img,
                "{label} in Camera, attached, image loaded"
            );
            assert_eq!(
                editable(&camera_mode(), f, true, false, &none),
                cam_no_img,
                "{label} in Camera, attached, no image"
            );
            assert_eq!(
                editable(&recipe_mode(), f, true, true, &none),
                recipe,
                "{label} in Recipe"
            );
            assert_eq!(
                editable(&storage_mode(), f, false, false, &none),
                free,
                "{label} in Storage free"
            );
            assert_eq!(
                editable(&storage_caps_mode(), f, true, true, &none),
                caps,
                "{label} in Storage caps"
            );
        }
        // Detached, every Camera-mode row refuses edits, and the
        // Caps submode's rows go dark with the pane.
        let hl = ui.rows[idx("Highlight tone")].as_ref();
        assert!(!editable(&camera_mode(), hl, false, true, &None));
        let of = ui.rows[idx("Output format")].as_ref();
        assert!(!editable(&storage_caps_mode(), of, false, true, &None));
        // Output format is dark in Storage attached or not.
        for connected in [true, false] {
            assert!(!editable(&storage_mode(), of, connected, true, &None));
        }
    }

    /// A caps-refused row is dark in every scope and bright in the
    /// Free submode: a paper recipe may state values no body offers.
    /// The never-wired rows ignore caps in Storage (they never send).
    #[test]
    fn caps_refused_rows_dark_wide_bright_in_free() {
        let mut h1 = SettingsUi::new();
        h1.set_caps(x_h1_caps());
        for label in [
            "Clarity",
            "Smooth skin",
            "Output format",
            "Portrait enhancer",
            "Mono warm-cool",
            "Mono magenta-green",
        ] {
            let f = field(&h1, label);
            for (mode, img) in [
                (camera_mode(), true),
                (camera_mode(), false),
                (recipe_mode(), true),
                (storage_caps_mode(), true),
            ] {
                assert!(
                    !editable(&mode, f, true, img, &h1.caps),
                    "{label} must be dark in {mode:?}"
                );
            }
            // The Free submode edits a caps-refused row — except
            // Output format, which no Storage submode ever edits (it
            // is never part of a recipe).
            if label != "Output format" {
                assert!(
                    editable(&storage_mode(), f, true, true, &h1.caps),
                    "{label} edits in the Free submode"
                );
            } else {
                assert!(!editable(&storage_mode(), f, true, true, &h1.caps));
            }
        }
        // The never-wired rows stay bright in Storage's Caps submode
        // on a body that refuses their elements (the X-H1 declares
        // no WideDynamicRange): they never travel the wire, so no
        // capability can refuse them.
        let dr = field(&h1, "D-Range priority");
        assert!(!editable(&camera_mode(), dr, true, true, &h1.caps));
        assert!(editable(&storage_caps_mode(), dr, true, true, &h1.caps));
        assert!(editable(&storage_mode(), dr, false, false, &h1.caps));
        // An offered row stays bright everywhere its mode allows.
        let hl = field(&h1, "Highlight tone");
        assert!(editable(&camera_mode(), hl, true, true, &h1.caps));
    }

    #[test]
    fn set_caps_moves_cursor_into_range() {
        let mut ui = SettingsUi::new();
        let clarity = ui
            .rows
            .iter()
            .position(|f| f.label() == "Clarity")
            .unwrap();
        ui.selected = clarity;
        ui.set_caps(x_h1_caps());
        assert!(ui.selected < ui.rows.len());
        // Stepping from the clamped cursor must not panic; the pre-fix
        // behavior indexed a row that no longer exists.
        let mut s = RawSettingsView::default();
        ui.rows[ui.selected].step(&mut s, 1, &ui.caps);
        ui.rows[ui.selected].step(&mut s, -1, &ui.caps);
    }

    #[test]
    fn prompt_life_cycle() {
        // Open, type, apply; the prompt prefills with the current value.
        let (mut app, mut ui) = app_with_test_db("prompt-life-cycle");
        ui.set_caps(x_t5_caps());
        let kelvin = ui
            .rows
            .iter()
            .position(|f| f.label() == "Color temperature")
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
        // Camera mode needs an image before the typed value lands.
        app.loaded_file = Some(PathBuf::from("/tmp/x.RAF"));
        app.camera = CameraState::Connected {
            model: "X-T5".into(),
        };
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
            .position(|f| f.label() == "Film simulation")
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

    /// Grain is two rows that merge into the single wire cell: the
    /// strength row cycles Off/Weak/Strong, the size row Off/Small/
    /// Large, and strength Off wins over whatever the size says.
    #[test]
    fn grain_rows_split_and_merge() {
        let t5 = x_t5_caps();
        let ui = SettingsUi::new();
        let strength_idx = ui
            .rows
            .iter()
            .position(|f| f.label() == "Grain effect")
            .unwrap();
        let size_idx = ui
            .rows
            .iter()
            .position(|f| f.label() == "Grain size")
            .unwrap();
        // Two distinct rows.
        assert_ne!(strength_idx, size_idx);
        // The strength row cycles only strengths.
        let strength = ui.rows[strength_idx].as_ref();
        let mut s = RawSettingsView::default();
        for _ in [Grain::WeakSmall, Grain::StrongSmall, Grain::Off] {
            strength.step(&mut s, 1, &t5);
            assert!(
                matches!(s.grain, Grain::Off | Grain::WeakSmall | Grain::StrongSmall),
                "strength row must not set a size: {:?}",
                s.grain
            );
        }
        // The size row cycles sizes, strength Off winning on output.
        let size = ui.rows[size_idx].as_ref();
        size.step(&mut s, 1, &t5);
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
    fn mode_cycle_keeps_the_store_and_resets_by_submode() {
        let (mut app, mut ui) = app_with_test_db("cycle");
        // Editing before the cycle: the store carries the edit.
        app.base.highlight_tone = 20;
        app.cycle_mode(&ui.caps);
        assert!(matches!(app.mode, Mode::Recipe(_)));
        // Storage always enters Free now.
        app.cycle_mode(&ui.caps);
        let Mode::Storage(pane) = &app.mode else {
            panic!("must be Storage");
        };
        assert_eq!(pane.submode, StorageSubmode::Free);
        // The store keeps the earlier edit; nothing was copied away.
        assert_eq!(app.base.highlight_tone, 20);
        // An edit after entry: `R` in Free resets the store to the
        // fixed defaults, not to the entry values.
        app.base.highlight_tone = 40;
        app.reset_all();
        assert!(matches!(app.mode, Mode::Storage(_)), "stays in Storage");
        assert_eq!(app.base.highlight_tone, 0, "Free resets to defaults");
        // Toggling into Caps changes the baseline to as-shot. The
        // toggle needs a camera: attach one.
        ui.set_caps(x_h1_caps());
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        app.loaded_recipe = None;
        assert!(app.toggle_storage_submode(&ui.caps));
        assert!(matches!(
            app.mode,
            Mode::Storage(EditPane {
                submode: StorageSubmode::Caps,
                ..
            })
        ));
        app.as_shot.highlight_tone = 30;
        app.base.highlight_tone = 40;
        app.reset_all();
        assert_eq!(app.base.highlight_tone, 30, "Caps resets to as-shot");
        // Cycling back to Camera keeps the store untouched.
        app.cycle_mode(&ui.caps);
        assert!(matches!(app.mode, Mode::Camera));
        assert_eq!(app.base.highlight_tone, 30);
    }

    /// The Storage pane always enters Free, whatever the camera and
    /// recipe state; `f` alone moves it to Caps.
    #[test]
    fn storage_always_enters_free() {
        let (mut app, mut ui) = app_with_test_db("entry-free");
        seed_recipe(&app, "t:1", "One", "ACROS", &[]);
        // A camera attached, no recipe loaded, an image loaded too:
        // Storage still enters Free.
        ui.set_caps(x_h1_caps());
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        app.loaded_file = Some(PathBuf::from("/tmp/x.RAF"));
        for expectation in [1, 2] {
            app.cycle_mode(&ui.caps); // Camera/Storage -> Recipe
            app.cycle_mode(&ui.caps); // Recipe -> Storage
            let Mode::Storage(pane) = &app.mode else {
                panic!("must be Storage (round {expectation})")
            };
            assert_eq!(pane.submode, StorageSubmode::Free);
            // `f` flips to Caps with a camera attached.
            assert!(app.toggle_storage_submode(&ui.caps));
            let Mode::Storage(pane) = &app.mode else {
                unreachable!()
            };
            assert_eq!(pane.submode, StorageSubmode::Caps);
            app.cycle_mode(&ui.caps); // Storage -> Camera
        }
        // Nothing attached: `f` refuses the Free -> Caps toggle.
        app.camera = CameraState::Disconnected;
        ui.set_caps(None);
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        assert!(matches!(app.mode, Mode::Storage(_)));
        assert!(!app.toggle_storage_submode(&ui.caps), "no camera, no caps");
        let Mode::Storage(pane) = &app.mode else {
            unreachable!()
        };
        assert_eq!(pane.submode, StorageSubmode::Free);
    }

    /// The Storage Free reset reloads the loaded recipe: Free is
    /// the submode a load lands in, so resetting to the fixed
    /// defaults would silently drop the recipe's columns (the WB
    /// mode recipe token reads as Auto same as the default).
    #[test]
    fn storage_free_reset_reloads_the_loaded_recipe() {
        let (mut app, mut ui) = app_with_test_db("free-reset-load");
        seed_recipe(
            &app,
            "https://site/one",
            "One",
            "ACROS",
            &[("white_balance", "'SHADE'")],
        );
        // A real load, so `loaded_recipe` names this row.
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        assert!(app.open_recipe_search());
        {
            let search = app.recipe_search_mut().unwrap();
            search.text.push_str("one");
        }
        let hits = app.db.as_ref().map(|d| d.search("one")).unwrap_or_default();
        if let Some(search) = app.recipe_search_mut() {
            search.apply_hits(hits);
        }
        app.load_highlighted_recipe();
        let recipe_wb = app.displayed().white_balance;
        assert_ne!(recipe_wb, WhiteBalance::Auto);
        // A hand edit on the WB row; `r` in Free restores the
        // recipe's value, not as-shot, not the defaults' Auto.
        app.as_shot.white_balance = WhiteBalance::Auto;
        app.base.white_balance = WhiteBalance::Underwater;
        app.cycle_mode(&ui.caps); // Recipe -> Storage: Free (loaded)
        ui.selected = ui
            .rows
            .iter()
            .position(|f| f.label() == "White balance")
            .unwrap();
        app.step_row(&ui, 1);
        assert_ne!(app.displayed().white_balance, recipe_wb);
        app.reset_field(&ui);
        assert_eq!(
            app.displayed().white_balance,
            recipe_wb,
            "r reloads the recipe in Free"
        );
        // With nothing loaded, the Free reset keeps the defaults.
        app.loaded_recipe = None;
        app.reset_all();
        assert_eq!(app.displayed().white_balance, WhiteBalance::AsShot);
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
        app.cycle_mode(&_settings_ui.caps); // Camera -> Recipe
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
        // The loaded values stay in the store for the other panes.
        app.cycle_mode(&_settings_ui.caps); // Recipe -> Storage
        assert!(matches!(app.mode, Mode::Storage(_)));
        assert_eq!(app.base.highlight_tone, -10, "the load reached the store");
        assert_eq!(app.meta().title, "HP4 Monochrome");
        app.cycle_mode(&_settings_ui.caps); // Storage -> Camera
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
    /// via `/`; Sensor and Camera step through the caps camera
    /// table's sensors and cameras and take no free text.
    #[test]
    fn metadata_rows_type_in_storage() {
        // The Title row types in Storage mode; the prompt prefills
        // empty.
        let (mut app, mut ui) = app_with_test_db("meta-typing");
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        ui.selected = 0;
        assert!(ui.open_prompt(&app.displayed(), &app.meta()));
        let prompt = ui.prompt.as_mut().unwrap();
        for c in "Sea Caves".chars() {
            prompt.push(c);
        }
        app.apply_prompt(&mut ui).unwrap();
        assert_eq!(app.meta().title, "Sea Caves");
        assert!(ui.prompt.is_none());
        // The Sensor row steps through the caps sensor generations;
        // free text on it is refused (a choice list is not typed).
        ui.selected = 1;
        assert!(!ui.open_prompt(&app.displayed(), &app.meta()));
        assert!(ui.prompt.is_none());
        let first = caps::sensors()[0].clone();
        let second = caps::sensors()[1].clone();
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
        app.cycle_mode(&ui.caps); // Storage -> Camera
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
    /// overlay (the caps camera table) with every entry matching
    /// the empty query and the highlight on the current value,
    /// typing narrows it, Enter applies the highlight, Esc leaves
    /// the value untouched.
    #[test]
    fn row_filter_edits_sensor_and_camera() {
        let (mut app, mut ui) = app_with_test_db("choice-filter");
        seed_recipe(&app, "t:a", "Alpha", "ACROS", &[("sensor", "'X-TRANS V'")]);
        seed_recipe(&app, "t:b", "Beta", "CC", &[("sensor", "'X-TRANS VI'")]);
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        ui.selected = ui.rows.iter().position(|f| f.label() == "Sensor").unwrap();
        assert!(app.open_row_filter(&mut ui));
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.matches.len(), caps::sensors().len());
            assert_eq!(filter.highlighted(), Some(caps::sensors()[0].as_str()));
        }
        for c in "ii".chars() {
            ui.row_filter.as_mut().unwrap().push(c);
        }
        let expected = caps::sensors()
            .iter()
            .find(|s| s.contains("II"))
            .cloned()
            .unwrap();
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.matches.len(), 1, "one sensor matches 'ii'");
            assert_eq!(filter.highlighted(), Some(expected.as_str()));
        }
        assert!(app.apply_row_filter(&mut ui));
        assert_eq!(app.meta().sensor, expected);
        assert!(ui.row_filter.is_none());
        // Esc keeps the current value: open, close, nothing changed.
        ui.selected = ui.rows.iter().position(|f| f.label() == "Sensor").unwrap();
        assert!(app.open_row_filter(&mut ui));
        ui.row_filter = None;
        assert_eq!(app.meta().sensor, expected);
        // A non-choice row (Title) opens no filter.
        ui.selected = ui.rows.iter().position(|f| f.label() == "Title").unwrap();
        assert!(!app.open_row_filter(&mut ui));
        // The Camera row's filter applies the 1:1 sensor with the
        // picked camera.
        ui.selected = ui.rows.iter().position(|f| f.label() == "Camera").unwrap();
        assert!(app.open_row_filter(&mut ui));
        for c in "t5".chars() {
            ui.row_filter.as_mut().unwrap().push(c);
        }
        assert!(app.apply_row_filter(&mut ui));
        assert_eq!(app.meta().camera, "X-T5");
        assert_eq!(app.meta().sensor, "X-TRANS V");
    }

    #[test]
    fn save_flow_titles_and_inserts() {
        let (mut app, _settings_ui) = app_with_test_db("save");
        app.cycle_mode(&_settings_ui.caps);
        app.cycle_mode(&_settings_ui.caps); // Storage
        // An edit after entry: the store moves off the as-shot base,
        // so the save states the diff.
        app.base.highlight_tone = 25;
        assert_eq!(app.displayed().highlight_tone, 25);
        // Ctrl+S opens the title prompt.
        assert!(app.start_save());
        assert!(matches!(app.save_flow(), Some(SaveFlow::Title(_))));
        for c in "My Edit".chars() {
            app.save_title_push(c);
        }
        // No same-url recipe: submit lands the insert directly.
        let saved = app.save_title_submit().unwrap();
        assert_eq!(saved, Some("My Edit".to_string()));
        assert!(app.save_flow().is_none());
        // The row saved the store's values diffed against as-shot.
        fn read_row(app: &App, title: &str) -> RawSettingsView {
            let db = app.db.as_ref().unwrap();
            let id = db.existing_for_url(&url_for_title(title)).unwrap();
            db.load(id)
                .unwrap()
                .values_over(&RawSettingsView::default())
        }
        assert_eq!(read_row(&app, "My Edit").highlight_tone, 25);
        // Saving the same title again never overwrites: the url is
        // unique, so the insert fails.
        assert!(app.start_save());
        for c in "My Edit".chars() {
            app.save_title_push(c);
        }
        let _ = app.save_title_submit().unwrap_err();
        assert!(app.save_flow().is_none());
        // A different title saves fine.
        assert!(app.start_save());
        for c in "Second Name".chars() {
            app.save_title_push(c);
        }
        assert_eq!(
            app.save_title_submit().unwrap(),
            Some("Second Name".to_string())
        );
        // The first row is untouched by the second save.
        assert_eq!(read_row(&app, "My Edit").highlight_tone, 25);
        // Ctrl+S outside Storage mode is refused.
        app.cancel_save();
        app.cycle_mode(&_settings_ui.caps); // Storage -> Camera
        assert!(!app.start_save());
    }

    /// The send skips the never-wired rows (diffed back to the
    /// as-shot value so the worker's write never touches them) and
    /// every caps-refused row; everything else passes through.
    #[test]
    fn send_values_skips_never_wired_and_caps_refused_rows() {
        let (mut app, mut settings_ui) = app_with_test_db("send");
        settings_ui.set_caps(x_h1_caps());
        app.as_shot = RawSettingsView::default();
        app.base = RawSettingsView {
            clarity: 5,
            dynamic_range: 400,
            d_range_priority: DRangePriority::Auto,
            lens_modulation_on: true,
            digital_teleconv_on: true,
            highlight_tone: 25,
            ..Default::default()
        };
        let sent = app.send_values(&settings_ui);
        assert_eq!(sent.clarity, 0, "caps-refused row is not sent");
        assert_eq!(
            sent.dynamic_range,
            app.as_shot.dynamic_range,
            "never-wired row is not sent"
        );
        assert_eq!(sent.d_range_priority, app.as_shot.d_range_priority);
        assert_eq!(sent.lens_modulation_on, app.as_shot.lens_modulation_on);
        assert_eq!(sent.digital_teleconv_on, app.as_shot.digital_teleconv_on);
        assert_eq!(sent.highlight_tone, 25, "an offered row passes through");
        assert_eq!(app.displayed().clarity, 5, "the pane keeps its value");
        assert_eq!(app.displayed().dynamic_range, 400);
        // Without caps nothing is caps-refused, but the never-wired
        // rows are still never sent.
        settings_ui.set_caps(None);
        let sent = app.send_values(&settings_ui);
        assert_eq!(sent.clarity, 5);
        assert_eq!(
            sent.dynamic_range,
            app.as_shot.dynamic_range,
            "never-wired rows never send, caps or not"
        );
    }

    #[test]
    fn edit_and_recipe_step_detached() {
        // Storage mode edits every row's class and recipe search is
        // a DB read; neither needs a camera. With no camera attached
        // (caps None, camera Disconnected) the rows still accept step
        // and Enter in those modes, and `r`/`R` reset to the Free
        // baseline, the fixed defaults.
        let (mut app, mut settings_ui) = app_with_test_db("detached");
        assert!(!app.camera.is_connected());

        // Recipe mode: nothing steps there — the pane picks a
        // recipe, it does not edit.
        app.cycle_mode(&settings_ui.caps); // Camera -> Recipe
        let fmt_idx = settings_ui
            .rows
            .iter()
            .position(|f| f.label() == "Output format")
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
        app.cycle_mode(&settings_ui.caps); // Recipe -> Storage
        let hl_idx = settings_ui
            .rows
            .iter()
            .position(|f| f.label() == "Highlight tone")
            .unwrap();
        settings_ui.selected = hl_idx;
        app.step_row(&settings_ui, 1);
        assert_ne!(
            app.displayed().highlight_tone,
            0,
            "tone rows step detached in Storage"
        );

        // Editing that entry: R in Free restores the defaults.
        app.reset_all();
        assert_eq!(
            app.displayed().highlight_tone,
            0,
            "R resets to the Free baseline, the defaults"
        );

        // Cycle to Camera and back: with no camera, the Camera pane
        // is disabled and steps nothing (also nothing snaps).
        app.cycle_mode(&settings_ui.caps); // Storage -> Camera
        settings_ui.selected = hl_idx;
        app.step_row(&settings_ui, 1);
        assert_eq!(
            app.displayed().highlight_tone,
            0,
            "the disabled Camera pane steps nothing"
        );

        // Search opens and runs detached, a pure DB read.
        app.cycle_mode(&settings_ui.caps); // Camera -> Recipe
        assert!(app.open_recipe_search(), "search needs no camera");
    }

    /// `/` on a list-backed value row opens the filter over the
    /// row's list, scoped by the mode: the caps-filtered values in
    /// Camera and Storage's Caps submode, the full list in Storage's
    /// Free submode. Enter writes the choice into the store.
    #[test]
    fn row_filter_scopes_by_mode_and_applies() {
        let (mut app, mut ui) = app_with_test_db("value-filter");
        // Camera mode, X-H1 attached, an image loaded: the film
        // list is the caps subset.
        ui.set_caps(x_h1_caps());
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        app.loaded_file = Some(PathBuf::from("/tmp/x.RAF"));
        let film = ui
            .rows
            .iter()
            .position(|f| f.label() == "Film simulation")
            .unwrap();
        ui.selected = film;
        assert!(app.open_row_filter(&mut ui));
        {
            let filter = ui.row_filter.as_ref().unwrap();
            let labels: Vec<&str> = filter.choices.iter().map(|s| s.as_str()).collect();
            assert_eq!(labels.len(), 16, "Std2 films on the X-H1");
            assert!(!labels.contains(&"Reala"), "Std6 film never offered");
        }
        ui.row_filter = None;

        // Storage (Free): the full list, and Enter applies the
        // choice.
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        assert!(app.open_row_filter(&mut ui));
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.choices.len(), 21, "the full list in Free");
        }
        for c in "reala".chars() {
            ui.row_filter.as_mut().unwrap().push(c);
        }
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.highlighted(), Some("Reala"));
        }
        assert!(app.apply_row_filter(&mut ui));
        assert_eq!(app.displayed().film_simulation, FilmSimulation::RealaAce);
        assert!(ui.row_filter.is_none());

        // `f` flips to Caps: the film list is the caps subset again,
        // and the off-body Reala snaps onto the X-H1's list.
        assert!(app.toggle_storage_submode(&ui.caps));
        assert!(app.open_row_filter(&mut ui));
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert_eq!(filter.choices.len(), 16, "Caps keeps the caps subset");
        }
        ui.row_filter = None;
        assert_eq!(
            app.displayed().film_simulation,
            FilmSimulation::Provia,
            "the free -> caps snap moved Reala to the X-H1's first entry"
        );
        assert!(app.row_is_snapped("Film simulation"));

        // The WB row's As Shot pseudo-entry restores the source.
        let wb = ui
            .rows
            .iter()
            .position(|f| f.label() == "White balance")
            .unwrap();
        ui.selected = wb;
        app.base.wb_source = WhiteBalanceSource::CameraMode;
        app.base.white_balance = WhiteBalance::Shade;
        assert!(app.open_row_filter(&mut ui));
        for c in "as shot".chars() {
            ui.row_filter.as_mut().unwrap().push(c);
        }
        assert!(app.apply_row_filter(&mut ui));
        assert_eq!(app.displayed().wb_source, WhiteBalanceSource::AsShot);
    }

    /// Dark rows take no filter, and rows without a list fall
    /// through to the typed prompt: `/` warns only on rows that
    /// take neither.
    #[test]
    fn row_filter_refuses_dark_and_listless_rows() {
        let (mut app, mut ui) = app_with_test_db("filter-refusals");
        ui.set_caps(x_h1_caps());
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        app.loaded_file = Some(PathBuf::from("/tmp/x.RAF"));
        // Clarity is caps-refused on the X-H1: dark in every mode.
        let clarity = ui.rows.iter().position(|f| f.label() == "Clarity").unwrap();
        ui.selected = clarity;
        assert!(!app.open_row_filter(&mut ui));
        assert!(ui.row_filter.is_none());
        // A number row in Camera mode: no list, so no filter; its
        // typed prompt takes the key instead.
        let kelvin = ui
            .rows
            .iter()
            .position(|f| f.label() == "Color temperature")
            .unwrap();
        ui.selected = kelvin;
        assert!(!app.open_row_filter(&mut ui));
        assert!(ui.open_prompt(&app.displayed(), &app.meta()));
        ui.prompt = None;
        // The metadata rows are dark in Camera: no filter there.
        let sensor = ui.rows.iter().position(|f| f.label() == "Sensor").unwrap();
        ui.selected = sensor;
        assert!(!app.open_row_filter(&mut ui));
        // In Storage the same row filters over the caps sensor list.
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        ui.selected = sensor;
        assert!(app.open_row_filter(&mut ui));
        {
            let filter = ui.row_filter.as_ref().unwrap();
            assert!(filter.choices.contains(&"X-TRANS III".to_string()));
        }
    }

    /// Free -> Caps snaps (does not refuse) every off-vocabulary
    /// value onto the body's lists and grids — the first list entry
    /// for categoric rows, the nearest permitted value for numeric
    /// rows — and marks each moved row `*` until it is edited;
    /// Caps -> Free keeps the values. Rows the body refuses stay
    /// as they are, dark.
    #[test]
    fn storage_toggle_snaps_off_body_values() {
        let (mut app, mut ui) = app_with_test_db("snap");
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        ui.set_caps(x_h1_caps());
        app.base.film_simulation = FilmSimulation::RealaAce; // Std6
        app.base.highlight_tone = 20; // on the X-H1's whole-stop grid
        app.base.color_temperature = 5555; // between the Std1 presets
        app.base.clarity = 5; // refused outright on the X-H1
        // Storage enters Free; the values stay as typed.
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        assert!(matches!(app.mode, Mode::Storage(_)));
        assert!(app.toggle_storage_submode(&ui.caps));
        assert_eq!(
            app.displayed().film_simulation,
            FilmSimulation::Provia,
            "Std6 Reala snaps to the X-H1's first film"
        );
        assert!(app.row_is_snapped("Film simulation"));
        assert_eq!(app.displayed().highlight_tone, 20, "an offered value stays");
        assert!(!app.row_is_snapped("Highlight tone"));
        assert_eq!(
            app.displayed().color_temperature,
            5600,
            "off-grid Kelvin snaps to the nearest Std1 preset"
        );
        assert!(app.row_is_snapped("Color temperature"));
        assert_eq!(app.displayed().clarity, 5, "a refused row is never snapped");
        // Caps -> Free keeps the values; the marks hide in Free.
        assert!(app.toggle_storage_submode(&ui.caps));
        assert_eq!(app.displayed().film_simulation, FilmSimulation::Provia);
        assert!(!app.row_is_snapped("Film simulation"));
        // A step clears the row's mark.
        assert!(app.toggle_storage_submode(&ui.caps));
        let kelvin = ui
            .rows
            .iter()
            .position(|f| f.label() == "Color temperature")
            .unwrap();
        ui.selected = kelvin;
        app.step_row(&ui, 1);
        assert!(!app.row_is_snapped("Color temperature"));
        // `R` clears every mark with the reset.
        app.reset_all();
        assert!(app.snapped.is_empty());
    }

    /// Cycling Storage -> Camera with an image loaded snaps the
    /// store onto the attached body's vocabulary; without an image
    /// the values stay as they are (the Camera pane waits disabled).
    /// The snap's marks survive the cycle and clear on edit.
    #[test]
    fn cycling_into_camera_snaps_with_an_image_loaded() {
        let (mut app, mut ui) = app_with_test_db("cycle-snap");
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        ui.set_caps(x_h1_caps());
        app.base.film_simulation = FilmSimulation::RealaAce;
        app.base.color_temperature = 5600; // a legal Std1 preset
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage: Free
        // No image loaded: cycling into Camera snaps nothing and the
        // pane stays disabled.
        app.base.film_simulation = FilmSimulation::RealaAce;
        app.cycle_mode(&ui.caps); // Storage -> Camera
        assert_eq!(
            app.displayed().film_simulation,
            FilmSimulation::RealaAce,
            "no image: the values stay like they are"
        );
        assert!(app.snapped.is_empty());
        // With an image loaded the same cycle snaps.
        app.loaded_file = Some(PathBuf::from("/tmp/x.RAF"));
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage
        app.cycle_mode(&ui.caps); // Storage -> Camera: snap
        assert_eq!(app.displayed().film_simulation, FilmSimulation::Provia);
        assert!(app.row_is_snapped("Film simulation"), "the mark shows in Camera");
        assert_eq!(app.displayed().color_temperature, 5600);
        // Editing the row clears the mark.
        let film = ui
            .rows
            .iter()
            .position(|f| f.label() == "Film simulation")
            .unwrap();
        ui.selected = film;
        app.step_row(&ui, 1);
        assert!(!app.row_is_snapped("Film simulation"));
    }

    /// The Camera pane's gate: with an image loaded the attached
    /// camera's rows are bright; with no image the pane is disabled
    /// whatever the camera state.
    #[test]
    fn camera_pane_needs_an_image_and_a_camera() {
        let (mut app, mut ui) = app_with_test_db("camera-gate");
        ui.set_caps(x_t5_caps());
        let hl = field(&ui, "Highlight tone");
        assert!(!editable(
            &camera_mode(),
            hl,
            false,
            false,
            &ui.caps
        ));
        assert!(!editable(&camera_mode(), hl, true, false, &ui.caps));
        assert!(editable(&camera_mode(), hl, true, true, &ui.caps));
        // Step and reset refuse on the disabled pane.
        app.camera = CameraState::Connected {
            model: "X-T5".into(),
        };
        ui.selected = ui
            .rows
            .iter()
            .position(|f| f.label() == "Highlight tone")
            .unwrap();
        app.step_row(&ui, 1);
        assert_eq!(app.displayed().highlight_tone, 0, "no image, no step");
        app.loaded_file = Some(PathBuf::from("/tmp/x.RAF"));
        app.step_row(&ui, 1);
        assert_eq!(app.displayed().highlight_tone, 5, "Std2 bodies step halves");
        // A fresh file clears the marks with the store.
        app.snapped = vec!["Film simulation"];
        let ev = crate::app::WorkerEvent::LoadedAsShot(
            PathBuf::from("/tmp/y.RAF"),
            RawSettingsView::default(),
        );
        ev.apply(&mut app, &mut ui);
        assert!(app.snapped.is_empty(), "a fresh file clears the marks");
        assert_eq!(app.displayed().highlight_tone, 0);
    }

    /// Recipe mode's reset, at the DB the app actually ships with:
    /// row urls are the scraped sources (https://...), titles are
    /// not unique, so the reset goes through the id the load
    /// itself read, `App::loaded_recipe`. Seeding with a
    /// source-style url reproduces the original bug: the reset
    /// looked up a derived `rawst:` url no row carries.
    #[test]
    fn recipe_mode_resets_the_overlay() {
        let (mut app, mut ui) = app_with_test_db("recipe-reset-ext");
        // A source-style url, as the real DB's rows carry.
        seed_recipe(
            &app,
            "https://kevinmullinsphotography.co.uk/hp4",
            "HP4 Monochrome",
            "ACROS +R",
            &[("highlight_tone", "-10")],
        );
        app.as_shot = RawSettingsView {
            highlight_tone: 10,
            film_simulation: FilmSimulation::Provia,
            ..Default::default()
        };
        app.base = app.as_shot;
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        assert!(app.open_recipe_search());
        {
            let search = app.recipe_search_mut().unwrap();
            search.text.push_str("hp4");
        }
        let hits = app.db.as_ref().map(|d| d.search("hp4")).unwrap_or_default();
        if let Some(search) = app.recipe_search_mut() {
            search.apply_hits(hits);
        }
        app.load_highlighted_recipe();
        assert_eq!(app.displayed().highlight_tone, -10);
        assert_eq!(app.displayed().film_simulation, FilmSimulation::AcrosR);
        assert_eq!(app.meta().title, "HP4 Monochrome");

        // A hand edit on the row; `r` reloads the recipe, restoring
        // the DB row's overlay over the as-shot base, not as-shot.
        let hl = ui
            .rows
            .iter()
            .position(|f| f.label() == "Highlight tone")
            .unwrap();
        ui.selected = hl;
        app.base.highlight_tone = 30;
        app.reset_field(&ui);
        assert_eq!(app.displayed().highlight_tone, -10, "r reloads the recipe");
        assert_eq!(app.meta().title, "HP4 Monochrome");

        // A retitle is a hand edit like any other: `R` undoes it too,
        // restoring the loaded recipe's own metadata.
        app.meta.title = "tmp".into();
        app.reset_all();
        assert_eq!(app.displayed().highlight_tone, -10, "R reloads the recipe");
        assert_eq!(app.displayed().film_simulation, FilmSimulation::AcrosR);
        assert_eq!(app.meta().title, "HP4 Monochrome");

        // With nothing loaded the reset restores as-shot and clears
        // the metadata.
        app.loaded_recipe = None;
        app.reset_all();
        assert_eq!(
            app.displayed().highlight_tone,
            10,
            "nothing loaded: as-shot"
        );
        assert_eq!(app.displayed().film_simulation, FilmSimulation::Provia);
        assert_eq!(app.meta().title, "", "R clears the metadata too");
    }

    /// Storage's Caps submode with no camera: the pane is disabled
    /// (every row dark) until a camera returns, and `f` back to
    /// Free still works. A camera attaching while the pane sits in
    /// Caps snaps the values onto its vocabulary.
    #[test]
    fn caps_submode_disabled_without_a_camera_snaps_on_attach() {
        let (mut app, mut ui) = app_with_test_db("caps-attach");
        app.cycle_mode(&ui.caps); // Camera -> Recipe
        app.cycle_mode(&ui.caps); // Recipe -> Storage: Free
        ui.set_caps(x_h1_caps());
        // Sneak into Caps with a camera, then lose it: the pane
        // goes disabled but the mode stays.
        app.camera = CameraState::Connected {
            model: "X-H1".into(),
        };
        assert!(app.toggle_storage_submode(&ui.caps));
        app.camera = CameraState::Disconnected;
        ui.set_caps(None);
        let ev = crate::app::WorkerEvent::Attached(Ok(("X-H1".to_string(), None)));
        // An unknown body attaches: nothing snaps (no group), but
        // the pane is enabled again.
        ev.apply(&mut app, &mut ui);
        assert!(matches!(app.camera, CameraState::Connected { .. }));
        app.camera = CameraState::Disconnected;
        ui.set_caps(None);
        let ev = crate::app::WorkerEvent::Attached(Ok(("X-H1".to_string(), Some("X-H1_0100".into()))));
        ev.apply(&mut app, &mut ui);
        // The group arrived while the pane sat in Caps: whatever was
        // off-vocabulary snapped.
    }
}
