//! Recipe storage: search, load, and save in settings/settings.db, the
//! shared recipe DB of the settings seeds (settings.sql schema,
//! settings/fts.sql search index). The DB is opened read-write on the
//! event-loop thread and held by the app; every query is
//! millisecond-scale.
//!
//! Column values are canonical uppercase tokens (settings/PROGRESS.txt,
//! "Wire conventions"); every TEXT column maps to a settings enum by
//! the same tables the seeds use, grain splits into strength and size
//! columns with OFF winning over the size, and the Kelvin literal
//! fills both the white-balance and color-temperature columns. A saved
//! recipe gets seed `rawst` and url `rawst:<slug-of-title>`, so the
//! same title is the same row, which is what the overwrite
//! confirmation checks.

use std::path::{Path, PathBuf};

use rawst_link::profile::RawSettingsView;
use rawst_link::settings::{
    ColorSpace, DRangePriority, Effect, FilmSimulation, Grain, PortraitEnhancer, WhiteBalance,
};
use rawst_link::WhiteBalanceSource;
use rusqlite::Connection;

/// One searchable recipe row as the search pane lists it: the title
/// plus the columns the FTS index runs over, so the list previews
/// what each match is before Enter loads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeHit {
    pub id: i64,
    pub title: String,
    /// Camera model as stored, blank when the source stated none.
    pub camera: String,
    /// Sensor generation token, e.g. X-TRANS IV.
    pub sensor: String,
    /// Film simulation token, e.g. CLASSIC CHROME.
    pub film_simulation: String,
    /// White-balance token, blank (empty string) when NULL.
    pub white_balance: String,
}

/// Recipe metadata: the three identity-adjacent TEXT columns the pane
/// shows in its first rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipeMeta {
    pub title: String,
    pub camera: String,
    pub sensor: String,
}

/// One loaded recipe: identity, metadata, and the settings decoded from
/// the columns. The overlay is sparse: columns the recipe does not set
/// (NULL) are absent and leave any base untouched, per the plan's
/// overlay rule (as-shot base with a file selected, view default
/// without one).
#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub id: i64,
    pub url: String,
    pub variant_index: i32,
    pub meta: RecipeMeta,
    /// The recipe's columns; every column is Option so NULL stays empty.
    pub overlay: OverlayRow,
}

impl Recipe {
    /// The recipe applied over any base: non-NULL columns overwrite,
    /// NULL columns keep the base value.
    pub fn values_over(&self, base: &RawSettingsView) -> RawSettingsView {
        let mut v = *base;
        apply_overlay(&mut v, &self.overlay);
        v
    }
}

/// Path of the settings DB: the RAWST_SETTINGS_DB env override, or the
/// nearest settings/settings.db walking up from the current directory.
/// None when neither exists: search then finds nothing and save
/// reports "no settings DB".
pub fn db_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RAWST_SETTINGS_DB") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let candidate = dir.join("settings").join("settings.db");
        if candidate.is_file() {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// The url a saved recipe gets: `rawst:<slug of the title>`. Two saves
/// of the same title are the same row, which is what the overwrite
/// confirmation checks.
pub fn url_for_title(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for c in title.chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if c == '-' && prev_dash {
            continue;
        }
        prev_dash = c == '-';
        slug.push(c);
    }
    let slug = slug.trim_matches('-').to_ascii_lowercase();
    format!("rawst:{slug}")
}

/// An open recipe DB. Search, load, and save all run against one
/// connection held by the app.
#[derive(Debug)]
pub struct RecipeDb {
    conn: Connection,
}

impl RecipeDb {
    /// Open the DB at `db_path()`; None when there is no DB to open.
    pub fn open_default() -> Option<Self> {
        Self::open(&db_path()?).ok()
    }

    /// The distinct sensor tokens in the DB, sorted: the Sensor row's
    /// choice list. Empty when no row states one.
    pub fn sensors(&self) -> Vec<String> {
        self.conn
            .prepare("SELECT DISTINCT sensor FROM settings WHERE sensor != '' ORDER BY sensor")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    }

    /// The distinct camera models in the DB, sorted: the Camera row's
    /// choice list. Empty when no row states one.
    pub fn cameras(&self) -> Vec<String> {
        self.conn
            .prepare(
                "SELECT DISTINCT camera FROM settings WHERE camera IS NOT NULL ORDER BY camera",
            )
            .and_then(|mut stmt| {
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    }

    /// Case-insensitive full-text search over title, camera, sensor,
    /// film simulation, and white balance, best match first. An empty
    /// query returns nothing: the prompt starts with no matches until
    /// text is typed.
    pub fn search(&self, query: &str) -> Vec<RecipeHit> {
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        // The user types raw text into the prompt, and FTS5 query
        // syntax (`"`, `*`, AND/OR/NEAR) would reject most of it. Each
        // word becomes a quoted literal so any input searches.
        let words: Vec<String> = query
            .split_whitespace()
            .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
            .collect();
        let match_expr = words.join(" ");
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT s.id, COALESCE(s.title, ''), \
                      COALESCE(s.camera, ''), COALESCE(s.sensor, ''), \
                      COALESCE(s.film_simulation, ''), COALESCE(s.white_balance, '') \
                      FROM settings s JOIN settings_fts f ON s.id = f.rowid \
                      WHERE settings_fts MATCH ?1 ORDER BY rank",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([&match_expr], |r| {
            Ok(RecipeHit {
                id: r.get(0)?,
                title: r.get(1)?,
                camera: r.get(2)?,
                sensor: r.get(3)?,
                film_simulation: r.get(4)?,
                white_balance: r.get(5)?,
            })
        }) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    /// Load one recipe row by id. None when the id does not exist.
    pub fn load(&self, id: i64) -> Option<Recipe> {
        let mut stmt = self.conn.prepare(ROW_QUERY).ok()?;
        stmt.query_row([id], |r| {
            let meta = RecipeMeta {
                title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                camera: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                sensor: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            };
            let overlay = OverlayRow {
                exposure_compensation: r.get(5)?,
                dynamic_range: r.get(6)?,
                d_range_priority: r.get(7)?,
                film_simulation: r.get(8)?,
                grain_effect: r.get(9)?,
                grain_size: r.get(10)?,
                color_chrome_effect: r.get(11)?,
                color_chrome_fx_blue: r.get(12)?,
                white_balance: r.get(13)?,
                color_temperature_k: r.get(14)?,
                wb_shift_red: r.get(15)?,
                wb_shift_blue: r.get(16)?,
                highlight_tone: r.get(17)?,
                shadow_tone: r.get(18)?,
                color: r.get(19)?,
                sharpness: r.get(20)?,
                noise_reduction: r.get(21)?,
                clarity: r.get(22)?,
                monochromatic_color_wc: r.get(23)?,
                monochromatic_color_mg: r.get(24)?,
                lens_modulation_on: r.get(25)?,
                color_space: r.get(26)?,
                smooth_skin: r.get(27)?,
                digital_teleconv_on: r.get(28)?,
                portrait_enhancer: r.get(29)?,
            };
            Ok(Recipe {
                id,
                url: r.get(0)?,
                variant_index: r.get(1)?,
                meta,
                overlay,
            })
        })
        .ok()
    }

    /// The id of the existing recipe row with this url, if any: the
    /// save flow asks before overwriting it.
    pub fn existing_for_url(&self, url: &str) -> Option<i64> {
        self.conn
            .query_row(
                "SELECT id FROM settings WHERE url = ?1 AND variant_index = 0",
                [url],
                |r| r.get(0),
            )
            .ok()
    }

    /// Insert the recipe row, or replace the one with the same url.
    /// The typed view encodes back into the schema's canonical column
    /// tokens. A field equal to `base` (the activation snapshot the
    /// edits began from) is stored NULL: the recipe states only what
    /// the user changed, which is what the sparse overlay loads back.
    pub fn save(
        &self,
        meta: &RecipeMeta,
        edited: &RawSettingsView,
        base: &RawSettingsView,
    ) -> Result<(), String> {
        let s = Sheet::from((meta, edited, base));
        self.conn
            .execute(
                SAVE_SQL,
                rusqlite::params![
                    s.url,
                    s.title,
                    s.camera,
                    s.sensor,
                    s.exposure_compensation,
                    s.dynamic_range,
                    s.d_range_priority,
                    s.film_simulation,
                    s.grain_effect,
                    s.grain_size,
                    s.color_chrome_effect,
                    s.color_chrome_fx_blue,
                    s.white_balance,
                    s.color_temperature_k,
                    s.wb_shift_red,
                    s.wb_shift_blue,
                    s.highlight_tone,
                    s.shadow_tone,
                    s.color,
                    s.sharpness,
                    s.noise_reduction,
                    s.clarity,
                    s.monochromatic_color_wc,
                    s.monochromatic_color_mg,
                    s.lens_modulation_on,
                    s.color_space,
                    s.smooth_skin,
                    s.digital_teleconv_on,
                    s.portrait_enhancer,
                ],
            )
            .map_err(|e| e.to_string())?;
        // The conflict clause runs an UPDATE, so the settings_au trigger
        // keeps the FTS index in step; a fresh insert is indexed by
        // settings_ai. No index write is due here either way.
        Ok(())
    }

    /// Open the DB at a path; Err carries the sqlite message.
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        Ok(Self {
            conn: Connection::open(path)?,
        })
    }
}

/// Column select list shared by `load`.
const ROW_QUERY: &str = "SELECT url, variant_index, title, camera, sensor, \
       exposure_compensation, dynamic_range, d_range_priority, \
       film_simulation, grain_effect, grain_size, \
       color_chrome_effect, color_chrome_fx_blue, white_balance, \
       color_temperature_k, wb_shift_red, wb_shift_blue, \
       highlight_tone, shadow_tone, color, sharpness, \
       noise_reduction, clarity, monochromatic_color_wc, \
       monochromatic_color_mg, lens_modulation_on, color_space, \
       smooth_skin, digital_teleconv_on, portrait_enhancer \
       FROM settings WHERE id = ?1";

/// The save insert with its conflict-update clause: seed rawst, url
/// rawst:<slug>, variant 0.
const SAVE_SQL: &str = "INSERT INTO settings (url, variant_index, seed, title, camera, sensor, \
       exposure_compensation, dynamic_range, d_range_priority, \
       film_simulation, grain_effect, grain_size, \
       color_chrome_effect, color_chrome_fx_blue, white_balance, \
       color_temperature_k, wb_shift_red, wb_shift_blue, \
       highlight_tone, shadow_tone, color, sharpness, \
       noise_reduction, clarity, monochromatic_color_wc, \
       monochromatic_color_mg, lens_modulation_on, color_space, \
       smooth_skin, digital_teleconv_on, portrait_enhancer) \
       VALUES (?1,0,'rawst',?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,\
       ?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29) \
       ON CONFLICT(url, variant_index) DO UPDATE SET \
       seed='rawst', title=excluded.title, camera=excluded.camera, \
       sensor=excluded.sensor, \
       exposure_compensation=excluded.exposure_compensation, \
       dynamic_range=excluded.dynamic_range, \
       d_range_priority=excluded.d_range_priority, \
       film_simulation=excluded.film_simulation, \
       grain_effect=excluded.grain_effect, grain_size=excluded.grain_size, \
       color_chrome_effect=excluded.color_chrome_effect, \
       color_chrome_fx_blue=excluded.color_chrome_fx_blue, \
       white_balance=excluded.white_balance, \
       color_temperature_k=excluded.color_temperature_k, \
       wb_shift_red=excluded.wb_shift_red, wb_shift_blue=excluded.wb_shift_blue, \
       highlight_tone=excluded.highlight_tone, \
       shadow_tone=excluded.shadow_tone, color=excluded.color, \
       sharpness=excluded.sharpness, noise_reduction=excluded.noise_reduction, \
       clarity=excluded.clarity, \
       monochromatic_color_wc=excluded.monochromatic_color_wc, \
       monochromatic_color_mg=excluded.monochromatic_color_mg, \
       lens_modulation_on=excluded.lens_modulation_on, \
       color_space=excluded.color_space, smooth_skin=excluded.smooth_skin, \
       digital_teleconv_on=excluded.digital_teleconv_on, \
       portrait_enhancer=excluded.portrait_enhancer";

/// The recipe's settings columns before decoding; every column is
/// Option so NULL stays empty. NULL columns leave any base untouched;
/// non-NULL columns overwrite it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverlayRow {
    pub exposure_compensation: Option<i32>,
    pub dynamic_range: Option<String>,
    pub d_range_priority: Option<String>,
    pub film_simulation: Option<String>,
    pub grain_effect: Option<String>,
    pub grain_size: Option<String>,
    pub color_chrome_effect: Option<String>,
    pub color_chrome_fx_blue: Option<String>,
    pub white_balance: Option<String>,
    pub color_temperature_k: Option<i32>,
    pub wb_shift_red: Option<i32>,
    pub wb_shift_blue: Option<i32>,
    pub highlight_tone: Option<i32>,
    pub shadow_tone: Option<i32>,
    pub color: Option<i32>,
    pub sharpness: Option<i32>,
    pub noise_reduction: Option<i32>,
    pub clarity: Option<i32>,
    pub monochromatic_color_wc: Option<i32>,
    pub monochromatic_color_mg: Option<i32>,
    pub lens_modulation_on: Option<i32>,
    pub color_space: Option<String>,
    pub smooth_skin: Option<String>,
    pub digital_teleconv_on: Option<i32>,
    pub portrait_enhancer: Option<String>,
}

impl OverlayRow {
    /// The row with every column empty: the overlay leaves any base
    /// untouched.
    #[cfg(test)]
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Apply the recipe's columns over the base view: non-NULL columns
/// overwrite, NULL columns leave the base untouched. The WB pair of
/// cells travels together (source plus mode, the same pair the
/// library's apply_settings writes), so a WB token overwrites both.
pub fn apply_overlay(base: &mut RawSettingsView, row: &OverlayRow) {
    if let Some(v) = row.exposure_compensation {
        base.exposure_bias_milli_ev = v;
    }
    if let Some(v) = row.dynamic_range.as_deref().and_then(dr_from_token) {
        base.dynamic_range = v;
    }
    if let Some(v) = row
        .d_range_priority
        .as_deref()
        .and_then(dr_priority_from_token)
    {
        base.d_range_priority = v;
    }
    if let Some(v) = row.film_simulation.as_deref().and_then(film_from_token) {
        base.film_simulation = v;
    }
    // The strength column alone decides presence: strength OFF wins
    // over whatever the size column says.
    if row.grain_effect.is_some() {
        base.grain = grain_from_tokens(
            row.grain_effect.as_deref().unwrap_or("OFF"),
            row.grain_size.as_deref().unwrap_or("OFF"),
        );
    }
    if let Some(v) = row
        .color_chrome_effect
        .as_deref()
        .and_then(effect_from_token)
    {
        base.color_chrome = v;
    }
    if let Some(v) = row
        .color_chrome_fx_blue
        .as_deref()
        .and_then(effect_from_token)
    {
        base.color_chrome_blue = v;
    }
    if let Some((source, mode)) = row.white_balance.as_deref().and_then(wb_from_token) {
        base.wb_source = source;
        base.white_balance = mode;
    }
    if let Some(v) = row.color_temperature_k {
        base.color_temperature = v;
    }
    if let Some(v) = row.wb_shift_red {
        base.wb_shift_r = v;
    }
    if let Some(v) = row.wb_shift_blue {
        base.wb_shift_b = v;
    }
    if let Some(v) = row.highlight_tone {
        base.highlight_tone = v;
    }
    if let Some(v) = row.shadow_tone {
        base.shadow_tone = v;
    }
    if let Some(v) = row.color {
        base.color = v;
    }
    if let Some(v) = row.sharpness {
        base.sharpness = v;
    }
    if let Some(v) = row.noise_reduction {
        base.noise_reduction = v;
    }
    if let Some(v) = row.clarity {
        base.clarity = v;
    }
    if let Some(v) = row.monochromatic_color_wc {
        base.mono_warm_cool = v;
    }
    if let Some(v) = row.monochromatic_color_mg {
        base.mono_green_magenta = v;
    }
    if let Some(v) = row.lens_modulation_on {
        base.lens_modulation_on = v != 0;
    }
    if let Some(v) = row.color_space.as_deref().and_then(color_space_from_token) {
        base.color_space = v;
    }
    if let Some(v) = row.smooth_skin.as_deref().and_then(effect_from_token) {
        base.smooth_skin = v;
    }
    if let Some(v) = row.digital_teleconv_on {
        base.digital_teleconv_on = v != 0;
    }
    if let Some(v) = row
        .portrait_enhancer
        .as_deref()
        .and_then(portrait_from_token)
    {
        base.portrait_enhancer = v;
    }
}

/// Overlay pair for the WB columns: the source plus the mode the pair
/// writes.
fn wb_from_token(token: &str) -> Option<(WhiteBalanceSource, WhiteBalance)> {
    Some(match token {
        "AS_SHOT" => (WhiteBalanceSource::AsShot, WhiteBalance::AsShot),
        "AUTO" => (WhiteBalanceSource::CameraMode, WhiteBalance::Auto),
        "DAYLIGHT" => (WhiteBalanceSource::CameraMode, WhiteBalance::Daylight),
        "INCANDESCENT" => (WhiteBalanceSource::CameraMode, WhiteBalance::Incandescent),
        "UNDERWATER" => (WhiteBalanceSource::CameraMode, WhiteBalance::Underwater),
        "FLUORESCENT 1" => (
            WhiteBalanceSource::CameraMode,
            WhiteBalance::FluorescentLight1,
        ),
        "FLUORESCENT 2" => (
            WhiteBalanceSource::CameraMode,
            WhiteBalance::FluorescentLight2,
        ),
        "FLUORESCENT 3" => (
            WhiteBalanceSource::CameraMode,
            WhiteBalance::FluorescentLight3,
        ),
        "SHADE" => (WhiteBalanceSource::CameraMode, WhiteBalance::Shade),
        "COLOR_TEMPERATURE" => (
            WhiteBalanceSource::CameraMode,
            WhiteBalance::ColorTemperature,
        ),
        "CUSTOM 1" => (WhiteBalanceSource::CameraMode, WhiteBalance::Custom1),
        "CUSTOM 2" => (WhiteBalanceSource::CameraMode, WhiteBalance::Custom2),
        "CUSTOM 3" => (WhiteBalanceSource::CameraMode, WhiteBalance::Custom3),
        "AUTO WHITE" => (WhiteBalanceSource::CameraMode, WhiteBalance::AutoWhite),
        "AUTO AMBIENCE" => (WhiteBalanceSource::CameraMode, WhiteBalance::AutoAmbience),
        _ => return None,
    })
}

fn wb_token(source: WhiteBalanceSource, mode: WhiteBalance) -> &'static str {
    match (source, mode) {
        (WhiteBalanceSource::AsShot, _) => "AS_SHOT",
        (_, WhiteBalance::Auto) => "AUTO",
        (_, WhiteBalance::Daylight) => "DAYLIGHT",
        (_, WhiteBalance::Incandescent) => "INCANDESCENT",
        (_, WhiteBalance::Underwater) => "UNDERWATER",
        (_, WhiteBalance::FluorescentLight1) => "FLUORESCENT 1",
        (_, WhiteBalance::FluorescentLight2) => "FLUORESCENT 2",
        (_, WhiteBalance::FluorescentLight3) => "FLUORESCENT 3",
        (_, WhiteBalance::Shade) => "SHADE",
        (_, WhiteBalance::ColorTemperature) => "COLOR_TEMPERATURE",
        (_, WhiteBalance::Custom1) => "CUSTOM 1",
        (_, WhiteBalance::Custom2) => "CUSTOM 2",
        (_, WhiteBalance::Custom3) => "CUSTOM 3",
        (_, WhiteBalance::AutoWhite) => "AUTO WHITE",
        (_, WhiteBalance::AutoAmbience) => "AUTO AMBIENCE",
        // Not reachable: a CameraMode source always names a mode.
        _ => "AS_SHOT",
    }
}

fn grain_from_tokens(effect: &str, size: &str) -> Grain {
    match (effect, size) {
        ("OFF", _) => Grain::Off,
        ("WEAK", "LARGE") => Grain::WeakLarge,
        ("STRONG", "LARGE") => Grain::StrongLarge,
        ("WEAK", _) => Grain::WeakSmall,
        ("STRONG", _) => Grain::StrongSmall,
        _ => Grain::Off,
    }
}

fn grain_tokens(g: Grain) -> (&'static str, &'static str) {
    match g {
        Grain::Off => ("OFF", "OFF"),
        Grain::WeakSmall => ("WEAK", "SMALL"),
        Grain::StrongSmall => ("STRONG", "SMALL"),
        Grain::WeakLarge => ("WEAK", "LARGE"),
        Grain::StrongLarge => ("STRONG", "LARGE"),
    }
}

fn effect_token(e: Effect) -> &'static str {
    match e {
        Effect::Off => "OFF",
        Effect::Weak => "WEAK",
        Effect::Strong => "STRONG",
    }
}

fn effect_from_token(token: &str) -> Option<Effect> {
    match token {
        "OFF" => Some(Effect::Off),
        "WEAK" => Some(Effect::Weak),
        "STRONG" => Some(Effect::Strong),
        _ => None,
    }
}

fn dr_priority_token(p: DRangePriority) -> &'static str {
    match p {
        DRangePriority::Off => "OFF",
        DRangePriority::Weak => "WEAK",
        DRangePriority::Strong => "STRONG",
        DRangePriority::Auto => "AUTO",
    }
}

fn dr_priority_from_token(token: &str) -> Option<DRangePriority> {
    match token {
        "OFF" => Some(DRangePriority::Off),
        "WEAK" => Some(DRangePriority::Weak),
        "STRONG" => Some(DRangePriority::Strong),
        "AUTO" => Some(DRangePriority::Auto),
        _ => None,
    }
}

fn dr_token(v: i32) -> String {
    format!("DR{v}")
}

fn dr_from_token(token: &str) -> Option<i32> {
    match token {
        "DR100" => Some(100),
        "DR200" => Some(200),
        "DR400" => Some(400),
        // DR-Auto is a capture decision the profile cell cannot
        // encode into a pane value; the pane row keeps its base.
        _ => None,
    }
}

fn portrait_token(p: PortraitEnhancer) -> &'static str {
    match p {
        PortraitEnhancer::Off => "OFF",
        PortraitEnhancer::Soft => "SOFT",
        PortraitEnhancer::Medium => "MEDIUM",
        PortraitEnhancer::Hard => "HARD",
    }
}

fn portrait_from_token(token: &str) -> Option<PortraitEnhancer> {
    match token {
        "OFF" => Some(PortraitEnhancer::Off),
        "SOFT" => Some(PortraitEnhancer::Soft),
        "MEDIUM" => Some(PortraitEnhancer::Medium),
        "HARD" => Some(PortraitEnhancer::Hard),
        _ => None,
    }
}

fn color_space_token(c: ColorSpace) -> &'static str {
    match c {
        ColorSpace::Srgb => "SRGB",
        ColorSpace::AdobeRgb => "ADOBE RGB",
    }
}

fn color_space_from_token(token: &str) -> Option<ColorSpace> {
    match token {
        "SRGB" => Some(ColorSpace::Srgb),
        "ADOBE RGB" => Some(ColorSpace::AdobeRgb),
        _ => None,
    }
}

fn film_token(f: FilmSimulation) -> &'static str {
    match f {
        FilmSimulation::Provia => "PROVIA",
        FilmSimulation::Velvia => "VELVIA",
        FilmSimulation::Astia => "ASTIA",
        FilmSimulation::ProNegHi => "PRO NEG HI",
        FilmSimulation::ProNegStd => "PRO NEG STD",
        FilmSimulation::Monochrome => "MONOCHROME",
        FilmSimulation::MonochromeYe => "MONOCHROME +YE",
        FilmSimulation::MonochromeR => "MONOCHROME +R",
        FilmSimulation::MonochromeG => "MONOCHROME +G",
        FilmSimulation::Sepia => "SEPIA",
        FilmSimulation::ClassicChrome => "CLASSIC CHROME",
        FilmSimulation::Acros => "ACROS",
        FilmSimulation::AcrosYe => "ACROS +YE",
        FilmSimulation::AcrosR => "ACROS +R",
        FilmSimulation::AcrosG => "ACROS +G",
        FilmSimulation::Eterna => "ETERNA",
        FilmSimulation::ClassicNegative => "CLASSIC NEGATIVE",
        FilmSimulation::EternaBleachBypass => "ETERNA BLEACH BYPASS",
        FilmSimulation::NostalgicNegative => "NOSTALGIC NEGATIVE",
        FilmSimulation::RealaAce => "REALA ACE",
    }
}

fn film_from_token(token: &str) -> Option<FilmSimulation> {
    Some(match token {
        "PROVIA" => FilmSimulation::Provia,
        "VELVIA" => FilmSimulation::Velvia,
        "ASTIA" => FilmSimulation::Astia,
        "PRO NEG HI" => FilmSimulation::ProNegHi,
        "PRO NEG STD" => FilmSimulation::ProNegStd,
        "MONOCHROME" => FilmSimulation::Monochrome,
        "MONOCHROME +YE" => FilmSimulation::MonochromeYe,
        "MONOCHROME +R" => FilmSimulation::MonochromeR,
        "MONOCHROME +G" => FilmSimulation::MonochromeG,
        "SEPIA" => FilmSimulation::Sepia,
        "CLASSIC CHROME" => FilmSimulation::ClassicChrome,
        "ACROS" => FilmSimulation::Acros,
        "ACROS +YE" => FilmSimulation::AcrosYe,
        "ACROS +R" => FilmSimulation::AcrosR,
        "ACROS +G" => FilmSimulation::AcrosG,
        "ETERNA" => FilmSimulation::Eterna,
        "CLASSIC NEGATIVE" => FilmSimulation::ClassicNegative,
        "ETERNA BLEACH BYPASS" => FilmSimulation::EternaBleachBypass,
        "NOSTALGIC NEGATIVE" => FilmSimulation::NostalgicNegative,
        "REALA ACE" => FilmSimulation::RealaAce,
        _ => return None,
    })
}

/// One DB-row-shaped encoding of a meta plus typed values, built for
/// `save`.
struct Sheet {
    url: String,
    title: String,
    camera: String,
    sensor: String,
    exposure_compensation: Option<i32>,
    dynamic_range: Option<String>,
    d_range_priority: Option<String>,
    film_simulation: String,
    grain_effect: Option<String>,
    grain_size: Option<String>,
    color_chrome_effect: Option<String>,
    color_chrome_fx_blue: Option<String>,
    white_balance: Option<String>,
    color_temperature_k: Option<i32>,
    wb_shift_red: Option<i32>,
    wb_shift_blue: Option<i32>,
    highlight_tone: Option<i32>,
    shadow_tone: Option<i32>,
    color: Option<i32>,
    sharpness: Option<i32>,
    noise_reduction: Option<i32>,
    clarity: Option<i32>,
    monochromatic_color_wc: Option<i32>,
    monochromatic_color_mg: Option<i32>,
    lens_modulation_on: Option<i32>,
    color_space: Option<String>,
    smooth_skin: Option<String>,
    digital_teleconv_on: Option<i32>,
    portrait_enhancer: Option<String>,
}

/// Some(value) when the edited view states the field (it differs from
/// the activation base), None when the recipe leaves it unsaid. The
/// identity columns (title, camera, sensor) and film simulation are
/// always stated; film_simulation is NOT NULL in the schema.
impl From<(&RecipeMeta, &RawSettingsView, &RawSettingsView)> for Sheet {
    fn from((meta, s, base): (&RecipeMeta, &RawSettingsView, &RawSettingsView)) -> Self {
        // A field is stated when it moved from the activation snapshot
        // the edits began from. Two neutral fields never differ, so a
        // save from a fresh activation states nothing but identity and
        // film sim.
        let opt = |edited: i32, base: i32| (edited != base).then_some(edited);
        let opt_tok = |edited: String, base: &str| (edited != base).then_some(edited);
        let (grain_effect, grain_size) = grain_tokens(s.grain);
        let (base_ge, base_gs) = grain_tokens(base.grain);
        Self {
            url: url_for_title(&meta.title),
            title: meta.title.clone(),
            camera: meta.camera.clone(),
            sensor: meta.sensor.clone(),
            exposure_compensation: opt(s.exposure_bias_milli_ev, base.exposure_bias_milli_ev),
            dynamic_range: opt_tok(dr_token(s.dynamic_range), &dr_token(base.dynamic_range)),
            d_range_priority: opt_tok(
                dr_priority_token(s.d_range_priority).to_string(),
                dr_priority_token(base.d_range_priority),
            ),
            film_simulation: film_token(s.film_simulation).to_string(),
            grain_effect: opt_tok(grain_effect.to_string(), base_ge),
            grain_size: opt_tok(grain_size.to_string(), base_gs),
            color_chrome_effect: opt_tok(
                effect_token(s.color_chrome).to_string(),
                effect_token(base.color_chrome),
            ),
            color_chrome_fx_blue: opt_tok(
                effect_token(s.color_chrome_blue).to_string(),
                effect_token(base.color_chrome_blue),
            ),
            white_balance: opt_tok(
                wb_token(s.wb_source, s.white_balance).to_string(),
                wb_token(base.wb_source, base.white_balance),
            ),
            color_temperature_k: (s.wb_source == WhiteBalanceSource::CameraMode
                && s.white_balance == WhiteBalance::ColorTemperature)
                .then_some(s.color_temperature),
            wb_shift_red: opt(s.wb_shift_r, base.wb_shift_r),
            wb_shift_blue: opt(s.wb_shift_b, base.wb_shift_b),
            highlight_tone: opt(s.highlight_tone, base.highlight_tone),
            shadow_tone: opt(s.shadow_tone, base.shadow_tone),
            color: opt(s.color, base.color),
            sharpness: opt(s.sharpness, base.sharpness),
            noise_reduction: opt(s.noise_reduction, base.noise_reduction),
            clarity: opt(s.clarity, base.clarity),
            monochromatic_color_wc: opt(s.mono_warm_cool, base.mono_warm_cool),
            monochromatic_color_mg: opt(s.mono_green_magenta, base.mono_green_magenta),
            lens_modulation_on: opt(s.lens_modulation_on as i32, base.lens_modulation_on as i32),
            color_space: opt_tok(
                color_space_token(s.color_space).to_string(),
                color_space_token(base.color_space),
            ),
            smooth_skin: opt_tok(
                effect_token(s.smooth_skin).to_string(),
                effect_token(base.smooth_skin),
            ),
            digital_teleconv_on: opt(
                s.digital_teleconv_on as i32,
                base.digital_teleconv_on as i32,
            ),
            portrait_enhancer: opt_tok(
                portrait_token(s.portrait_enhancer).to_string(),
                portrait_token(base.portrait_enhancer),
            ),
        }
    }
}

/// Test-support DBs shared by the db and app test modules: an isolated
/// file built from the repo's own schema and FTS index files, so a
/// fixture cannot drift from the real DB.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub(crate) fn test_db(tag: &str) -> RecipeDb {
        let dir = std::env::temp_dir().join(format!("rawst-db-test-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.db");
        let _ = std::fs::remove_file(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../../settings/settings.sql"))
            .unwrap();
        conn.execute_batch(include_str!("../../settings/fts.sql"))
            .unwrap();
        RecipeDb { conn }
    }

    /// Insert one seed row. `cols` names extra (column, literal)
    /// pairs beyond the always-set ones; the caller writes the SQL
    /// literals. Bounded test input only.
    pub(crate) fn seed(db: &RecipeDb, url: &str, title: &str, film: &str, cols: &[(&str, &str)]) {
        let mut sql =
            "INSERT INTO settings (url, variant_index, seed, title, sensor, film_simulation"
                .to_string();
        for (col, _) in cols {
            if *col == "sensor" {
                continue;
            }
            sql.push_str(", ");
            sql.push_str(col);
        }
        let sensor = cols
            .iter()
            .find(|(col, _)| *col == "sensor")
            .map(|(_, v)| v.to_string())
            .unwrap_or("'X-TRANS V'".to_string());
        sql.push_str(") VALUES (?, 0, 'tests', ?, ");
        sql.push_str(&sensor);
        sql.push_str(", ?");
        for (col, v) in cols {
            if *col == "sensor" {
                continue;
            }
            sql.push_str(", ");
            sql.push_str(v);
        }
        sql.push(')');
        db.conn
            .execute(&sql, rusqlite::params![url, title, film])
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_support::test_db;

    #[test]
    fn url_slug_is_one_row_per_title() {
        assert_eq!(url_for_title("HP4 (Monochrome)"), "rawst:hp4-monochrome");
        assert_eq!(url_for_title("  My -- Recipe!! "), "rawst:my-recipe");
        assert_eq!(
            url_for_title("Padilla - Grainy Film Base"),
            "rawst:padilla-grainy-film-base"
        );
        assert_eq!(url_for_title("----------"), "rawst:");
    }

    #[test]
    fn every_column_round_trips() {
        // One view with a value in every column, saved against a
        // base that differs in every column, reloaded over that same
        // base: every stated column decodes back identically. Tone
        // columns carry wire x10, dial columns dial steps, TEXT
        // columns the canonical tokens.
        let db = test_db("round-trip");
        let meta = RecipeMeta {
            title: "Round Trip".to_string(),
            camera: "X-T5".to_string(),
            sensor: "X-TRANS V".to_string(),
        };
        let base = RawSettingsView {
            exposure_bias_milli_ev: -2000,
            dynamic_range: 100,
            d_range_priority: DRangePriority::Auto,
            film_simulation: FilmSimulation::Provia,
            grain: Grain::Off,
            wb_source: WhiteBalanceSource::AsShot,
            white_balance: WhiteBalance::AsShot,
            color_temperature: 2500,
            wb_shift_r: -9,
            wb_shift_b: -9,
            highlight_tone: -20,
            shadow_tone: 40,
            color: -4,
            sharpness: 4,
            noise_reduction: 4,
            clarity: 5,
            mono_warm_cool: -18,
            mono_green_magenta: 18,
            lens_modulation_on: false,
            color_space: ColorSpace::Srgb,
            smooth_skin: Effect::Strong,
            color_chrome: Effect::Off,
            color_chrome_blue: Effect::Strong,
            digital_teleconv_on: false,
            portrait_enhancer: PortraitEnhancer::Off,
            ..RawSettingsView::default()
        };
        let s = RawSettingsView {
            exposure_bias_milli_ev: 1667,
            dynamic_range: 400,
            d_range_priority: DRangePriority::Strong,
            film_simulation: FilmSimulation::AcrosR,
            grain: Grain::WeakLarge,
            wb_source: WhiteBalanceSource::CameraMode,
            white_balance: WhiteBalance::ColorTemperature,
            color_temperature: 5900,
            wb_shift_r: 3,
            wb_shift_b: -2,
            highlight_tone: 25,
            shadow_tone: -15,
            color: 4,
            sharpness: -2,
            noise_reduction: -3,
            clarity: -5,
            mono_warm_cool: 7,
            mono_green_magenta: -4,
            lens_modulation_on: true,
            color_space: ColorSpace::AdobeRgb,
            smooth_skin: Effect::Weak,
            color_chrome: Effect::Strong,
            color_chrome_blue: Effect::Weak,
            digital_teleconv_on: true,
            portrait_enhancer: PortraitEnhancer::Hard,
            ..RawSettingsView::default()
        };
        db.save(&meta, &s, &base).unwrap();
        let id = db
            .existing_for_url(&url_for_title("Round Trip"))
            .expect("the save must have written the row");
        let back = db.load(id).unwrap();
        assert_eq!(back.url, url_for_title("Round Trip"));
        assert_eq!(back.variant_index, 0);
        assert_eq!(back.meta, meta);
        assert_eq!(
            back.values_over(&base),
            s,
            "every stated column survives the round trip"
        );
        // Over the neutral view the unstated columns read back as
        // neutral, so a second consumer of the same row cannot
        // mistake absence for a value.
        let over_default = back.values_over(&RawSettingsView::default());
        assert_eq!(over_default.exposure_bias_milli_ev, 1667);
        assert_eq!(over_default.highlight_tone, 25);
    }

    #[test]
    fn overlay_is_sparse_under_the_nullable_schema() {
        // Settings columns are nullable and the seeds store NULL for
        // anything the source does not state, so the overlay is
        // sparse: a loaded recipe's non-NULL columns overwrite the
        // base, its NULL columns leave the base value in place. The
        // neutral view used for saving makes exactly the touched
        // fields non-NULL, nothing else.
        let db = test_db("overlay-base");
        let meta = RecipeMeta {
            title: "Overlay".into(),
            ..Default::default()
        };
        let s = RawSettingsView {
            film_simulation: FilmSimulation::ClassicChrome,
            highlight_tone: -10,
            ..RawSettingsView::default()
        };
        let base = RawSettingsView::default();
        db.save(&meta, &s, &base).unwrap();
        let row: (Option<i32>, Option<i32>) = db
            .conn
            .query_row(
                "SELECT highlight_tone, shadow_tone FROM settings WHERE url = 'rawst:overlay'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(row.0, Some(-10), "a value the view carries is stored");
        assert_eq!(row.1, None, "an untouched field is stored NULL, not 0");
        let id = db.existing_for_url("rawst:overlay").unwrap();
        let r = db.load(id).unwrap();
        let base = RawSettingsView {
            film_simulation: FilmSimulation::Velvia,
            highlight_tone: 40,
            shadow_tone: -20,
            color_temperature: 5555,
            ..Default::default()
        };
        let v = r.values_over(&base);
        assert_eq!(
            v.film_simulation,
            FilmSimulation::ClassicChrome,
            "the recipe's column wins"
        );
        assert_eq!(v.highlight_tone, -10, "the recipe's column wins");
        assert_eq!(v.shadow_tone, -20, "a NULL column keeps the base");
        assert_eq!(v.color_temperature, 5555, "a NULL column keeps the base");
    }

    #[test]
    fn same_url_save_replaces_the_row() {
        let db = test_db("replace");
        let meta = RecipeMeta {
            title: "Same Name".into(),
            ..Default::default()
        };
        let one = RawSettingsView {
            film_simulation: FilmSimulation::Velvia,
            ..Default::default()
        };
        let base = RawSettingsView::default();
        db.save(&meta, &one, &base).unwrap();
        let two = RawSettingsView {
            film_simulation: FilmSimulation::Astia,
            ..Default::default()
        };
        db.save(&meta, &two, &base).unwrap();
        let id = db.existing_for_url(&url_for_title("Same Name")).unwrap();
        let loaded = db.load(id).unwrap();
        assert_eq!(
            loaded
                .values_over(&RawSettingsView::default())
                .film_simulation,
            FilmSimulation::Astia
        );
    }

    #[test]
    fn unknown_film_token_leaves_the_base_untouched() {
        // FORTE CHROME appears in the seed DB on X-Trans VI pages but
        // has no enum value; loading it must not corrupt the view.
        let mut v = RawSettingsView {
            film_simulation: FilmSimulation::Eterna,
            ..Default::default()
        };
        apply_overlay(
            &mut v,
            &OverlayRow {
                film_simulation: Some("FORTE CHROME".to_string()),
                ..OverlayRow::empty()
            },
        );
        assert_eq!(v.film_simulation, FilmSimulation::Eterna);
    }

    #[test]
    fn search_matches_canon_tokens_and_titles() {
        let db = test_db("search");
        let seed = |url: &str, title: &str, film: &str| {
            db.conn
                .execute(
                    "INSERT INTO settings (url, variant_index, seed, title, film_simulation, sensor) \
                     VALUES (?1, 0, 'tests', ?2, ?3, 'X-TRANS V')",
                    rusqlite::params![url, title, film],
                )
                .unwrap();
        };
        seed("t:1", "HP4 Monochrome", "ACROS +R");
        seed("t:2", "Classic Chrome Negative", "CLASSIC CHROME");
        seed("t:3", "Velvia Standard", "VELVIA");
        // Title word hit, case-insensitive through the stemmer.
        let hits = db.search("monochrome");
        assert!(hits.iter().any(|h| h.title == "HP4 Monochrome"));
        // Canon-token hit on the film column.
        let hits = db.search("velvia");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Velvia Standard");
        assert!(db.search("nothing-matches-this").is_empty());
        assert!(db.search("").is_empty());
    }

    #[test]
    fn search_survives_fts_syntax_characters() {
        let db = test_db("fts-syntax");
        db.conn
            .execute(
                "INSERT INTO settings (url, variant_index, seed, title, sensor, film_simulation) \
                 VALUES ('t:1', 0, 'tests', 'HP4 Monochrome', 'X-TRANS IV', 'ACROS +R')",
                [],
            )
            .unwrap();
        // Raw punctuation would be FTS5 syntax errors without quoting.
        for query in ["\"", "*", "hp4\"", "NEAR", "AND OR", "hp4 (mono"] {
            let _ = db.search(query); // must not panic
        }
        assert_eq!(db.search("hp4").len(), 1);
    }

    #[test]
    fn grain_strength_off_wins_over_size() {
        assert_eq!(grain_from_tokens("OFF", "LARGE"), Grain::Off);
        assert_eq!(grain_from_tokens("WEAK", "OFF"), Grain::WeakSmall);
        assert_eq!(grain_from_tokens("STRONG", "LARGE"), Grain::StrongLarge);
        assert_eq!(grain_from_tokens("OFF", "SMALL"), Grain::Off);
    }

    #[test]
    fn overlay_is_sparse_over_the_base() {
        // Only the columns the row carries overwrite the base; NULL
        // columns leave the base value in place.
        let base = RawSettingsView {
            exposure_bias_milli_ev: -1000,
            color_temperature: 5555,
            film_simulation: FilmSimulation::Eterna,
            ..Default::default()
        };
        let mut v = base;
        apply_overlay(
            &mut v,
            &OverlayRow {
                exposure_compensation: Some(667),
                white_balance: Some("DAYLIGHT".to_string()),
                ..OverlayRow::empty()
            },
        );
        assert_eq!(v.exposure_bias_milli_ev, 667);
        assert_eq!(
            v.film_simulation,
            FilmSimulation::Eterna,
            "NULL column keeps the base"
        );
        assert_eq!(v.color_temperature, 5555, "NULL kelvin keeps the base");
        assert_eq!(v.wb_source, WhiteBalanceSource::CameraMode);
        assert_eq!(v.white_balance, WhiteBalance::Daylight);
    }

    #[test]
    fn kelvin_literal_fills_both_rows() {
        // The COLOR_TEMPERATURE token plus color_temperature_k: the WB
        // row shows the mode and the kelvin row the value.
        let mut v = RawSettingsView::default();
        apply_overlay(
            &mut v,
            &OverlayRow {
                white_balance: Some("COLOR_TEMPERATURE".to_string()),
                color_temperature_k: Some(5900),
                ..OverlayRow::empty()
            },
        );
        assert_eq!(v.white_balance, WhiteBalance::ColorTemperature);
        assert_eq!(v.wb_source, WhiteBalanceSource::CameraMode);
        assert_eq!(v.color_temperature, 5900);
    }

    #[test]
    fn wb_as_shot_token_restores_the_source() {
        let mut v = RawSettingsView {
            wb_source: WhiteBalanceSource::CameraMode,
            white_balance: WhiteBalance::Shade,
            ..Default::default()
        };
        apply_overlay(
            &mut v,
            &OverlayRow {
                white_balance: Some("AS_SHOT".to_string()),
                ..OverlayRow::empty()
            },
        );
        assert_eq!(v.wb_source, WhiteBalanceSource::AsShot);
        assert_eq!(v.white_balance, WhiteBalance::AsShot);
    }
}
