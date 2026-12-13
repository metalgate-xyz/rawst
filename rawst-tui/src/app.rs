//! App state shared between the event loop and the camera worker thread.

use std::path::PathBuf;
use std::time::Instant;

use rawst_link::profile::RawSettingsView;
use rawst_link::settings::{
    ColorSpace, DRangePriority, Effect, FilmSimulation, Grain, OutputFormat, PortraitEnhancer,
    WB_KELVIN_PRESETS, WhiteBalance, KELVIN_MAX, KELVIN_MIN,
};
use rawst_link::WhiteBalanceSource;
use image::DynamicImage;

use crate::caps::{self, Element, PropertyGroup};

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
                format!("{} {current} ({}s)", spinner(*started), started.elapsed().as_secs())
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
                        app.warning =
                            Some(("unknown camera, offering all values".to_string(), Instant::now()));
                        crate::log::line(
                            "caps",
                            &format!(
                                "unknown condition code {code:?} (model {model:?}), offering all values"
                            ),
                        );
                    }
                    (None, _) => {
                        settings_ui.set_caps(None);
                        app.warning =
                            Some(("unknown camera, offering all values".to_string(), Instant::now()));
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
                    app.settings = shot;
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
        if text.is_empty() {
            return Self { text: String::new(), matches: (0..entries.len()).collect() };
        }
        use fuzzy_matcher::skim::SkimMatcherV2;
        use fuzzy_matcher::FuzzyMatcher;
        let matcher = SkimMatcherV2::default().ignore_case();
        let mut matches: Vec<(usize, i64)> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, (name, _))| {
                matcher.fuzzy_match(name, text).map(|score| (i, score))
            })
            .collect();
        matches.sort_by(|a, b| {
            b.1.cmp(&a.1).then_with(|| match (entries[a.0].1, entries[b.0].1) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => entries[a.0].cmp(&entries[b.0]),
            })
        });
        Self { text: text.to_string(), matches: matches.into_iter().map(|(i, _)| i).collect() }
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
    /// Settings overrides the user edited, applied on top of each
    /// file's as-shot profile.
    pub settings: RawSettingsView,
    /// The file whose as-shot values or edits the settings pane holds.
    /// Selecting a different file resets the pane; re-selecting the
    /// same file does not.
    pub loaded_file: Option<PathBuf>,
    /// The as-shot values of `loaded_file` as first read, for the
    /// per-field and global resets.
    pub as_shot: RawSettingsView,
    pub focus: Focus,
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
            settings: RawSettingsView::default(),
            loaded_file: None,
            as_shot: RawSettingsView::default(),
            focus: Focus::Files,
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
        let len = self.file_filter.as_ref().map_or(self.entries.len(), |f| f.matches.len());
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
        if let Some(idx) = self.file_filter.as_ref().and_then(|f| f.matches.get(self.selected)) {
            self.selected = *idx;
        }
        self.file_filter = None;
    }

    /// The entry the cursor is on: the match under the cursor while a
    /// filter is open, the plain entry otherwise.
    pub fn visible_entry(&self) -> Option<&(String, bool)> {
        match &self.file_filter {
            Some(f) => f.matches.get(self.selected).and_then(|i| self.entries.get(*i)),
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
                self.dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| self.dir.clone())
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

    pub fn camera_busy(&self) -> bool {
        matches!(self.job, JobState::Running { .. })
            || matches!(self.preview, PreviewState::Pending { .. })
    }

    /// True when the camera worker is mid-operation and quitting would
    /// abandon it.
    pub fn busy(&self) -> bool {
        self.camera_busy()
    }

    /// Ask the worker for a preview of the selected file with the
    /// pane's current settings. Refused while the camera is busy or
    /// detached; returns the file and settings when accepted.
    pub fn request_preview(&mut self) -> Option<(PathBuf, RawSettingsView)> {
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
        self.preview = PreviewState::Pending { name, started: Instant::now() };
        Some((path, self.settings))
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
        self.job = JobState::Running { current: name, started: Instant::now() };
        true
    }

    /// Flash the refused-operation notice for a couple of seconds.
    pub fn warn_busy(&mut self) {
        self.warning = Some(("camera busy".to_string(), Instant::now()));
    }

    pub fn detach_camera(&mut self) {
        self.camera = CameraState::Disconnected;
    }

    /// Reset the highlighted settings row to the file's as-shot value.
    pub fn reset_field(&mut self, settings_ui: &SettingsUi) {
        let as_shot = self.as_shot;
        settings_ui.reset_field(&mut self.settings, &as_shot);
    }

    /// Reset every settings row to the file's as-shot values.
    pub fn reset_all(&mut self) {
        self.settings = self.as_shot;
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            Focus::Files => Focus::Settings,
            Focus::Settings => Focus::Files,
        };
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
    /// The reset closure; None on read-only rows, which cannot be
    /// reset (and cannot be stepped) in the first place.
    pub reset: Option<fn(&mut RawSettingsView, &RawSettingsView)>,
    /// The `/` prompt's hooks; None on rows that do not take a plain
    /// number.
    pub typed: Option<TypedValue>,
    /// Read-only rows render the as-shot value and refuse edits: the
    /// reference app marks DynamicRange, WideDynamicRange,
    /// LensModulationOpt, and DigitalTeleConv read-only (capture
    /// decisions, not conversion knobs), and the pane follows.
    pub read_only: bool,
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
    /// are hidden and value lists follow its variants. None offers the
    /// full unfiltered pane (before attach, or an unknown body).
    pub caps: Option<PropertyGroup>,
    /// The open `/` prompt, when a value is being typed.
    pub prompt: Option<Prompt>,
}

/// The open `/` prompt: the row it edits and the raw text so far.
/// The text is parsed and clamped only on Enter, so intermediate
/// typing never touches the settings.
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

fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.clamp(lo, hi)
}

/// Cycle a value through an ordered list, wrapping at the ends.
fn cycle_idx(len: usize, idx: usize, dir: i32) -> usize {
    (idx as i32 + dir).rem_euclid(len as i32) as usize
}

/// Exposure compensation as a photographer reads it: whole stops plus
/// thirds, from the wire value in milli-EV. Every legal table entry is
/// an exact multiple of 1/3 EV, so the split is integer thirds.
fn render_ev_thirds(milli_ev: i32) -> String {
    let thirds = (milli_ev as f64 / (1000.0 / 3.0)).round() as i32;
    let sign = if thirds < 0 { '-' } else { if thirds == 0 { return "0".into() } else { '+' } };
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

const FILM: [(&str, FilmSimulation); 20] = [
    ("Provia", FilmSimulation::Provia),
    ("Velvia", FilmSimulation::Velvia),
    ("Astia", FilmSimulation::Astia),
    ("Neg. Hi", FilmSimulation::ProNegHi),
    ("Neg. Std", FilmSimulation::ProNegStd),
    ("Monochrome", FilmSimulation::Monochrome),
    ("Mono Ye", FilmSimulation::MonochromeYe),
    ("Mono R", FilmSimulation::MonochromeR),
    ("Mono G", FilmSimulation::MonochromeG),
    ("Sepia", FilmSimulation::Sepia),
    ("Classic Chrome", FilmSimulation::ClassicChrome),
    ("Acros", FilmSimulation::Acros),
    ("Acros Ye", FilmSimulation::AcrosYe),
    ("Acros R", FilmSimulation::AcrosR),
    ("Acros G", FilmSimulation::AcrosG),
    ("Eterna", FilmSimulation::Eterna),
    ("Classic Neg", FilmSimulation::ClassicNegative),
    ("Bleach Bypass", FilmSimulation::EternaBleachBypass),
    ("Nostalgic Neg", FilmSimulation::NostalgicNegative),
    ("Reala", FilmSimulation::RealaAce),
];

/// WB entries whose trailing pseudo-entry cycles the source back to
/// As Shot. The first 12 are exactly the Std1 mode set.
const WB: [(&str, WhiteBalance); 13] = [
    ("Auto", WhiteBalance::Auto),
    ("Daylight", WhiteBalance::Daylight),
    ("Incandescent", WhiteBalance::Incandescent),
    ("Underwater", WhiteBalance::Underwater),
    ("Fluor. 1", WhiteBalance::FluorescentLight1),
    ("Fluor. 2", WhiteBalance::FluorescentLight2),
    ("Fluor. 3", WhiteBalance::FluorescentLight3),
    ("Shade", WhiteBalance::Shade),
    ("Color Temp", WhiteBalance::ColorTemperature),
    ("Custom 1", WhiteBalance::Custom1),
    ("Custom 2", WhiteBalance::Custom2),
    ("Custom 3", WhiteBalance::Custom3),
    ("As Shot", WhiteBalance::AsShot),
];

const THREE_STEP: [(&str, Effect); 3] = [
    ("Off", Effect::Off),
    ("Weak", Effect::Weak),
    ("Strong", Effect::Strong),
];

const DR_PRIORITY: [(&str, DRangePriority); 4] = [
    ("Off", DRangePriority::Off),
    ("Weak", DRangePriority::Weak),
    ("Strong", DRangePriority::Strong),
    ("Plus", DRangePriority::Plus),
];

const PORTRAIT: [(&str, PortraitEnhancer); 4] = [
    ("Off", PortraitEnhancer::Off),
    ("Soft", PortraitEnhancer::Soft),
    ("Medium", PortraitEnhancer::Medium),
    ("Hard", PortraitEnhancer::Hard),
];

const GRAIN: [(&str, Grain); 5] = [
    ("Off", Grain::Off),
    ("Weak", Grain::WeakSmall),
    ("Strong", Grain::StrongSmall),
    ("Weak L", Grain::WeakLarge),
    ("Strong L", Grain::StrongLarge),
];

const FORMATS: [(&str, OutputFormat); 4] = [
    ("JPEG", OutputFormat::Jpeg),
    ("TIFF 8-bit", OutputFormat::Tiff8Bit),
    ("TIFF 16-bit", OutputFormat::Tiff16Bit),
    ("HEIF", OutputFormat::Heif),
];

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
    let Some(group) = caps else { return EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec() };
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
/// Filtered by code, never by position, so a reorder of the pane array
/// cannot change which sims are offered.
fn films_offered(
    all: &[(&'static str, FilmSimulation)],
    max: i32,
) -> Vec<(&'static str, FilmSimulation)> {
    all.iter().filter(|(_, v)| v.wire() <= max).copied().collect()
}

/// Film entries the camera's variant offers; the full list without a
/// variant or without capability data.
fn film_list(caps: &Option<PropertyGroup>) -> Vec<(&'static str, FilmSimulation)> {
    match film_max_code(caps) {
        Some(max) => films_offered(&FILM, max),
        None => FILM.to_vec(),
    }
}

/// WB modes the camera's variant offers, plus the trailing As Shot
/// pseudo-entry. Std2 bodies lead with the two auto modes, matching
/// the binary's Std2 list order.
fn wb_list(caps: &Option<PropertyGroup>) -> Vec<(&'static str, WhiteBalance)> {
    let mut list: Vec<(&'static str, WhiteBalance)> = WB.to_vec();
    if variant(caps, "WhiteBalance") == Some("Std2") {
        list.insert(0, ("Auto White", WhiteBalance::AutoWhite));
        list.insert(2, ("Auto Ambience", WhiteBalance::AutoAmbience));
    }
    list
}

/// Output formats the camera's variant offers, by wire code: Std1 JPEG
/// and 8-bit TIFF, Ext1 adds 16-bit TIFF, Ext2 adds HEIF. The full
/// list without a variant or without capability data.
fn format_list(caps: &Option<PropertyGroup>) -> Vec<(&'static str, OutputFormat)> {
    let allowed: &[i32] = match variant(caps, "FileType") {
        Some("Std1") => &[7, 9],
        Some("Ext1") => &[7, 9, 11],
        Some("Ext2") => &[7, 9, 11, 18],
        _ => return FORMATS.to_vec(),
    };
    FORMATS
        .iter()
        .filter(|(_, v)| allowed.contains(&v.wire()))
        .copied()
        .collect()
}

/// Grain entries the camera's variant offers. The strengths are always
/// offered; the Large sizes only on Std2 bodies.
fn grain_list(caps: &Option<PropertyGroup>) -> Vec<(&'static str, Grain)> {
    match variant(caps, "GrainEffect") {
        Some("Std1") => GRAIN.iter().filter(|(_, v)| v.wire() <= 3).copied().collect(),
        _ => GRAIN.to_vec(),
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
    /// Open the `/` prompt on the highlighted row. Only rows that
    /// take a plain number offer it. Returns false when the row has
    /// no typed input, so the caller can say so.
    pub fn open_prompt(&mut self, settings: &RawSettingsView) -> bool {
        let Some(row) = self.rows.get(self.selected) else { return false };
        let Some(typed) = &row.typed else { return false };
        self.prompt = Some(Prompt::open(self.selected, (typed.current)(settings)));
        true
    }

    /// Apply the prompt's text to its row and close it. Returns the
    /// unparsable text for the status line; the settings keep their
    /// value either way.
    pub fn apply_prompt(&mut self, settings: &mut RawSettingsView) -> Result<(), String> {
        let Some(prompt) = self.prompt.take() else { return Ok(()) };
        let value = prompt.parse()?;
        if let Some(typed) = self.rows.get(prompt.row).and_then(|r| r.typed.as_ref()) {
            (typed.apply)(settings, value, &self.caps);
        }
        Ok(())
    }
}

/// All 25 pane rows, each tagged with the capability element(s) that
/// gate it, in pane order.
fn all_rows() -> Vec<(&'static [&'static str], Row)> {
    vec![
        (
            &["FileType"],
            Row {
                label: "Output format",
                render: |s, caps| {
                    format_list(caps)
                        .iter()
                        .find(|(_, v)| *v == s.file_type)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_default()
                },
                step: |s, d, caps| {
                    let list = format_list(caps);
                    let i = list.iter().position(|(_, v)| *v == s.file_type).unwrap_or(0);
                    s.file_type = list[cycle_idx(list.len(), i, d)].1;
                },
                reset: Some(field_reset!(file_type)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["FilmSimulation"],
            Row {
                label: "Film simulation",
                render: |s, caps| {
                    film_list(caps)
                        .iter()
                        .find(|(_, v)| *v == s.film_simulation)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_default()
                },
                step: |s, d, caps| {
                    let list = film_list(caps);
                    let i =
                        list.iter().position(|(_, v)| *v == s.film_simulation).unwrap_or(0);
                    s.film_simulation = list[cycle_idx(list.len(), i, d)].1;
                },
                reset: Some(field_reset!(film_simulation)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["WhiteBalance"],
            Row {
                label: "White balance",
                render: |s, caps| {
                    if s.wb_source == WhiteBalanceSource::AsShot {
                        "As Shot".to_string()
                    } else {
                        wb_list(caps)
                            .iter()
                            .find(|(_, v)| *v == s.white_balance)
                            .map(|(n, _)| n.to_string())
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
                        s.white_balance = if d >= 0 { list[0].1 } else { list[last - 1].1 };
                        return;
                    }
                    let i =
                        list.iter().position(|(_, v)| *v == s.white_balance).unwrap_or(0);
                    let j = cycle_idx(list.len(), i, d);
                    if j == last {
                        // Wrapped past the last mode back onto "As
                        // Shot"; the source follows the pseudo-entry.
                        s.wb_source = WhiteBalanceSource::AsShot;
                    } else {
                        s.white_balance = list[j].1;
                    }
                },
                reset: Some(wb_reset),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["WBColorTemp"],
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
                        let j = (i as i32 + d)
                            .clamp(0, WB_KELVIN_PRESETS.len() as i32 - 1)
                            as usize;
                        s.color_temperature = WB_KELVIN_PRESETS[j];
                    }
                    _ => s.color_temperature =
                        clamp(s.color_temperature + 100 * d, KELVIN_MIN, KELVIN_MAX),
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
                read_only: false,
            },
        ),
        (
            &["WBShift_RB"],
            Row {
                label: "WB shift R",
                render: |s, _caps| format!("{:+}", s.wb_shift_r),
                step: |s, d, _caps| s.wb_shift_r = clamp(s.wb_shift_r + d, -9, 9),
                reset: Some(field_reset!(wb_shift_r)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["WBShift_RB"],
            Row {
                label: "WB shift B",
                render: |s, _caps| format!("{:+}", s.wb_shift_b),
                step: |s, d, _caps| s.wb_shift_b = clamp(s.wb_shift_b + d, -9, 9),
                reset: Some(field_reset!(wb_shift_b)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["DynamicRange"],
            Row {
                label: "Dynamic range",
                render: |s, _caps| format!("{}", s.dynamic_range),
                step: |_s, _d, _caps| {},
                reset: None,
                typed: None,
                read_only: true,
            },
        ),
        (
            &["WideDynamicRange"],
            Row {
                label: "D-Range priority",
                render: |s, _caps| {
                    DR_PRIORITY
                        .iter()
                        .find(|(_, v)| *v == s.d_range_priority)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_else(|| "?".to_string())
                },
                step: |_s, _d, _caps| {},
                reset: None,
                typed: None,
                read_only: true,
            },
        ),
        (
            &["ExposureBias"],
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
                read_only: false,
            },
        ),
        (
            &["HighlightTone"],
            Row {
                label: "Highlight tone",
                render: |s, _caps| render_halves(s.highlight_tone),
                step: |s, d, caps| {
                    s.highlight_tone = step_tone(s.highlight_tone, d, caps, "HighlightTone")
                },
                reset: Some(field_reset!(highlight_tone)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["ShadowTone"],
            Row {
                label: "Shadow tone",
                render: |s, _caps| render_halves(s.shadow_tone),
                step: |s, d, caps| {
                    s.shadow_tone = step_tone(s.shadow_tone, d, caps, "ShadowTone")
                },
                reset: Some(field_reset!(shadow_tone)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["Color"],
            Row {
                label: "Color",
                render: |s, _caps| format!("{:+}", s.color),
                step: |s, d, _caps| s.color = clamp(s.color + d, -4, 4),
                reset: Some(field_reset!(color)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["Sharpness"],
            Row {
                label: "Sharpness",
                render: |s, _caps| format!("{:+}", s.sharpness),
                step: |s, d, _caps| s.sharpness = clamp(s.sharpness + d, -4, 4),
                reset: Some(field_reset!(sharpness)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["NoiseReduction"],
            Row {
                label: "Noise reduction",
                render: |s, _caps| format!("{:+}", s.noise_reduction),
                step: |s, d, _caps| s.noise_reduction = clamp(s.noise_reduction + d, -4, 4),
                reset: Some(field_reset!(noise_reduction)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["GrainEffect"],
            Row {
                label: "Grain effect",
                render: |s, caps| {
                    grain_list(caps)
                        .iter()
                        .find(|(_, v)| *v == s.grain)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_default()
                },
                step: |s, d, caps| {
                    let list = grain_list(caps);
                    let i = list.iter().position(|(_, v)| *v == s.grain).unwrap_or(0);
                    s.grain = list[cycle_idx(list.len(), i, d)].1;
                },
                reset: Some(field_reset!(grain)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["ChromeEffect"],
            Row {
                label: "Color chrome",
                render: |s, _caps| {
                    THREE_STEP
                        .iter()
                        .find(|(_, v)| *v == s.color_chrome)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_else(|| "?".to_string())
                },
                step: |s, d, _caps| {
                    let i =
                        THREE_STEP.iter().position(|(_, v)| *v == s.color_chrome).unwrap_or(0);
                    s.color_chrome = THREE_STEP[cycle_idx(3, i, d)].1;
                },
                reset: Some(field_reset!(color_chrome)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["ColorChromeBlue"],
            Row {
                label: "Color chrome blue",
                render: |s, _caps| {
                    THREE_STEP
                        .iter()
                        .find(|(_, v)| *v == s.color_chrome_blue)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_else(|| "?".to_string())
                },
                step: |s, d, _caps| {
                    let i = THREE_STEP
                        .iter()
                        .position(|(_, v)| *v == s.color_chrome_blue)
                        .unwrap_or(0);
                    s.color_chrome_blue = THREE_STEP[cycle_idx(3, i, d)].1;
                },
                reset: Some(field_reset!(color_chrome_blue)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["SmoothSkinEffect"],
            Row {
                label: "Smooth skin",
                render: |s, _caps| {
                    THREE_STEP
                        .iter()
                        .find(|(_, v)| *v == s.smooth_skin)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_else(|| "?".to_string())
                },
                step: |s, d, _caps| {
                    let i =
                        THREE_STEP.iter().position(|(_, v)| *v == s.smooth_skin).unwrap_or(0);
                    s.smooth_skin = THREE_STEP[cycle_idx(3, i, d)].1;
                },
                reset: Some(field_reset!(smooth_skin)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["PortraitEnhancer"],
            Row {
                label: "Portrait enhancer",
                render: |s, _caps| {
                    PORTRAIT
                        .iter()
                        .find(|(_, v)| *v == s.portrait_enhancer)
                        .map(|(n, _)| n.to_string())
                        .unwrap_or_else(|| "?".to_string())
                },
                step: |s, d, _caps| {
                    let i =
                        PORTRAIT.iter().position(|(_, v)| *v == s.portrait_enhancer).unwrap_or(0);
                    s.portrait_enhancer = PORTRAIT[cycle_idx(4, i, d)].1;
                },
                reset: Some(field_reset!(portrait_enhancer)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["Clarity"],
            Row {
                label: "Clarity",
                render: |s, _caps| format!("{:+}", s.clarity),
                step: |s, d, _caps| s.clarity = clamp(s.clarity + d, -5, 5),
                reset: Some(field_reset!(clarity)),
                typed: None,
                read_only: false,
            },
        ),
        (
            // The warm-cool axis: MonochromaticColor bodies (dial 18),
            // BlackImageTone bodies (the element's legacy name, dial
            // 9). No group carries both elements true.
            &["MonochromaticColor", "BlackImageTone"],
            Row {
                label: "Mono warm-cool",
                render: |s, _caps| format!("{:+}", s.mono_warm_cool),
                step: |s, d, caps| {
                    let hi = mono_dial_max(caps);
                    s.mono_warm_cool = clamp(s.mono_warm_cool + d, -hi, hi);
                },
                reset: Some(field_reset!(mono_warm_cool)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["MonochromaticColor"],
            Row {
                label: "Mono magenta-green",
                render: |s, _caps| format!("{:+}", s.mono_green_magenta),
                step: |s, d, _caps| {
                    s.mono_green_magenta = clamp(s.mono_green_magenta + d, -18, 18)
                },
                reset: Some(field_reset!(mono_green_magenta)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["LensModulationOpt"],
            Row {
                label: "Lens modulation",
                render: |s, _caps| if s.lens_modulation_on { "On" } else { "Off" }.to_string(),
                step: |_s, _d, _caps| {},
                reset: None,
                typed: None,
                read_only: true,
            },
        ),
        (
            &["ColorSpace"],
            Row {
                label: "Color space",
                render: |s, _caps| {
                    if s.color_space == ColorSpace::AdobeRgb { "Adobe RGB" } else { "sRGB" }
                        .to_string()
                },
                step: |s, _d, _caps| {
                    s.color_space =
                        if s.color_space == ColorSpace::AdobeRgb { ColorSpace::Srgb } else { ColorSpace::AdobeRgb }
                },
                reset: Some(field_reset!(color_space)),
                typed: None,
                read_only: false,
            },
        ),
        (
            &["DigitalTeleConv"],
            Row {
                label: "Teleconverter",
                render: |s, _caps| if s.digital_teleconv_on { "On" } else { "Off" }.to_string(),
                step: |_s, _d, _caps| {},
                reset: None,
                typed: None,
                read_only: true,
            },
        ),
    ]
}

/// The pane rows for one capability group: every row whose element the
/// group enables, in pane order. Without a group, all of them.
fn rows_for(caps: &Option<PropertyGroup>) -> Vec<Row> {
    all_rows()
        .into_iter()
        .filter(|(elements, _)| elements.iter().any(|e| offered(caps, e)))
        .map(|(_, row)| row)
        .collect()
}

impl SettingsUi {
    pub fn new() -> Self {
        let caps = None;
        Self { rows: rows_for(&caps), selected: 0, caps, prompt: None }
    }

    /// Apply the attached camera's capability group, or clear it.
    /// Rows the camera ignores are hidden, value lists follow its
    /// variants, and the cursor is clamped into the rebuilt row list:
    /// main.rs indexes rows[selected] on every key, so an index left
    /// past the end would panic.
    pub fn set_caps(&mut self, group: Option<PropertyGroup>) {
        self.caps = group;
        self.rows = rows_for(&self.caps);
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        // The prompt edits a row by index; after a rebuild the index
        // may point elsewhere, so an open prompt is cancelled.
        self.prompt = None;
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.rows.is_empty() {
            return;
        }
        let len = self.rows.len() as i32;
        self.selected = (self.selected as i32 + delta).rem_euclid(len) as usize;
    }

    pub fn step(&self, settings: &mut RawSettingsView, dir: i32) {
        let Some(row) = self.rows.get(self.selected) else { return };
        if row.read_only {
            return;
        }
        (row.step)(settings, dir, &self.caps);
    }

    pub fn activate(&self, settings: &mut RawSettingsView) {
        self.step(settings, 1);
    }

    /// Restore one row to its as-shot value.
    pub fn reset_field(&self, settings: &mut RawSettingsView, as_shot: &RawSettingsView) {
        if let Some(row) = self.rows.get(self.selected) {
            if row.read_only {
                return;
            }
            if let Some(reset) = row.reset {
                reset(settings, as_shot);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawst_link::settings::KELVIN_MAX;

    fn x_t5_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-T5_0200")
    }

    fn x_h1_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-H1_0100")
    }

    fn row<'a>(ui: &'a SettingsUi, label: &str) -> &'a Row {
        ui.rows.iter().find(|r| r.label == label).unwrap()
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
        assert_eq!(app.selected_raf().unwrap().file_name().unwrap(), "DSCF0002.RAF");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_caps_keeps_the_full_pane() {
        let ui = SettingsUi::new();
        assert_eq!(ui.rows.len(), 25);
        let mut ui = SettingsUi::new();
        ui.selected = 24;
        ui.set_caps(None);
        assert_eq!(ui.rows.len(), 25);
        assert_eq!(ui.selected, 24);
        assert_eq!(film_list(&ui.caps).len(), 20);
        assert_eq!(format_list(&ui.caps).len(), 4);
        assert_eq!(wb_list(&ui.caps).len(), 13);
        assert_eq!(grain_list(&ui.caps).len(), 5);
    }

    #[test]
    fn x_t5_keeps_all_rows_but_filters_value_lists() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        assert_eq!(ui.rows.len(), 24);
        // Std6 films, Ext2 formats, Std2 WB with both auto modes.
        assert_eq!(film_list(&ui.caps).len(), 20);
        assert_eq!(format_list(&ui.caps).len(), 4);
        assert_eq!(wb_list(&ui.caps).len(), 15);
        assert_eq!(grain_list(&ui.caps).len(), 5);
    }

    #[test]
    fn x_h1_hides_disabled_rows() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps());
        let labels: Vec<&str> = ui.rows.iter().map(|r| r.label).collect();
        for hidden in
            ["Output format", "Color chrome", "Color chrome blue", "Smooth skin", "Clarity"]
        {
            assert!(!labels.contains(&hidden), "{hidden} must be hidden on X-H1");
        }
        assert_eq!(labels.len(), 16);
        assert!(labels.contains(&"Highlight tone"));
        assert!(labels.contains(&"Grain effect"));
        assert!(labels.contains(&"D-Range priority"), "WideDynamicRange is true on X-H1");
        assert!(
            !labels.contains(&"Mono warm-cool"),
            "X-H1 carries neither mono element"
        );
        assert!(!labels.contains(&"Portrait enhancer"));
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
        ui.step(&mut s, 1);
        ui.step(&mut s, -1);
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
        let names: Vec<&str> = list.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"Auto White"));
        assert!(names.contains(&"Auto Ambience"));
        // The binary's Std2 order: the two auto modes lead.
        assert_eq!(names[0], "Auto White");
        assert_eq!(names[1], "Auto");
        assert_eq!(names[2], "Auto Ambience");
        assert_eq!(list.last().unwrap().0, "As Shot");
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
    fn d_range_priority_row_is_read_only() {
        // WideDynamicRange is true on both the X-T5 and the X-H1, but
        // the reference app renders this field read-only: a capture
        // decision, not a conversion knob. The pane shows the as-shot
        // value and refuses to step it.
        for caps in [x_t5_caps(), x_h1_caps()] {
            let mut ui = SettingsUi::new();
            ui.set_caps(caps);
            let dr_row = row(&ui, "D-Range priority");
            let mut s = RawSettingsView::default();
            assert_eq!(s.d_range_priority, DRangePriority::Off);
            (dr_row.step)(&mut s, 1, &ui.caps);
            assert_eq!(s.d_range_priority, DRangePriority::Off, "must not step");
            assert_eq!((dr_row.render)(&s, &ui.caps), "Off");
        }
    }

    #[test]
    fn read_only_rows_refuse_stepping() {
        // Dynamic range, D-Range priority, lens modulation, and
        // teleconverter are read-only in the reference app; the pane
        // keeps showing the as-shot value whatever the keypress.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let mut s = RawSettingsView {
            dynamic_range: 200,
            lens_modulation_on: true,
            digital_teleconv_on: true,
            ..Default::default()
        };
        for label in ["Dynamic range", "D-Range priority", "Lens modulation", "Teleconverter"] {
            let r = row(&ui, label);
            let before = (r.render)(&s, &ui.caps);
            (r.step)(&mut s, 1, &ui.caps);
            assert_eq!((r.render)(&s, &ui.caps), before, "{label} must not change");
        }
        assert_eq!(s.dynamic_range, 200);
        assert!(s.lens_modulation_on);
        assert!(s.digital_teleconv_on);
        assert_eq!(s.d_range_priority, DRangePriority::Off);
    }

    #[test]
    fn portrait_enhancer_only_on_new_bodies() {
        // The XML carries PortraitEnhancer true only on the X-M5 and
        // X-T30III groups; older bodies do not see the row.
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
            assert!(
                !ui.rows.iter().any(|r| r.label == "Portrait enhancer"),
                "row must be hidden without the element"
            );
        }
    }

    #[test]
    fn mono_warm_cool_clamps_by_era() {
        // MonochromaticColor-era bodies clamp at +-18; BlackImageTone
        // (the element's legacy name) bodies at +-9.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let wc_row = row(&ui, "Mono warm-cool");
        let mut s = RawSettingsView { mono_warm_cool: 18, ..Default::default() };
        (wc_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.mono_warm_cool, 18, "Std-era clamp is 18");
        s.mono_warm_cool = -18;
        (wc_row.step)(&mut s, -1, &ui.caps);
        assert_eq!(s.mono_warm_cool, -18);
        assert_eq!((wc_row.render)(&s, &ui.caps), "-18");

        ui.set_caps(x_t3_caps());
        let wc_row = row(&ui, "Mono warm-cool");
        let mut s = RawSettingsView { mono_warm_cool: 9, ..Default::default() };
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
        // no magenta-green row.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let mg_row = row(&ui, "Mono magenta-green");
        let mut s = RawSettingsView { mono_green_magenta: 18, ..Default::default() };
        (mg_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.mono_green_magenta, 18);
        assert_eq!((mg_row.render)(&s, &ui.caps), "+18");

        ui.set_caps(x_t3_caps());
        assert!(
            !ui.rows.iter().any(|r| r.label == "Mono magenta-green"),
            "BlackImageTone bodies have no magenta-green axis"
        );
    }

    #[test]
    fn teleconverter_row_is_read_only_and_gated() {
        // DigitalTeleConv renders the as-shot crop state; the
        // reference app marks it read-only, so stepping is a no-op.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let tc_row = row(&ui, "Teleconverter");
        let mut s = RawSettingsView::default();
        assert!(!s.digital_teleconv_on);
        (tc_row.step)(&mut s, 1, &ui.caps);
        assert!(!s.digital_teleconv_on, "must not toggle");
        assert_eq!((tc_row.render)(&s, &ui.caps), "Off");
        s.digital_teleconv_on = true;
        assert_eq!((tc_row.render)(&s, &ui.caps), "On");

        // Absent where the XML lacks the element.
        ui.set_caps(x_h1_caps());
        assert!(!ui.rows.iter().any(|r| r.label == "Teleconverter"));
    }

    #[test]
    fn warm_cool_off_grid_as_shot_renders_untruncated() {
        // The view carries dial units (the 1/10 of the wire cell), so
        // an as-shot +7 renders untruncated, unlike the tone cells'
        // old truncated storage.
        let ui = SettingsUi::new();
        let wc_row = row(&ui, "Mono warm-cool");
        let s = RawSettingsView { mono_warm_cool: 7, ..Default::default() };
        assert_eq!((wc_row.render)(&s, &ui.caps), "+7");
    }

    #[test]
    #[test]
    fn wb_std1_list_is_the_pane_list_unchanged() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps());
        assert_eq!(wb_list(&ui.caps), WB.to_vec());
    }

    #[test]
    fn film_cannot_cycle_past_the_variant_on_x_h1() {
        let mut ui = SettingsUi::new();
        ui.set_caps(x_h1_caps()); // FilmSimulation Std2: Eterna is the last
        let film_row = row(&ui, "Film simulation");
        let mut s = RawSettingsView { film_simulation: FilmSimulation::Eterna, ..Default::default() };
        (film_row.step)(&mut s, 1, &ui.caps);
        assert_eq!(s.film_simulation, FilmSimulation::Provia, "must wrap at Eterna");
        for _ in 0..film_list(&ui.caps).len() * 2 {
            (film_row.step)(&mut s, 1, &ui.caps);
            assert!(s.film_simulation.wire() <= 16);
        }
    }

    #[test]
    fn film_filter_is_by_code_not_position() {
        // An arbitrarily ordered array filtered to Std2 (max code 16)
        // keeps exactly the Std2 codes, not a positional prefix.
        let shuffled: [(&str, FilmSimulation); 20] = [
            ("Reala", FilmSimulation::RealaAce),            // 20
            ("Provia", FilmSimulation::Provia),              // 1
            ("Nostalgic", FilmSimulation::NostalgicNegative), // 19
            ("Velvia", FilmSimulation::Velvia),               // 2
            ("Bleach", FilmSimulation::EternaBleachBypass),  // 18
            ("Astia", FilmSimulation::Astia),                // 3
            ("Classic Neg", FilmSimulation::ClassicNegative), // 17
            ("Eterna", FilmSimulation::Eterna),              // 16
            ("Acros", FilmSimulation::Acros),                // 12
            ("Sepia", FilmSimulation::Sepia),                // 10
            ("Monochrome", FilmSimulation::Monochrome),      // 6
            ("Mono R", FilmSimulation::MonochromeR),         // 8
            ("Acros G", FilmSimulation::AcrosG),             // 15
            ("Neg. Hi", FilmSimulation::ProNegHi),           // 4
            ("Mono G", FilmSimulation::MonochromeG),          // 9
            ("Classic Chrome", FilmSimulation::ClassicChrome), // 11
            ("Mono Ye", FilmSimulation::MonochromeYe),        // 7
            ("Neg. Std", FilmSimulation::ProNegStd),          // 5
            ("Acros R", FilmSimulation::AcrosR),              // 14
            ("Acros Ye", FilmSimulation::AcrosYe),            // 13
        ];
        let codes: Vec<i32> =
            films_offered(&shuffled, 16).iter().map(|(_, v)| v.wire()).collect();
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
        let mut s = RawSettingsView { color_temperature: 5550, ..Default::default() };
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
        let mut s = RawSettingsView { color_temperature: 5555, ..Default::default() };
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
        assert_eq!(exposure_grid(&ui.caps), EXPOSURE_BIAS_STEPS_MILLI_EV.to_vec());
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
        assert_eq!(s.exposure_bias_milli_ev, -2000, "clamped at the range floor");
    }

    #[test]
    fn typed_kelvin_clamps_and_snaps_per_variant() {
        // Std2: clamped to range and snapped to the 10 K grid.
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let kelvin = row(&ui, "Color temperature");
        let typed = kelvin.typed.expect("kelvin row takes typed input");
        let s = RawSettingsView { color_temperature: 5500, ..Default::default() };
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
        let mut ui = SettingsUi::new();
        ui.set_caps(x_t5_caps());
        let kelvin = ui.rows.iter().position(|r| r.label == "Color temperature").unwrap();
        ui.selected = kelvin;
        let s = RawSettingsView { color_temperature: 5500, ..Default::default() };
        assert!(ui.open_prompt(&s));
        let prompt = ui.prompt.as_ref().unwrap();
        assert_eq!(prompt.row, kelvin);
        assert_eq!(prompt.text, "5500");
        let prompt = ui.prompt.as_mut().unwrap();
        prompt.push('0');
        prompt.backspace();
        prompt.backspace();
        prompt.push('3');
        let mut s = s;
        ui.apply_prompt(&mut s).unwrap();
        // "5503" on a Std2 body snaps to the 10 K grid.
        assert_eq!(s.color_temperature, 5500);
        assert!(ui.prompt.is_none());
        // Apply with unparsable text reports the text and keeps the
        // value untouched.
        assert!(ui.open_prompt(&s));
        let prompt = ui.prompt.as_mut().unwrap();
        for _ in 0..5 {
            prompt.backspace();
        }
        prompt.push('x');
        let before = s.color_temperature;
        let err = ui.apply_prompt(&mut s).unwrap_err();
        assert_eq!(err, "x");
        assert_eq!(s.color_temperature, before);
        assert!(ui.prompt.is_none(), "a failed apply still closes the prompt");
        // Rows without a number form do not open a prompt.
        ui.selected = ui.rows.iter().position(|r| r.label == "Film simulation").unwrap();
        assert!(!ui.open_prompt(&s));
        assert!(ui.prompt.is_none());
        // A caps change cancels an open prompt.
        ui.selected = kelvin;
        assert!(ui.open_prompt(&s));
        assert!(ui.prompt.is_some());
        ui.set_caps(x_h1_caps());
        assert!(ui.prompt.is_none());
    }
}
