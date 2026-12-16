//! Camera settings: the single data model every client (a TUI, a GUI,
//! a probe) reads instead of reinventing it. This file is the field
//! registry, the master concern: one entry per field a settings UI
//! shows, binding a vocabulary value (`values`) to the question "what
//! does this body accept" (`caps`), plus the snap that moves an
//! off-vocabulary value onto the attached body's lists and grids.
//! The client's mode machine decides when a field is editable; this
//! module says what the field is and how its value moves.
//!
//! Boundaries of the sibling concerns, each in its own file:
//! - `values`: the wire vocabulary — one enum per profile cell with
//!   its wire codes and menu labels, the cycle-order constants, the
//!   Kelvin bounds, `RecipeMeta`. A wire code lives there and
//!   nowhere else.
//! - `caps`: which values a body offers — the capability table
//!   (ConversionCaps.xml) keyed by the tether condition code, its
//!   vocabulary-only questions (element offered?, variant label?,
//!   camera/sensor pairs). Capability data lives there and nowhere
//!   else.
//! - `tokens`: the storage spelling — one bidirectional mapping
//!   between each value and the canonical uppercase token the recipe
//!   database stores. A token lives there and nowhere else.
//!
//! Overlap rules: each representation exists in exactly one file —
//! wire code (`values`), capability fact (`caps`), per-field behavior
//! (here), storage token (`tokens`). `RawSettingsView` lives in
//! `profile` because it is the typed shape of the 0xD185 blob, not a
//! choice vocabulary; the registry reads and writes its cells but
//! does not declare them. Two cross-concern tables live here because
//! their semantics belong beside the fields they constrain: the
//! fine-Kelvin model list (`kelvin_for_model`, keyed by USB product
//! name, the no-caps answer to "what does this body honor") and the
//! exposure-bias render grid
//! (`EXPOSURE_BIAS_STEPS_MILLI_EV` + validator), which
//! `profile::apply_settings` consumes from here as the single
//! source. The one-completeness rule: every per-field fact in the
//! crate (list, grid, gate, variant filter, snap target, label) is
//! declared in this file exactly once.

pub mod caps;
pub mod tokens;
pub mod values;

pub use caps::{cameras, caps_for, sensor_of, sensors, Element, PropertyGroup};
pub use values::{
    ColorSpace, DRangePriority, Effect, FilmSimulation, Grain, OutputFormat, PortraitEnhancer,
    RecipeMeta, WhiteBalance, DRANGE_PRIORITIES, EFFECTS, FILM_SIMULATIONS, GRAIN_EFFECTS,
    KELVIN_MAX, KELVIN_MIN, OUTPUT_FORMATS, PORTRAIT_ENHANCERS, WB_KELVIN_PRESETS, WHITE_BALANCES,
};

use crate::profile::RawSettingsView;
use crate::WhiteBalanceSource;

/// The dynamic-range cell's possible values, in wire units: 100, 200,
/// and 400 (%). A UI steps through these; the cell is a shot setting
/// a UI displays and edits but the conversion flow never sends.
pub const DR_STEPS: [i32; 3] = [100, 200, 400];

/// The exposure-bias cell's legal values, in milli-EV: the 1/3-EV grid
/// up to the -2..+3 EV range, measured on hardware (probe-out/expo,
/// 2025): on-grid values render at their face value, off-grid values
/// are accepted on the wire but silently ignored at render time.
pub const EXPOSURE_BIAS_STEPS_MILLI_EV: [i32; 16] = [
    -2000, -1667, -1333, -1000, -667, -333, 0, 333, 667, 1000, 1333, 1667, 2000, 2333, 2667, 3000,
];

/// Validate an exposure-bias request against the render grid: the
/// value is either written as-is or rejected, never silently ignored
/// by the camera as an off-grid request would be.
pub fn exposure_bias_for_wire(milli_ev: i32) -> Result<i32, crate::Error> {
    if EXPOSURE_BIAS_STEPS_MILLI_EV.contains(&milli_ev) {
        Ok(milli_ev)
    } else {
        Err(crate::Error::UnsupportedValue {
            field: "exposure_bias_milli_ev",
            value: milli_ev as i64,
        })
    }
}

/// Camera models whose Temperature white balance accepts any value in
/// range in 10 K steps; every other model (and an unknown one) gets the
/// presets, which all bodies honor. GFX100 is firmware-dependent
/// (free-Kelvin from firmware 3) and lands here anyway: a firmware 1/2
/// body without capability data gets 10 K rounding instead of preset
/// snapping. Normalized form: uppercase, hyphens and spaces removed
/// ("X-T30 II" and "XT30II" are the same model).
const ANY_KELVIN_MODELS: [&str; 22] = [
    "GFX100",
    "GFX100II",
    "GFX100RF",
    "GFX100S",
    "GFX100SII",
    "GFX50SII",
    "XE4",
    "XE5",
    "XH2",
    "XH2S",
    "XM5",
    "XPRO3",
    "XS10",
    "XS20",
    "XT30II",
    "XT30III",
    "XT4",
    "XT5",
    "XT50",
    "XT6",
    "X100V",
    "X100VI",
];

/// Kelvin value the named body actually honors for a requested one:
/// fine-10K-step models round to the nearest 10; all others snap to
/// the nearest preset. Unknown models get the presets, which every
/// body honors. The model is the camera's USB product string.
pub fn kelvin_for_model(value: i32, model: &str) -> i32 {
    let value = value.clamp(KELVIN_MIN, KELVIN_MAX);
    let normalized = model.to_uppercase().replace(['-', ' '], "");
    if ANY_KELVIN_MODELS.contains(&normalized.as_str()) {
        return (value + 5) / 10 * 10;
    }
    WB_KELVIN_PRESETS
        .iter()
        .copied()
        .min_by_key(|p| (p - value).abs())
        .unwrap_or(KELVIN_MIN)
}

/// What kind of pane row a field is, the one input to the mode rules
/// in app.rs: Metadata = Title/Sensor/Camera (recipe identity, no
/// wire cell), Output = the TUI-only conversion knob, Categoric = a
/// named-value choice the wire carries, Numeric = a number on a
/// body-dependent grid, NeverWired = shot-decision cells this
/// software never writes to the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldClass {
    Metadata,
    Output,
    Categoric,
    Numeric,
    NeverWired,
}

/// Which RecipeMeta field a metadata row shows, when it is one: the
/// Title/Sensor/Camera rows render from the metadata store, not from
/// the settings view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaField {
    Title,
    Sensor,
    Camera,
}

/// Whether a row's capability elements must all be offered by the
/// attached body, or at least one. Every row is All ("the row needs
/// each element"); the mono warm-cool dial is Any, because its
/// element was renamed between generations (MonochromaticColor on
/// newer bodies, the legacy BlackImageTone on older ones) and no
/// group carries both.
#[derive(Clone, Copy)]
pub enum Gate {
    All,
    Any,
}

// ===============================
// Capability helpers
// ===============================

/// Whether a scope's group offers one capability element. No scope
/// (detached, unknown body, or a Free submode) offers everything.
pub fn offered(caps: &Option<PropertyGroup>, element: &str) -> bool {
    match caps {
        None => true,
        Some(group) => group_offers(group, element),
    }
}

/// Whether one group offers one capability element.
pub fn group_offers(group: &PropertyGroup, element: &str) -> bool {
    !matches!(group.get(element), Element::AbsentOrFalse)
}

/// The variant label of an element when the scope's group gives it one.
pub fn variant<'a>(caps: &'a Option<PropertyGroup>, element: &str) -> Option<&'a str> {
    caps.as_ref()?.variant(element)
}

/// The warm-cool dial limit of the attached body: 18 on
/// MonochromaticColor bodies, 9 on BlackImageTone ones (the same
/// axis under its legacy element name). Without a group the wider
/// limit; the camera drops what it does not honor.
pub fn mono_dial_max(caps: &Option<PropertyGroup>) -> i32 {
    if offered(caps, "MonochromaticColor") {
        18
    } else if offered(caps, "BlackImageTone") {
        9
    } else {
        18
    }
}

/// Wire codes of each FilmSimulation variant, ascending, from the
/// XRFC tables (CAPS-PLAN.md, "FilmSimulation"). Std1 spans the 15
/// classic codes, Std2 through Std6 each add one film, Std7 adds
/// FORTE CHROME (21) and drops Sepia (10).
const FILM_VARIANT_CODES: &[(&str, &[i32])] = &[
    ("Std1", &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]),
    (
        "Std2",
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
    ),
    (
        "Std3",
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
    ),
    (
        "Std4",
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18],
    ),
    (
        "Std5",
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19],
    ),
    (
        "Std6",
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
    ),
    (
        "Std7",
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21],
    ),
];

/// The wire codes of one FilmSimulation variant.
pub fn film_codes(variant: &str) -> Option<&'static [i32]> {
    FILM_VARIANT_CODES
        .iter()
        .find(|(label, _)| *label == variant)
        .map(|(_, codes)| *codes)
}

/// The entries of `all` whose wire code is in `codes`, order kept.
/// Filtered by code, never by position, so a reorder of the menu
/// cannot change which sims are offered.
pub fn films_offered(all: &[FilmSimulation], codes: &[i32]) -> Vec<FilmSimulation> {
    all.iter()
        .filter(|v| codes.contains(&v.wire()))
        .copied()
        .collect()
}

/// Film entries the camera's variant offers; the full list without a
/// variant or without capability data.
pub fn film_list(caps: &Option<PropertyGroup>) -> Vec<FilmSimulation> {
    match variant(caps, "FilmSimulation").and_then(film_codes) {
        Some(codes) => films_offered(&FILM_SIMULATIONS, codes),
        None => FILM_SIMULATIONS.to_vec(),
    }
}

/// WB modes the camera's variant offers, plus the trailing As Shot
/// pseudo-entry. Std2 bodies lead with the two auto modes, matching
/// the binary's Std2 list order.
pub fn wb_list(caps: &Option<PropertyGroup>) -> Vec<WhiteBalance> {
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
pub fn format_list(caps: &Option<PropertyGroup>) -> Vec<OutputFormat> {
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
pub fn grain_list(caps: &Option<PropertyGroup>) -> Vec<Grain> {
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
pub fn kelvin_preset_index(value: i32) -> usize {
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

/// Parse a range token: "M2P3" is minus 2 to plus 3 EV.
pub fn range_stops(token: &str) -> Option<(i32, i32)> {
    let p = token.find('P')?;
    if !token.starts_with('M') {
        return None;
    }
    Some((token[1..p].parse().ok()?, token[p + 1..].parse().ok()?))
}

/// The exposure-bias grid the group's range token declares. The token
/// ("M2P3") is in stops; the pane's grid is the same range at 1/3-EV
/// steps in milli-EV. Without a group, or for an unparsable token, the
/// library's measured table is the grid.
pub fn exposure_grid(caps: &Option<PropertyGroup>) -> Vec<i32> {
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

/// Exposure compensation as a photographer reads it: whole stops plus
/// thirds, from the wire value in milli-EV. Every legal table entry is
/// an exact multiple of 1/3 EV, so the split is integer thirds.
pub fn render_ev_thirds(milli_ev: i32) -> String {
    let thirds = (milli_ev as f64 / (1000.0 / 3.0)).round() as i32;
    let sign = if thirds < 0 {
        '-'
    } else if thirds == 0 {
        return "0".into();
    } else {
        '+'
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
pub fn render_halves(wire: i32) -> String {
    let sign = if wire < 0 { '-' } else { '+' };
    let mag = wire.abs();
    if mag % 10 == 0 {
        format!("{sign}{}", mag / 10)
    } else {
        format!("{sign}{}.5", mag / 10)
    }
}

pub fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.clamp(lo, hi)
}

/// Cycle an index through an ordered list, wrapping at the ends.
pub fn cycle_idx(len: usize, idx: usize, dir: i32) -> usize {
    (idx as i32 + dir).rem_euclid(len as i32) as usize
}

/// Step a string choice through its list: the next or previous
/// entry, wrapping. A current value not on the list (empty, or
/// carried from a hand-typed save) starts from the first entry. An
/// empty list refuses to move. The metadata Sensor/Camera rows step
/// through this.
pub fn stepped_choice(current: &str, list: &[String], dir: i32) -> String {
    if list.is_empty() {
        return current.to_string();
    }
    let idx = list.iter().position(|v| v == current).unwrap_or(0);
    list[cycle_idx(list.len(), idx, dir)].clone()
}

// ===============================
// Value traits
// ===============================

/// A choice between named values carried by one RawSettingsView cell.
/// Implemented by the wire enums themselves, and by small newtypes
/// for cells that share an enum (the three Effect cells), so the
/// label, the full vocabulary, and the body's scoped list live beside
/// the wire encoding instead of in UI closures. `Self` is the cell's
/// handle; `Value` is the shared value type behind it (the enum
/// itself for whole-cell rows).
pub trait CategoricValue: Copy + PartialEq + 'static {
    /// The shared value type behind this cell.
    type Value: Copy + PartialEq;
    /// The capability elements the row is gated on.
    const ELEMENTS: &'static [&'static str];
    /// Read the current value from the view.
    fn get(view: &RawSettingsView) -> Self;
    /// Write the value into the view.
    fn set_value(view: &mut RawSettingsView, v: Self);
    /// Menu label of one value.
    fn label_of(self) -> String {
        Self::value_label(Self::as_value(self))
    }
    /// Menu label of the shared value type.
    fn value_label(v: Self::Value) -> String;
    /// The cell handle for a shared value.
    fn as_value(self) -> Self::Value;
    /// The full vocabulary (a paper recipe may state any of these).
    fn full_list() -> Vec<Self>;
    /// The vocabulary the scope's group offers; the default is the
    /// full list, for cells whose choice set no variant ever trims
    /// (and for a scope of None: detached, unknown body, Free
    /// submode).
    fn caps_list(caps: &Option<PropertyGroup>) -> Vec<Self> {
        match caps {
            None => Self::full_list(),
            Some(_) => Self::scoped_list(caps),
        }
    }
    /// The variant filter; called only with a scope present.
    fn scoped_list(_caps: &Option<PropertyGroup>) -> Vec<Self> {
        Self::full_list()
    }
}

/// A number on a body-dependent grid.
pub trait NumericValue: Copy + 'static {
    /// The capability elements the row is gated on.
    const ELEMENTS: &'static [&'static str];
    /// The gate kind across those elements (the warm-cool dial is the
    /// one Any row: its element was renamed between generations).
    const GATE_ANY: bool = false;
    /// Read the current value from the view.
    fn get(view: &RawSettingsView) -> i32;
    /// Write the value into the view.
    fn set(view: &mut RawSettingsView, v: i32);
    /// The permitted values for this scope, ascending. The snap and
    /// the typed input read it; the step keeps its own per-field
    /// arithmetic where the camera's own stepping is coarser than
    /// the grid.
    fn permitted(caps: &Option<PropertyGroup>) -> Vec<i32>;
    /// Move the value one step in `dir` under the scope's rules.
    fn step_value(cur: i32, dir: i32, caps: &Option<PropertyGroup>) -> i32;
    /// Render the value for the pane.
    fn render(v: i32) -> String;
    /// Hooks for the typed-number prompt, when the row takes one.
    fn typed() -> Option<TypedHooks> {
        None
    }
}

/// Categoric snap: the first entry of the scope's list when the
/// current value is not on it.
fn categoric_snap<V: CategoricValue>(
    view: &mut RawSettingsView,
    group: &PropertyGroup,
) -> bool {
    let scope = Some(group.clone());
    let current = V::get(view);
    let list = V::caps_list(&scope);
    if list.is_empty() || list.contains(&current) {
        return false;
    }
    V::set_value(view, list[0]);
    true
}

/// The permitted value nearest `v`, halves rounding toward the
/// higher value (5555 K lands on 5560, not 5550).
fn nearest_half_up(grid: &[i32], v: i32) -> i32 {
    grid.iter()
        .copied()
        .min_by_key(|p| ((*p - v).abs(), -*p))
        .unwrap_or(v)
}

/// Numeric snap: the nearest permitted value.
fn numeric_snap<V: NumericValue>(view: &mut RawSettingsView, group: &PropertyGroup) -> bool {
    let scope = Some(group.clone());
    let current = V::get(view);
    let grid = V::permitted(&scope);
    if grid.is_empty() || grid.contains(&current) {
        return false;
    }
    V::set(view, nearest_half_up(&grid, current));
    true
}

// ===============================
// Row hooks
// ===============================

/// Typed input for a row: how the `/` prompt prefills from the current
/// value, and how a typed number lands on the row's grid.
#[derive(Clone, Copy)]
pub struct TypedHooks {
    /// Plain-number form of the current value, for the prefill.
    pub current: fn(&RawSettingsView) -> String,
    /// Parse-and-clamp the typed number into the settings.
    pub apply: fn(&mut RawSettingsView, i32, &Option<PropertyGroup>),
}

/// The `/` filter's hooks on a row with a fixed choice list: how the
/// current value labels itself, the list itself, and how a picked
/// label lands. All three read the mode's scope (the capability group
/// in Camera and Storage's Caps submode, None for the full lists in
/// Free).
#[derive(Clone, Copy)]
pub struct ChoiceHooks {
    pub current: fn(&RawSettingsView, &RecipeMeta, &Option<PropertyGroup>) -> String,
    pub values: fn(&Option<PropertyGroup>) -> Vec<String>,
    pub set: fn(&mut RawSettingsView, &mut RecipeMeta, &str, &Option<PropertyGroup>),
}

// ===============================
// The field trait
// ===============================

/// One editable row in the settings pane. The mode machine reads
/// `class`, the capability gate, and `meta_field`; the pane draws with
/// `render` and `label`, and edits with `step`, `typed`, `choices`,
/// `reset`, and `snap`. Every settings value list and grid behind
/// these hooks is declared in this module.
pub trait SettingField {
    /// The pane label, stable for the marks and the tests.
    fn label(&self) -> &'static str;
    /// What kind of row this is; the one input to the mode rules.
    fn class(&self) -> FieldClass;
    /// The capability elements gating the row.
    fn elements(&self) -> &'static [&'static str];
    /// The gate kind across those elements.
    fn gate(&self) -> Gate {
        Gate::All
    }
    /// Whether the attached group lets this row through: the one caps
    /// refusal rule for editability, snapping, and sending.
    fn caps_gate(&self, group: &PropertyGroup) -> bool {
        let elements = self.elements();
        if elements.is_empty() {
            return true;
        }
        match self.gate() {
            Gate::All => elements.iter().all(|e| group_offers(group, e)),
            Gate::Any => elements.iter().any(|e| group_offers(group, e)),
        }
    }
    /// Render the current value for the pane; metadata rows render
    /// empty and the pane reads the metadata store instead
    /// (`meta_field`).
    fn render(&self, view: &RawSettingsView, caps: &Option<PropertyGroup>) -> String;
    /// Step the value within the permitted list or grid.
    fn step(&self, view: &mut RawSettingsView, dir: i32, caps: &Option<PropertyGroup>);
    /// Restore the field from a baseline view (the `r`/`R` resets and
    /// the send's refusals).
    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView);
    /// Hooks for the `/` typed-number prompt, when the row takes one.
    fn typed(&self) -> Option<TypedHooks> {
        None
    }
    /// Hooks for the `/` filter over the choice list, when the row has
    /// one.
    fn choices(&self) -> Option<ChoiceHooks> {
        None
    }
    /// Some on the Title/Sensor/Camera rows.
    fn meta_field(&self) -> Option<MetaField> {
        None
    }
    /// The snap: move the current value onto the attached body's
    /// vocabulary (the first list entry for a categoric row, the
    /// nearest permitted value for a numeric row) and report whether
    /// the value moved. The caller skips rows the body refuses, and
    /// rows whose class never snaps (metadata, output, never-wired).
    fn snap(&self, view: &mut RawSettingsView, group: &PropertyGroup) -> bool;
}

/// Whether the group offers every (or any) element the field gates on;
/// the shared helper for the app's editability and send rules.
pub fn field_offered(field: &dyn SettingField, caps: &Option<PropertyGroup>) -> bool {
    match caps {
        None => true,
        Some(group) => field.caps_gate(group),
    }
}

// ===============================
// Categoric value impls
// ===============================

impl CategoricValue for FilmSimulation {
    type Value = FilmSimulation;
    const ELEMENTS: &'static [&'static str] = &["FilmSimulation"];

    fn get(view: &RawSettingsView) -> Self {
        view.film_simulation
    }

    fn set_value(view: &mut RawSettingsView, v: Self) {
        view.film_simulation = v;
    }

    fn value_label(v: Self::Value) -> String {
        FilmSimulation::label(v).to_string()
    }

    fn as_value(self) -> Self::Value {
        self
    }

    fn full_list() -> Vec<Self> {
        FILM_SIMULATIONS.to_vec()
    }

    fn scoped_list(caps: &Option<PropertyGroup>) -> Vec<Self> {
        film_list(caps)
    }
}

/// The color-chrome cell: one of three cells sharing the Effect enum,
/// so it is a newtype over Effect rather than the enum itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ColorChromeCell(Effect);

/// The color-chrome-blue cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ColorChromeBlueCell(Effect);

/// The smooth-skin cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SmoothSkinCell(Effect);

macro_rules! effect_cell {
    ($t:ident, $field:ident, $element:literal) => {
        impl CategoricValue for $t {
            type Value = Effect;
            const ELEMENTS: &'static [&'static str] = &[$element];

            fn get(view: &RawSettingsView) -> Self {
                Self(view.$field)
            }

            fn set_value(view: &mut RawSettingsView, v: Self) {
                view.$field = v.0;
            }

            fn value_label(v: Self::Value) -> String {
                Effect::label(v).to_string()
            }

            fn as_value(self) -> Self::Value {
                self.0
            }

            fn full_list() -> Vec<Self> {
                EFFECTS.iter().map(|e| Self(*e)).collect()
            }

            fn scoped_list(_caps: &Option<PropertyGroup>) -> Vec<Self> {
                // Offered elements always carry the full Off/Weak/
                // Strong set; no variant ever trims it.
                Self::full_list()
            }
        }
    };
}

effect_cell!(ColorChromeCell, color_chrome, "ChromeEffect");
effect_cell!(ColorChromeBlueCell, color_chrome_blue, "ColorChromeBlue");
effect_cell!(SmoothSkinCell, smooth_skin, "SmoothSkinEffect");

impl CategoricValue for PortraitEnhancer {
    type Value = PortraitEnhancer;
    const ELEMENTS: &'static [&'static str] = &["PortraitEnhancer"];

    fn get(view: &RawSettingsView) -> Self {
        view.portrait_enhancer
    }

    fn set_value(view: &mut RawSettingsView, v: Self) {
        view.portrait_enhancer = v;
    }

    fn value_label(v: Self::Value) -> String {
        PortraitEnhancer::label(v).to_string()
    }

    fn as_value(self) -> Self::Value {
        self
    }

    fn full_list() -> Vec<Self> {
        PORTRAIT_ENHANCERS.to_vec()
    }

    fn scoped_list(_caps: &Option<PropertyGroup>) -> Vec<Self> {
        // Offered elements always carry the full Off..Hard set.
        PORTRAIT_ENHANCERS.to_vec()
    }
}

impl CategoricValue for ColorSpace {
    type Value = ColorSpace;
    const ELEMENTS: &'static [&'static str] = &[];

    fn get(view: &RawSettingsView) -> Self {
        view.color_space
    }

    fn set_value(view: &mut RawSettingsView, v: Self) {
        view.color_space = v;
    }

    fn value_label(v: Self::Value) -> String {
        ColorSpace::label(v).to_string()
    }

    fn as_value(self) -> Self::Value {
        self
    }

    fn full_list() -> Vec<Self> {
        vec![ColorSpace::Srgb, ColorSpace::AdobeRgb]
    }
}

// ===============================
// Numeric value impls
// ===============================

/// Color temperature (the Kelvin cell): a 10 K grid on fine-Kelvin
/// bodies, the 31-preset ladder on preset-only bodies, and 100 K
/// sight-unseen steps with no scope.
#[derive(Clone, Copy)]
struct Kelvin;

#[derive(Clone, Copy)]
struct WbShiftR;
#[derive(Clone, Copy)]
struct WbShiftB;
#[derive(Clone, Copy)]
struct ExposureBias;
#[derive(Clone, Copy)]
struct HighlightTone;
#[derive(Clone, Copy)]
struct ShadowTone;
#[derive(Clone, Copy)]
struct ColorAmount;
#[derive(Clone, Copy)]
struct SharpnessAmount;
#[derive(Clone, Copy)]
struct NoiseReductionAmount;
#[derive(Clone, Copy)]
struct ClarityAmount;
#[derive(Clone, Copy)]
struct MonoWarmCool;
#[derive(Clone, Copy)]
struct MonoGreenMagenta;

impl NumericValue for Kelvin {
    const ELEMENTS: &'static [&'static str] = &["WBColorTemp"];

    fn get(view: &RawSettingsView) -> i32 {
        view.color_temperature
    }

    fn set(view: &mut RawSettingsView, v: i32) {
        view.color_temperature = v;
    }

    fn permitted(caps: &Option<PropertyGroup>) -> Vec<i32> {
        match variant(caps, "WBColorTemp") {
            Some("Std2") => (KELVIN_MIN..=KELVIN_MAX).step_by(10).collect(),
            Some("Std1") => WB_KELVIN_PRESETS.to_vec(),
            _ => (KELVIN_MIN..=KELVIN_MAX).step_by(100).collect(),
        }
    }

    fn step_value(cur: i32, dir: i32, caps: &Option<PropertyGroup>) -> i32 {
        match variant(caps, "WBColorTemp") {
            // Fine-Kelvin bodies step 10 K across the range. An
            // off-grid as-shot value first moves to the adjacent
            // grid point in the stepped direction (ceil stepping up,
            // floor stepping down), so the pane only ever shows a
            // value the camera honors.
            Some("Std2") => {
                let target = if cur % 10 == 0 {
                    cur + 10 * dir
                } else if dir >= 0 {
                    (cur + 9) / 10 * 10
                } else {
                    cur / 10 * 10
                };
                clamp(target, KELVIN_MIN, KELVIN_MAX)
            }
            // Preset-only bodies step the 31-preset ladder.
            Some("Std1") => {
                let i = kelvin_preset_index(cur);
                let j = (i as i32 + dir).clamp(0, WB_KELVIN_PRESETS.len() as i32 - 1) as usize;
                WB_KELVIN_PRESETS[j]
            }
            _ => clamp(cur + 100 * dir, KELVIN_MIN, KELVIN_MAX),
        }
    }

    fn render(v: i32) -> String {
        format!("{} K", v)
    }

    fn typed() -> Option<TypedHooks> {
        Some(TypedHooks {
            current: |s| s.color_temperature.to_string(),
            // A typed value lands on what the body honors, the same
            // way stepping does: clamped to the range, snapped to the
            // 10 K grid on fine-Kelvin bodies, snapped to the nearest
            // preset on preset bodies.
            apply: |s, value, caps| {
                let v = value.clamp(KELVIN_MIN, KELVIN_MAX);
                s.color_temperature = match variant(caps, "WBColorTemp") {
                    Some("Std2") => (v + 5) / 10 * 10,
                    Some("Std1") => WB_KELVIN_PRESETS[kelvin_preset_index(v)],
                    _ => v,
                };
            },
        })
    }
}

macro_rules! shift_field {
    ($t:ident, $field:ident, $element:literal) => {
        impl NumericValue for $t {
            const ELEMENTS: &'static [&'static str] = &[$element];

            fn get(view: &RawSettingsView) -> i32 {
                view.$field
            }

            fn set(view: &mut RawSettingsView, v: i32) {
                view.$field = v;
            }

            fn permitted(_caps: &Option<PropertyGroup>) -> Vec<i32> {
                (-9..=9).collect()
            }

            fn step_value(cur: i32, dir: i32, _caps: &Option<PropertyGroup>) -> i32 {
                clamp(cur + dir, -9, 9)
            }

            fn render(v: i32) -> String {
                format!("{v:+}")
            }
        }
    };
}

shift_field!(WbShiftR, wb_shift_r, "WBShift_RB");
shift_field!(WbShiftB, wb_shift_b, "WBShift_RB");

impl NumericValue for ExposureBias {
    const ELEMENTS: &'static [&'static str] = &["ExposureBias"];

    fn get(view: &RawSettingsView) -> i32 {
        view.exposure_bias_milli_ev
    }

    fn set(view: &mut RawSettingsView, v: i32) {
        view.exposure_bias_milli_ev = v;
    }

    fn permitted(caps: &Option<PropertyGroup>) -> Vec<i32> {
        exposure_grid(caps)
    }

    fn step_value(cur: i32, dir: i32, caps: &Option<PropertyGroup>) -> i32 {
        let grid = exposure_grid(caps);
        let i = grid
            .iter()
            .position(|v| *v == cur)
            .unwrap_or_else(|| default_grid_index(&grid));
        let i = (i as i32 + dir).clamp(0, grid.len() as i32 - 1) as usize;
        grid[i]
    }

    fn render(v: i32) -> String {
        render_ev_thirds(v)
    }
}

/// Where an off-grid exposure-bias value sits in the grid when first
/// stepping: the zero-EV entry, so an unusual as-shot value still
/// steps onto the grid at the center.
fn default_grid_index(grid: &[i32]) -> usize {
    grid.iter().position(|v| *v == 0).unwrap_or(0)
}

macro_rules! tone_field {
    ($t:ident, $field:ident, $element:literal) => {
        impl NumericValue for $t {
            const ELEMENTS: &'static [&'static str] = &[$element];

            fn get(view: &RawSettingsView) -> i32 {
                view.$field
            }

            fn set(view: &mut RawSettingsView, v: i32) {
                view.$field = v;
            }

            /// -2..+4 in 0.5 steps on Std2 bodies, whole steps on
            /// Std1; without a group the wider +-4 whole-step reach.
            fn permitted(caps: &Option<PropertyGroup>) -> Vec<i32> {
                let step = match variant(caps, $element) {
                    Some("Std2") => 5,
                    _ => 10,
                };
                let (lo, hi) = if caps.is_some() { (-20, 40) } else { (-40, 40) };
                let mut grid = Vec::new();
                let mut v = lo;
                while v <= hi {
                    grid.push(v);
                    v += step;
                }
                grid
            }

            fn step_value(cur: i32, dir: i32, caps: &Option<PropertyGroup>) -> i32 {
                step_tone(cur, dir, caps, $element)
            }

            fn render(v: i32) -> String {
                render_halves(v)
            }
        }
    };
}

tone_field!(HighlightTone, highlight_tone, "HighlightTone");
tone_field!(ShadowTone, shadow_tone, "ShadowTone");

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

macro_rules! counter_field {
    ($t:ident, $field:ident, $lo:literal, $hi:literal, $element:expr) => {
        impl NumericValue for $t {
            const ELEMENTS: &'static [&'static str] = $element;

            fn get(view: &RawSettingsView) -> i32 {
                view.$field
            }

            fn set(view: &mut RawSettingsView, v: i32) {
                view.$field = v;
            }

            fn permitted(_caps: &Option<PropertyGroup>) -> Vec<i32> {
                ($lo..=$hi).collect()
            }

            fn step_value(cur: i32, dir: i32, _caps: &Option<PropertyGroup>) -> i32 {
                clamp(cur + dir, $lo, $hi)
            }

            fn render(v: i32) -> String {
                format!("{v:+}")
            }
        }
    };
}

counter_field!(ColorAmount, color, -4, 4, &[]);
counter_field!(SharpnessAmount, sharpness, -4, 4, &[]);
counter_field!(NoiseReductionAmount, noise_reduction, -4, 4, &["NoiseReduction"]);
counter_field!(ClarityAmount, clarity, -5, 5, &["Clarity"]);
counter_field!(MonoGreenMagenta, mono_green_magenta, -18, 18, &["MonochromaticColor"]);

impl NumericValue for MonoWarmCool {
    const ELEMENTS: &'static [&'static str] = &["MonochromaticColor", "BlackImageTone"];
    const GATE_ANY: bool = true;

    fn get(view: &RawSettingsView) -> i32 {
        view.mono_warm_cool
    }

    fn set(view: &mut RawSettingsView, v: i32) {
        view.mono_warm_cool = v;
    }

    /// The dial limit of the attached era: 18 on MonochromaticColor
    /// bodies, 9 on BlackImageTone ones, the wider 18 without a group.
    fn permitted(caps: &Option<PropertyGroup>) -> Vec<i32> {
        let hi = mono_dial_max(caps);
        (-hi..=hi).collect()
    }

    fn step_value(cur: i32, dir: i32, caps: &Option<PropertyGroup>) -> i32 {
        let hi = mono_dial_max(caps);
        clamp(cur + dir, -hi, hi)
    }

    fn render(v: i32) -> String {
        format!("{v:+}")
    }
}

// ===============================
// Generic rows
// ===============================

/// A categoric row whose value is one whole settings cell: render,
/// step, filter, reset, and snap all follow the CategoricValue impl.
pub struct ChoiceRow<V: CategoricValue> {
    label: &'static str,
    _v: std::marker::PhantomData<V>,
}

impl<V: CategoricValue> ChoiceRow<V> {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            _v: std::marker::PhantomData,
        }
    }
}

impl<V: CategoricValue> SettingField for ChoiceRow<V> {
    fn label(&self) -> &'static str {
        self.label
    }

    fn class(&self) -> FieldClass {
        FieldClass::Categoric
    }

    fn elements(&self) -> &'static [&'static str] {
        V::ELEMENTS
    }

    fn render(&self, view: &RawSettingsView, caps: &Option<PropertyGroup>) -> String {
        let current = V::get(view);
        // An off-list value (free-set, or carried from another body)
        // renders empty under its own scope, exactly as the reference
        // pane leaves the cell blank.
        if V::caps_list(caps).contains(&current) {
            current.label_of()
        } else {
            String::new()
        }
    }

    fn step(&self, view: &mut RawSettingsView, dir: i32, caps: &Option<PropertyGroup>) {
        let list = V::caps_list(caps);
        let i = list.iter().position(|v| *v == V::get(view)).unwrap_or(0);
        V::set_value(view, list[cycle_idx(list.len(), i, dir)]);
    }

    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
        V::set_value(view, V::get(baseline));
    }

    fn choices(&self) -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            current: |view, _meta, caps| {
                let current = V::get(view);
                if V::caps_list(caps).contains(&current) {
                    current.label_of()
                } else {
                    String::new()
                }
            },
            values: |caps| V::caps_list(caps).iter().map(|v| v.label_of()).collect(),
            set: |view, _meta, label, caps| {
                if let Some(v) = V::caps_list(caps).iter().find(|v| v.label_of() == label) {
                    V::set_value(view, *v);
                }
            },
        })
    }

    fn snap(&self, view: &mut RawSettingsView, group: &PropertyGroup) -> bool {
        categoric_snap::<V>(view, group)
    }
}

/// A numeric row: render, step, typed input, reset, and snap all
/// follow the NumericValue impl.
pub struct NumberRow<V: NumericValue> {
    label: &'static str,
    _v: std::marker::PhantomData<V>,
}

impl<V: NumericValue> NumberRow<V> {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            _v: std::marker::PhantomData,
        }
    }
}

impl<V: NumericValue> SettingField for NumberRow<V> {
    fn label(&self) -> &'static str {
        self.label
    }

    fn class(&self) -> FieldClass {
        FieldClass::Numeric
    }

    fn elements(&self) -> &'static [&'static str] {
        V::ELEMENTS
    }

    fn gate(&self) -> Gate {
        if V::GATE_ANY {
            Gate::Any
        } else {
            Gate::All
        }
    }

    fn render(&self, view: &RawSettingsView, _caps: &Option<PropertyGroup>) -> String {
        V::render(V::get(view))
    }

    fn step(&self, view: &mut RawSettingsView, dir: i32, caps: &Option<PropertyGroup>) {
        let next = V::step_value(V::get(view), dir, caps);
        V::set(view, next);
    }

    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
        V::set(view, V::get(baseline));
    }

    fn typed(&self) -> Option<TypedHooks> {
        V::typed()
    }

    fn snap(&self, view: &mut RawSettingsView, group: &PropertyGroup) -> bool {
        numeric_snap::<V>(view, group)
    }
}

// ===============================
// Custom rows
// ===============================

/// The Title row: free text through the `/` prompt (a recipe's name is
/// not a list). Metadata, never snapped, never sent; editable only in
/// Storage.
struct TitleRow {
    label: &'static str,
}

/// The Sensor/Camera metadata rows: choice filters over the caps
/// camera table. Picking a camera fills its sensor too (the caps
/// table pairs them 1:1).
struct SensorRow {
    label: &'static str,
}

struct CameraRow {
    label: &'static str,
}

macro_rules! metadata_row {
    ($t:ident, $field:expr) => {
        impl SettingField for $t {
            fn label(&self) -> &'static str {
                self.label
            }

            fn class(&self) -> FieldClass {
                FieldClass::Metadata
            }

            fn elements(&self) -> &'static [&'static str] {
                // No wire cell to refuse.
                &[]
            }

            fn render(&self, _view: &RawSettingsView, _caps: &Option<PropertyGroup>) -> String {
                String::new()
            }

            fn step(&self, _view: &mut RawSettingsView, _dir: i32, _caps: &Option<PropertyGroup>) {
            }

            fn reset(&self, _view: &mut RawSettingsView, _baseline: &RawSettingsView) {}

            fn choices(&self) -> Option<ChoiceHooks> {
                $t::row_choices()
            }

            fn meta_field(&self) -> Option<MetaField> {
                Some($field)
            }

            fn snap(&self, _view: &mut RawSettingsView, _group: &PropertyGroup) -> bool {
                false
            }
        }
    };
}

metadata_row!(TitleRow, MetaField::Title);
metadata_row!(SensorRow, MetaField::Sensor);
metadata_row!(CameraRow, MetaField::Camera);

impl TitleRow {
    fn row_choices() -> Option<ChoiceHooks> {
        // Free text through the prompt, not a list.
        None
    }
}

impl SensorRow {
    fn row_choices() -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            current: |_view, meta, _caps| meta.sensor.clone(),
            values: |_caps| caps::sensors(),
            set: |_view, meta, label, _caps| meta.sensor = label.to_string(),
        })
    }
}

impl CameraRow {
    fn row_choices() -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            current: |_view, meta, _caps| meta.camera.clone(),
            values: |_caps| caps::cameras(),
            // Picking a camera fills its sensor too: the caps table
            // pairs them 1:1.
            set: |_view, meta, label, _caps| {
                meta.camera = label.to_string();
                if let Some(sensor) = caps::sensor_of(label) {
                    meta.sensor = sensor.to_string();
                }
            },
        })
    }
}

/// The output knob: the TUI-only conversion container choice. Set by
/// the user, never snapped, never part of a recipe; edited in Camera
/// mode alone, gated on the attached body's FileType element.
struct OutputFormatRow {
    label: &'static str,
}

impl SettingField for OutputFormatRow {
    fn label(&self) -> &'static str {
        self.label
    }

    fn class(&self) -> FieldClass {
        FieldClass::Output
    }

    fn elements(&self) -> &'static [&'static str] {
        &["FileType"]
    }

    fn render(&self, view: &RawSettingsView, caps: &Option<PropertyGroup>) -> String {
        format_list(caps)
            .iter()
            .find(|v| **v == view.file_type)
            .map(|v| v.label().to_string())
            .unwrap_or_default()
    }

    fn step(&self, view: &mut RawSettingsView, dir: i32, caps: &Option<PropertyGroup>) {
        let list = format_list(caps);
        let i = list
            .iter()
            .position(|v| *v == view.file_type)
            .unwrap_or(0);
        view.file_type = list[cycle_idx(list.len(), i, dir)];
    }

    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
        view.file_type = baseline.file_type;
    }

    fn choices(&self) -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            current: |view, _meta, caps| {
                format_list(caps)
                    .iter()
                    .find(|v| **v == view.file_type)
                    .map(|v| v.label().to_string())
                    .unwrap_or_default()
            },
            values: |caps| format_list(caps).iter().map(|v| v.label().to_string()).collect(),
            set: |view, _meta, label, caps| {
                if let Some(v) = format_list(caps).iter().find(|v| v.label() == label) {
                    view.file_type = *v;
                }
            },
        })
    }

    fn snap(&self, _view: &mut RawSettingsView, _group: &PropertyGroup) -> bool {
        // The user's own conversion knob: it stays whatever it is.
        false
    }
}

/// The white-balance row: the source/mode cell pair travels together,
/// with the "As Shot" pseudo-entry closing the mode list. ENTERING the
/// list lands on the first mode; stepping wraps from the last mode
/// back onto "As Shot".
struct WhiteBalanceRow {
    label: &'static str,
}

impl SettingField for WhiteBalanceRow {
    fn label(&self) -> &'static str {
        self.label
    }

    fn class(&self) -> FieldClass {
        FieldClass::Categoric
    }

    fn elements(&self) -> &'static [&'static str] {
        &["WhiteBalance"]
    }

    fn render(&self, view: &RawSettingsView, caps: &Option<PropertyGroup>) -> String {
        if view.wb_source == WhiteBalanceSource::AsShot {
            "As Shot".to_string()
        } else {
            wb_list(caps)
                .iter()
                .find(|v| **v == view.white_balance)
                .map(|v| v.label().to_string())
                .unwrap_or_default()
        }
    }

    fn step(&self, view: &mut RawSettingsView, dir: i32, caps: &Option<PropertyGroup>) {
        let list = wb_list(caps);
        let last = list.len() - 1;
        if view.wb_source == WhiteBalanceSource::AsShot {
            // Step from As Shot into the mode list: right enters at
            // the first mode, left wraps from the far end.
            view.wb_source = WhiteBalanceSource::CameraMode;
            view.white_balance = if dir >= 0 { list[0] } else { list[last - 1] };
            return;
        }
        let i = list
            .iter()
            .position(|v| *v == view.white_balance)
            .unwrap_or(0);
        let j = cycle_idx(list.len(), i, dir);
        if j == last {
            // Wrapped past the last mode back onto "As Shot"; the
            // source follows the pseudo-entry.
            view.wb_source = WhiteBalanceSource::AsShot;
        } else {
            view.white_balance = list[j];
        }
    }

    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
        view.wb_source = baseline.wb_source;
        view.white_balance = baseline.white_balance;
    }

    fn choices(&self) -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            current: |view, _meta, caps| {
                if view.wb_source == WhiteBalanceSource::AsShot {
                    "As Shot".to_string()
                } else {
                    wb_list(caps)
                        .iter()
                        .find(|v| **v == view.white_balance)
                        .map(|v| v.label().to_string())
                        .unwrap_or_default()
                }
            },
            values: |caps| wb_list(caps).iter().map(|v| v.label().to_string()).collect(),
            set: |view, _meta, label, caps| {
                if label == "As Shot" {
                    view.wb_source = WhiteBalanceSource::AsShot;
                    return;
                }
                if let Some(v) = wb_list(caps).iter().find(|v| v.label() == label) {
                    view.wb_source = WhiteBalanceSource::CameraMode;
                    view.white_balance = *v;
                }
            },
        })
    }

    fn snap(&self, view: &mut RawSettingsView, group: &PropertyGroup) -> bool {
        // As Shot is always on the body's list.
        if view.wb_source == WhiteBalanceSource::AsShot {
            return false;
        }
        let scope = Some(group.clone());
        let modes = wb_list(&scope);
        if modes.contains(&view.white_balance) {
            return false;
        }
        // First mode of the body's list (Auto on Std1 bodies, Auto
        // White on Std2 ones).
        view.wb_source = WhiteBalanceSource::CameraMode;
        view.white_balance = modes[0];
        true
    }
}

/// The grain-strength row: cycles Off/Weak/Strong, preserving the
/// size the size row set (`Off` carries no size, Large stays Large
/// across the strength change). Its axis values (the small variants
/// and Off) are on every body's list, so it never snaps; it is the
/// Large sizes alone that a Std1 body refuses.
struct GrainStrengthRow {
    label: &'static str,
}

/// The grain-size row: cycles Small/Large on bodies that offer Large,
/// with a strength of Off carrying no size to change. It owns the
/// shared cell's snap: a Large size the body refuses drops to the
/// small size that keeps the strength.
struct GrainSizeRow {
    label: &'static str,
}

fn grain_strength_base(g: Grain) -> Grain {
    match g {
        Grain::WeakLarge => Grain::WeakSmall,
        Grain::StrongLarge => Grain::StrongSmall,
        g => g,
    }
}

fn grain_is_large(g: Grain) -> bool {
    matches!(g, Grain::WeakLarge | Grain::StrongLarge)
}

impl SettingField for GrainStrengthRow {
    fn label(&self) -> &'static str {
        self.label
    }

    fn class(&self) -> FieldClass {
        FieldClass::Categoric
    }

    fn elements(&self) -> &'static [&'static str] {
        &["GrainEffect"]
    }

    fn render(&self, view: &RawSettingsView, _caps: &Option<PropertyGroup>) -> String {
        // Strength Off renders regardless of the size cell.
        grain_strength_base(view.grain).label().to_string()
    }

    fn step(&self, view: &mut RawSettingsView, dir: i32, _caps: &Option<PropertyGroup>) {
        // Cycles the strength only, keeping the size the size row
        // set: Off carries no size, Large stays Large across the
        // strength change.
        let strengths = [Grain::Off, Grain::WeakSmall, Grain::StrongSmall];
        let cur = view.grain;
        let large = grain_is_large(cur);
        let base = grain_strength_base(cur);
        let i = strengths.iter().position(|g| *g == base).unwrap_or(0);
        let next = strengths[cycle_idx(3, i, dir)];
        view.grain = match (next, large) {
            (Grain::WeakSmall, true) => Grain::WeakLarge,
            (Grain::StrongSmall, true) => Grain::StrongLarge,
            _ => next,
        };
    }

    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
        view.grain = baseline.grain;
    }

    fn choices(&self) -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            // The strength axis: Off/Weak/Strong. The Large variants
            // belong to the size row; `set` keeps the size the
            // current value carries.
            current: |view, _meta, _caps| grain_strength_base(view.grain).label().to_string(),
            values: |_caps| vec!["Off".into(), "Weak".into(), "Strong".into()],
            set: |view, _meta, label, _caps| {
                let keep_large = grain_is_large(view.grain);
                view.grain = match label {
                    "Off" => Grain::Off,
                    "Weak" if keep_large => Grain::WeakLarge,
                    "Weak" => Grain::WeakSmall,
                    _ if keep_large => Grain::StrongLarge,
                    _ => Grain::StrongSmall,
                };
            },
        })
    }

    fn snap(&self, _view: &mut RawSettingsView, _group: &PropertyGroup) -> bool {
        // The strength axis values are on every grain list; only the
        // size row's Large axis can be refused. Snapping here would
        // destroy the strength the size row preserved.
        false
    }
}

impl SettingField for GrainSizeRow {
    fn label(&self) -> &'static str {
        self.label
    }

    fn class(&self) -> FieldClass {
        FieldClass::Categoric
    }

    fn elements(&self) -> &'static [&'static str] {
        &["GrainEffect"]
    }

    fn render(&self, view: &RawSettingsView, caps: &Option<PropertyGroup>) -> String {
        // Strength Off renders as if size were Off too.
        if view.grain == Grain::Off {
            return "Off".to_string();
        }
        // Large is Std2-only; a Std1 list has no Large.
        let large = grain_list(caps)
            .iter()
            .any(|v| matches!(v, Grain::StrongLarge));
        if large && grain_is_large(view.grain) {
            "Large".to_string()
        } else {
            "Small".to_string()
        }
    }

    fn step(&self, view: &mut RawSettingsView, dir: i32, caps: &Option<PropertyGroup>) {
        // A strength of Off carries no size to change.
        if view.grain == Grain::Off {
            return;
        }
        let large = grain_list(caps)
            .iter()
            .any(|v| matches!(v, Grain::StrongLarge));
        if !large {
            return;
        }
        view.grain = match (view.grain, dir >= 0) {
            (Grain::WeakSmall, true) | (Grain::WeakLarge, false) => Grain::WeakSmall,
            (Grain::StrongSmall, true) | (Grain::StrongLarge, false) => Grain::StrongSmall,
            (Grain::WeakSmall, false) | (Grain::WeakLarge, true) => Grain::WeakLarge,
            (Grain::StrongSmall, false) | (Grain::StrongLarge, true) => Grain::StrongLarge,
            (Grain::Off, _) => Grain::Off,
        };
    }

    fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
        view.grain = baseline.grain;
    }

    fn choices(&self) -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            // The size axis: Small/Large on Std2 bodies, where
            // grain_list offers Large; Std1 offers only the single
            // Off entry. `set` keeps the strength the current value
            // carries.
            current: |view, _meta, caps| {
                let large = grain_list(caps)
                    .iter()
                    .any(|v| matches!(v, Grain::StrongLarge));
                if view.grain == Grain::Off {
                    "Off".to_string()
                } else if large && grain_is_large(view.grain) {
                    "Large".to_string()
                } else {
                    "Small".to_string()
                }
            },
            values: |caps| {
                let large = grain_list(caps)
                    .iter()
                    .any(|v| matches!(v, Grain::StrongLarge));
                if large {
                    vec!["Small".into(), "Large".into()]
                } else {
                    vec!["Off".into()]
                }
            },
            set: |view, _meta, label, _caps| {
                let to_large = |g: Grain| match g {
                    Grain::WeakSmall => Grain::WeakLarge,
                    Grain::StrongSmall => Grain::StrongLarge,
                    g => g,
                };
                match label {
                    "Large" => view.grain = to_large(view.grain),
                    "Small" => {
                        view.grain = match view.grain {
                            Grain::WeakLarge => Grain::WeakSmall,
                            Grain::StrongLarge => Grain::StrongSmall,
                            g => g,
                        }
                    }
                    _ => {}
                }
            },
        })
    }

    fn snap(&self, view: &mut RawSettingsView, group: &PropertyGroup) -> bool {
        let list = grain_list(&Some(group.clone()));
        if list.contains(&view.grain) {
            return false;
        }
        // Only Large sizes are ever refused; keep the strength, drop
        // the size.
        view.grain = grain_strength_base(view.grain);
        true
    }
}

// ===============================
// Never-wired rows
// ===============================

/// The dynamic-range cell: displayed in every mode, edited in Storage
/// (both submodes), never written over the wire in preview/conversion
/// mode, never snapped.
struct DynamicRangeRow {
    label: &'static str,
}

/// The D-Range priority cell, same rules.
struct DRangePriorityRow {
    label: &'static str,
}

/// The lens-modulation cell, same rules.
struct LensModulationRow {
    label: &'static str,
}

/// The teleconverter cell, same rules.
struct TeleconverterRow {
    label: &'static str,
}

macro_rules! never_wired_row {
    ($t:ident, $element:literal) => {
        impl SettingField for $t {
            fn label(&self) -> &'static str {
                self.label
            }

            fn class(&self) -> FieldClass {
                FieldClass::NeverWired
            }

            fn elements(&self) -> &'static [&'static str] {
                &[$element]
            }

            fn render(&self, view: &RawSettingsView, _caps: &Option<PropertyGroup>) -> String {
                Self::render_cell(view)
            }

            fn step(&self, view: &mut RawSettingsView, dir: i32, _caps: &Option<PropertyGroup>) {
                Self::step_cell(view, dir)
            }

            fn reset(&self, view: &mut RawSettingsView, baseline: &RawSettingsView) {
                Self::restore_cell(view, baseline)
            }

            fn choices(&self) -> Option<ChoiceHooks> {
                Self::choice_hooks()
            }

            fn snap(&self, _view: &mut RawSettingsView, _group: &PropertyGroup) -> bool {
                // Not sent via the wire, so a body's vocabulary never
                // refuses these values.
                false
            }
        }
    };
}

never_wired_row!(DynamicRangeRow, "DynamicRange");
never_wired_row!(DRangePriorityRow, "WideDynamicRange");
never_wired_row!(LensModulationRow, "LensModulationOpt");
never_wired_row!(TeleconverterRow, "DigitalTeleConv");

impl DynamicRangeRow {
    fn render_cell(view: &RawSettingsView) -> String {
        format!("{}", view.dynamic_range)
    }

    fn step_cell(view: &mut RawSettingsView, dir: i32) {
        let i = match DR_STEPS.iter().position(|v| *v == view.dynamic_range) {
            Some(i) => i,
            // The default view's 0 (and any unset value) enters the
            // cycle as if it were 100.
            None if dir >= 0 => DR_STEPS.len() - 1,
            None => 0,
        };
        view.dynamic_range = DR_STEPS[cycle_idx(DR_STEPS.len(), i, dir)];
    }

    fn restore_cell(view: &mut RawSettingsView, baseline: &RawSettingsView) {
        view.dynamic_range = baseline.dynamic_range;
    }

    fn choice_hooks() -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            // A cell off the list (the default 0) shows as 100, the
            // value a right-step lands on.
            current: |view, _meta, _caps| {
                let v = if DR_STEPS.contains(&view.dynamic_range) {
                    view.dynamic_range
                } else {
                    100
                };
                v.to_string()
            },
            values: |_caps| DR_STEPS.iter().map(|v| v.to_string()).collect(),
            set: |view, _meta, label, _caps| {
                if let Ok(v) = label.parse::<i32>() {
                    if DR_STEPS.contains(&v) {
                        view.dynamic_range = v;
                    }
                }
            },
        })
    }
}

impl DRangePriorityRow {
    fn render_cell(view: &RawSettingsView) -> String {
        view.d_range_priority.label().to_string()
    }

    fn step_cell(view: &mut RawSettingsView, dir: i32) {
        let i = DRANGE_PRIORITIES
            .iter()
            .position(|v| *v == view.d_range_priority)
            .unwrap_or(0);
        view.d_range_priority = DRANGE_PRIORITIES[cycle_idx(DRANGE_PRIORITIES.len(), i, dir)];
    }

    fn restore_cell(view: &mut RawSettingsView, baseline: &RawSettingsView) {
        view.d_range_priority = baseline.d_range_priority;
    }

    fn choice_hooks() -> Option<ChoiceHooks> {
        Some(ChoiceHooks {
            current: |view, _meta, _caps| view.d_range_priority.label().to_string(),
            values: |_caps| {
                DRANGE_PRIORITIES
                    .iter()
                    .map(|v| v.label().to_string())
                    .collect()
            },
            set: |view, _meta, label, _caps| {
                if let Some(v) = DRANGE_PRIORITIES.iter().find(|v| v.label() == label) {
                    view.d_range_priority = *v;
                }
            },
        })
    }
}

macro_rules! on_off_row {
    ($t:ident, $field:ident) => {
        impl $t {
            fn render_cell(view: &RawSettingsView) -> String {
                if view.$field { "On" } else { "Off" }.to_string()
            }

            fn step_cell(view: &mut RawSettingsView, _dir: i32) {
                view.$field = !view.$field;
            }

            fn restore_cell(view: &mut RawSettingsView, baseline: &RawSettingsView) {
                view.$field = baseline.$field;
            }

            fn choice_hooks() -> Option<ChoiceHooks> {
                Some(ChoiceHooks {
                    current: |view, _meta, _caps| {
                        if view.$field { "On" } else { "Off" }.to_string()
                    },
                    values: |_caps| vec!["Off".into(), "On".into()],
                    set: |view, _meta, label, _caps| view.$field = label == "On",
                })
            }
        }
    };
}

on_off_row!(LensModulationRow, lens_modulation_on);
on_off_row!(TeleconverterRow, digital_teleconv_on);

/// The four cells the pane never writes to the camera in
/// preview/conversion mode (the only mode this software supports),
/// by row label.
pub fn is_never_wired(label: &str) -> bool {
    matches!(
        label,
        "Dynamic range" | "D-Range priority" | "Lens modulation" | "Teleconverter"
    )
}

// ===============================
// The registry
// ===============================

/// Every pane row, all 29, in pane order. Caps never remove a row:
/// value lists keep their caps filtering, the row list does not.
pub fn all_fields() -> Vec<Box<dyn SettingField>> {
    vec![
        Box::new(TitleRow { label: "Title" }),
        Box::new(SensorRow { label: "Sensor" }),
        Box::new(CameraRow { label: "Camera" }),
        Box::new(OutputFormatRow {
            label: "Output format",
        }),
        Box::new(ChoiceRow::<FilmSimulation>::new("Film simulation")),
        Box::new(WhiteBalanceRow {
            label: "White balance",
        }),
        Box::new(NumberRow::<Kelvin>::new("Color temperature")),
        Box::new(NumberRow::<WbShiftR>::new("WB shift R")),
        Box::new(NumberRow::<WbShiftB>::new("WB shift B")),
        Box::new(NumberRow::<ExposureBias>::new("Exposure bias")),
        Box::new(NumberRow::<HighlightTone>::new("Highlight tone")),
        Box::new(NumberRow::<ShadowTone>::new("Shadow tone")),
        Box::new(NumberRow::<ColorAmount>::new("Color")),
        Box::new(NumberRow::<SharpnessAmount>::new("Sharpness")),
        Box::new(NumberRow::<NoiseReductionAmount>::new("Noise reduction")),
        Box::new(GrainStrengthRow {
            label: "Grain effect",
        }),
        Box::new(GrainSizeRow { label: "Grain size" }),
        Box::new(ChoiceRow::<ColorChromeCell>::new("Color chrome")),
        Box::new(ChoiceRow::<ColorChromeBlueCell>::new("Color chrome blue")),
        Box::new(ChoiceRow::<SmoothSkinCell>::new("Smooth skin")),
        Box::new(NumberRow::<ClarityAmount>::new("Clarity")),
        Box::new(ChoiceRow::<PortraitEnhancer>::new("Portrait enhancer")),
        Box::new(NumberRow::<MonoWarmCool>::new("Mono warm-cool")),
        Box::new(NumberRow::<MonoGreenMagenta>::new("Mono magenta-green")),
        Box::new(ChoiceRow::<ColorSpace>::new("Color space")),
        Box::new(DynamicRangeRow {
            label: "Dynamic range",
        }),
        Box::new(DRangePriorityRow {
            label: "D-Range priority",
        }),
        Box::new(LensModulationRow {
            label: "Lens modulation",
        }),
        Box::new(TeleconverterRow {
            label: "Teleconverter",
        }),
    ]
}

/// One snap pass over the store: every categoric and numeric row the
/// group offers moves onto the body's vocabulary, and the labels that
/// moved come back for the pane's `*` marks. Rows the body refuses
/// are skipped (they stay dark), and metadata, output, and
/// never-wired rows never snap.
pub fn snap_view(view: &mut RawSettingsView, caps: &Option<PropertyGroup>) -> Vec<&'static str> {
    let Some(group) = caps else {
        return Vec::new();
    };
    let mut labels = Vec::new();
    for field in all_fields() {
        match field.class() {
            FieldClass::Metadata | FieldClass::Output | FieldClass::NeverWired => continue,
            FieldClass::Categoric | FieldClass::Numeric => {}
        }
        if !field.caps_gate(group) {
            continue;
        }
        let label = field.label();
        if field.snap(view, group) {
            labels.push(label);
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DRangePriority;

    #[test]
    fn kelvin_snaps_per_model() {
        // Fine-step models round to the nearest 10 K.
        assert_eq!(kelvin_for_model(5555, "X-T5"), 5560);
        assert_eq!(kelvin_for_model(6321, "GFX100S"), 6320);
        // Preset models snap to the nearest measured preset.
        assert_eq!(kelvin_for_model(5555, "X-T30"), 5600);
        assert_eq!(kelvin_for_model(4001, "X-T30"), 4000);
        // Unknown models get the presets.
        assert_eq!(kelvin_for_model(5555, "Some Future Body"), 5600);
        // Out-of-range requests clamp into the honored range.
        assert_eq!(kelvin_for_model(100, "X-T5"), 2500);
        assert_eq!(kelvin_for_model(99999, "X-T30"), 10000);
        // Model names normalize: hyphens and spaces disappear.
        assert_eq!(kelvin_for_model(5321, "X-T30 II"), 5320);
    }

    fn x_t5_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-T5_0200")
    }

    fn x_h1_caps() -> Option<PropertyGroup> {
        caps::caps_for("X-H1_0100")
    }

    fn field(label: &str) -> Box<dyn SettingField> {
        all_fields()
            .into_iter()
            .find(|f| f.label() == label)
            .unwrap()
    }

    #[test]
    fn registry_is_29_rows_in_pane_order() {
        let labels: Vec<&str> = all_fields().iter().map(|f| f.label()).collect();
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
        assert_eq!(labels, expected);
        // Metadata rows report their field; value rows do not.
        assert_eq!(field("Title").meta_field(), Some(MetaField::Title));
        assert_eq!(field("Sensor").meta_field(), Some(MetaField::Sensor));
        assert_eq!(field("Camera").meta_field(), Some(MetaField::Camera));
        assert_eq!(field("Film simulation").meta_field(), None);
    }

    #[test]
    fn caps_lists_match_the_variants() {
        // No scope: the full vocabularies.
        assert!(film_list(&None).contains(&FilmSimulation::ForteChrome));
        assert_eq!(format_list(&None).len(), 4);
        assert_eq!(wb_list(&None).len(), 13);
        assert_eq!(grain_list(&None).len(), 5);
        assert_eq!(ColorSpace::caps_list(&None).len(), 2);
        assert_eq!(ColorChromeCell::caps_list(&None).len(), 3);
        // X-T5: Std6 films (no Forte), Ext2 formats, Std2 WB with both
        // auto modes.
        let t5 = x_t5_caps();
        let films = film_list(&t5);
        assert!(films.contains(&FilmSimulation::RealaAce));
        assert!(!films.contains(&FilmSimulation::ForteChrome));
        assert_eq!(format_list(&t5).len(), 4);
        assert_eq!(wb_list(&t5).len(), 15);
        assert_eq!(grain_list(&t5).len(), 5);
        // X-H1: Std2 films, Std1 shapes elsewhere.
        let h1 = x_h1_caps();
        let films = film_list(&h1);
        assert!(films.contains(&FilmSimulation::Eterna));
        assert!(!films.contains(&FilmSimulation::ClassicNegative));
        assert_eq!(grain_list(&h1).len(), 3);
        assert_eq!(wb_list(&h1).len(), 13);
        // The X-H1 declares FileType false: the output row is gated
        // dark (format_list itself has no variant to filter by).
        assert!(!field("Output format").caps_gate(h1.as_ref().unwrap()));
    }

    #[test]
    fn snap_off_list_value_moves_to_first_entry() {
        // 5600 is a Std1 preset, so Kelvin never moves and exactly
        // one row moves in each case.
        // A film the body does not offer moves to its list's first
        // entry.
        let mut view = RawSettingsView {
            color_temperature: 5600,
            film_simulation: FilmSimulation::RealaAce, // Std6 on a Std2 body
            ..Default::default()
        };
        assert_eq!(snap_view(&mut view, &x_h1_caps()), vec!["Film simulation"]);
        assert_eq!(view.film_simulation, FilmSimulation::Provia);
        // A WB mode the body does not offer moves to its list's
        // first mode.
        let mut view = RawSettingsView {
            color_temperature: 5600,
            wb_source: WhiteBalanceSource::CameraMode,
            white_balance: WhiteBalance::AutoAmbience, // Std2-only
            ..Default::default()
        };
        assert_eq!(snap_view(&mut view, &x_h1_caps()), vec!["White balance"]);
        assert_eq!(view.white_balance, WhiteBalance::Auto);
    }

    #[test]
    fn snap_on_list_value_stays() {
        let mut view = RawSettingsView {
            color_temperature: 5600,
            film_simulation: FilmSimulation::Eterna, // on the Std2 list
            ..Default::default()
        };
        assert!(snap_view(&mut view, &x_h1_caps()).is_empty());
        assert_eq!(view.film_simulation, FilmSimulation::Eterna);
    }

    #[test]
    fn snap_as_shot_stays() {
        // The As Shot pseudo-entry names the file, not a mode, so
        // the snap must not flip it onto the body's mode list.
        let mut view = RawSettingsView {
            color_temperature: 5600,
            wb_source: WhiteBalanceSource::AsShot,
            ..Default::default()
        };
        assert!(snap_view(&mut view, &x_h1_caps()).is_empty());
    }

    #[test]
    fn snap_without_group_stays() {
        // No group: an unknown body offers everything.
        let mut view = RawSettingsView {
            film_simulation: FilmSimulation::RealaAce,
            wb_source: WhiteBalanceSource::CameraMode,
            ..Default::default()
        };
        assert!(snap_view(&mut view, &None).is_empty());
        assert_eq!(view.film_simulation, FilmSimulation::RealaAce);
    }

    #[test]
    fn snap_off_grid_value_moves_to_nearest_permitted() {
        // Std1 preset body: 5555 snaps to the nearest preset 5600,
        // halves rounding up.
        let mut view = RawSettingsView {
            color_temperature: 5555,
            ..Default::default()
        };
        let labels = snap_view(&mut view, &x_h1_caps());
        assert_eq!(view.color_temperature, 5600);
        assert_eq!(labels, vec!["Color temperature"]);
        // Std2 fine-Kelvin body: 5555 snaps to the 10 K grid, halves
        // up to 5560, not down to 5550.
        view.color_temperature = 5555;
        snap_view(&mut view, &x_t5_caps());
        assert_eq!(view.color_temperature, 5560);
        // A tone set freely at -4 stops on a body grid of -2..+4
        // snaps to the nearest grid end.
        view.color_temperature = 5500;
        view.highlight_tone = -40; // stays: 5500 already on-grid below
        let labels = snap_view(&mut view, &x_t5_caps());
        assert_eq!(view.highlight_tone, -20);
        assert_eq!(labels, vec!["Highlight tone"]);
        // The warm-cool dial of a legacy-era body clamps at +-9.
        view = RawSettingsView {
            color_temperature: 5600,
            mono_warm_cool: 15,
            ..Default::default()
        };
        let labels = snap_view(&mut view, &caps::caps_for("X-T3_0100"));
        assert_eq!(view.mono_warm_cool, 9);
        assert_eq!(labels, vec!["Mono warm-cool"]);
    }

    #[test]
    fn never_wired_and_metadata_never_snap() {
        let mut view = RawSettingsView {
            dynamic_range: 400,
            d_range_priority: DRangePriority::Auto,
            lens_modulation_on: true,
            digital_teleconv_on: true,
            ..Default::default()
        };
        let x_t3 = caps::caps_for("X-T3_0100");
        // 5600 is a Std1 preset; nothing snaps.
        view.color_temperature = 5600;
        assert!(snap_view(&mut view, &x_t3).is_empty());
        assert_eq!(view.dynamic_range, 400);
        assert_eq!(view.d_range_priority, DRangePriority::Auto);
        assert!(view.lens_modulation_on);
        assert!(view.digital_teleconv_on);
    }

    #[test]
    fn refused_rows_do_not_snap() {
        // The X-H1 refuses Clarity: the row keeps its value, dark.
        let mut view = RawSettingsView {
            color_temperature: 5600,
            clarity: 5,
            ..Default::default()
        };
        assert!(snap_view(&mut view, &x_h1_caps()).is_empty());
        assert_eq!(view.clarity, 5);
        // A Std1 body refuses the grain Large sizes: the shared cell
        // drops the size, keeping the strength.
        view.clarity = 0;
        view.grain = Grain::StrongLarge;
        let labels = snap_view(&mut view, &x_h1_caps());
        assert_eq!(view.grain, Grain::StrongSmall);
        assert_eq!(labels, vec!["Grain size"]);
    }

    #[test]
    fn warm_cool_gate_is_any_because_the_element_was_renamed() {
        // MonochromaticColor bodies (X-T5) carry the dial under the new
        // name; legacy bodies (X-T3) under BlackImageTone. No group
        // carries both, so the row's gate is any-of.
        for (group, max) in [(x_t5_caps(), 18), (caps::caps_for("X-T3_0100"), 9)] {
            let f = field("Mono warm-cool");
            assert!(
                f.caps_gate(group.as_ref().unwrap()),
                "gate passes on the era body"
            );
            assert_eq!(mono_dial_max(&group), max);
        }
        // The X-H1 carries neither name: the row is refused there.
        let f = field("Mono warm-cool");
        assert!(!f.caps_gate(x_h1_caps().as_ref().unwrap()));
    }

    #[test]
    fn stepping_and_rendering_follow_the_old_rows() {
        // A spot-check per row family against the pre-consolidation
        // closures, whose behavior these impls must reproduce.
        let t5 = x_t5_caps();
        let mut s = RawSettingsView::default();
        // Film: cycles the caps subset.
        let film = field("Film simulation");
        film.step(&mut s, 1, &t5);
        assert_eq!(s.film_simulation, FilmSimulation::Velvia);
        // Interesting: render shows the label.
        assert_eq!(film.render(&s, &t5), "Velvia");
        // Kelvin: Std2 10 K steps with off-grid ceil/floor entry.
        let kelvin = field("Color temperature");
        s.color_temperature = 5555;
        kelvin.step(&mut s, 1, &t5);
        assert_eq!(s.color_temperature, 5560);
        kelvin.step(&mut s, -1, &t5);
        assert_eq!(s.color_temperature, 5550);
        assert_eq!(kelvin.render(&s, &t5), "5550 K");
        // Tones: Std2 half steps, clamped at the variant ends.
        let hl = field("Highlight tone");
        s.highlight_tone = 40;
        hl.step(&mut s, 1, &t5);
        assert_eq!(s.highlight_tone, 40);
        hl.step(&mut s, -1, &t5);
        assert_eq!(s.highlight_tone, 35);
        assert_eq!(hl.render(&s, &t5), "+3.5");
        // WB: As Shot <-> mode list with wrapping pseudo-entry.
        let wb = field("White balance");
        assert_eq!(wb.render(&s, &t5), "As Shot");
        wb.step(&mut s, 1, &t5);
        assert_eq!(wb.render(&s, &t5), "Auto White", "Std2 bodies lead with the auto modes");
        // Exposure: the M2P3 grid in thirds.
        let ev = field("Exposure bias");
        ev.step(&mut s, 1, &t5);
        assert_eq!(s.exposure_bias_milli_ev, 333);
        assert_eq!(ev.render(&s, &t5), "+1/3");
        // Grain: strength cycles Weak -> Strong keeping Large.
        let strength = field("Grain effect");
        let size = field("Grain size");
        s.grain = Grain::WeakLarge;
        strength.step(&mut s, 1, &t5);
        assert_eq!(s.grain, Grain::StrongLarge);
        assert_eq!(strength.render(&s, &t5), "Strong");
        assert_eq!(size.render(&s, &t5), "Large");
        // Stepping right from Large stays Large (the old row's
        // toggle saturates); stepping left drops back to Small.
        size.step(&mut s, 1, &t5);
        assert_eq!(s.grain, Grain::StrongLarge);
        size.step(&mut s, -1, &t5);
        assert_eq!(size.render(&s, &t5), "Small");
        assert_eq!(s.grain, Grain::StrongSmall);
        // Dynamic range: unset 0 enters the cycle as 100.
        let dr = field("Dynamic range");
        s.dynamic_range = 0;
        dr.step(&mut s, 1, &t5);
        assert_eq!(s.dynamic_range, 100);
        dr.step(&mut s, 1, &t5);
        assert_eq!(s.dynamic_range, 200);
        // Reset restores a whole field from the baseline.
        let baseline = RawSettingsView::default();
        hl.reset(&mut s, &baseline);
        assert_eq!(s.highlight_tone, 0);
    }

    #[test]
    fn choice_and_typed_hooks_survive() {
        let t5 = x_t5_caps();
        let meta = RecipeMeta::default();
        // A list row's filter hooks: labels, scoped list, set.
        let film = field("Film simulation");
        let hooks = film.choices().expect("film row takes the filter");
        let values = (hooks.values)(&t5);
        assert_eq!(values.len(), 20);
        assert!(values.contains(&"Reala".to_string()));
        let mut s = RawSettingsView::default();
        (hooks.set)(&mut s, &mut meta.clone(), "Reala", &t5);
        assert_eq!(s.film_simulation, FilmSimulation::RealaAce);
        assert_eq!((hooks.current)(&s, &meta, &t5), "Reala");
        // The X-H1 caps-scoped list drops the Std6 entries.
        let scoped = (hooks.values)(&x_h1_caps());
        assert_eq!(scoped.len(), 16);
        assert!(!scoped.contains(&"Reala".to_string()));
        // A number row's typed hooks: the Kelvin prefill and the
        // variant snap of the typed value.
        let kelvin = field("Color temperature");
        let typed = kelvin.typed().expect("kelvin row takes typed input");
        s.color_temperature = 5500;
        assert_eq!((typed.current)(&s), "5500");
        (typed.apply)(&mut s, 5555, &t5);
        assert_eq!(s.color_temperature, 5560);
        // The metadata rows: Sensor/Camera filter, Title nothing.
        assert!(field("Sensor").choices().is_some());
        assert!(field("Camera").choices().is_some());
        assert!(field("Title").choices().is_none());
        assert!(field("Title").typed().is_none());
        let sensor = field("Sensor");
        let hooks = sensor.choices().unwrap();
        assert!((hooks.values)(&None).contains(&"X-TRANS V".to_string()));
    }

    #[test]
    fn never_wired_labels() {
        assert!(is_never_wired("Dynamic range"));
        assert!(is_never_wired("D-Range priority"));
        assert!(is_never_wired("Lens modulation"));
        assert!(is_never_wired("Teleconverter"));
        assert!(!is_never_wired("Color"));
    }
}
