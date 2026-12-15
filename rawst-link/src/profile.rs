//! The 0xD185 conversion profile: the blob the camera returns after a RAF
//! upload (as-shot settings) and the patched form the host writes back to
//! apply a recipe.
//!
//! Layout: u16 LE numParams at +0, a PTP-string IOPCode at +2, zero padding,
//! then a table of signed LE u32 cells starting at byte 0x1FD. Cell 0 is
//! present but uncharacterized (always 0); named cells are 1..=29:
//!
//! 1 ShootingCondition (2 in every capture), 2 FileType, 3 ImageSize,
//! 4 ImageQuality, 5 ExposureBias (EV*1000), 6 DynamicRange,
//! 7 DRangePriority (0 Off, 1 Weak, 2 Strong, 3 Auto), 8 FilmSim,
//! 9 GrainEffect+Size, 10 ColorChrome, 11 white-balance source (1 as-shot,
//! 2 use cell 12), 12 white-balance mode, 13 WB shift R, 14 WB shift B,
//! 15 Kelvin, 16 HighlightTone, 17 ShadowTone, 18 Color, 19 Sharpness
//! (all signed x10), 20 NoiseReduction (code table), 21 LensModulationOpt,
//! 22 ColorSpace, 23 WarmAdjust (the warm-cool mono color axis, signed
//! dial x10: range ±9 on X-T3-era bodies, ±18 on newer), 24 SmoothSkin,
//! 25 ColorChromeBlue, 26 MonochromaticColor
//! magenta-green (x10), 27 Clarity (x10), 28 DigitalTeleConv (1 on, 2
//! off), 29 PortraitEnhancer (1 Off, 2 Soft, 3 Medium, 4 Hard; 0 is
//! neutral filler).
//!
//! In RawSettingsView the tone and color fields carry the wire value
//! unchanged (HighlightTone cell 15 reads as +1.5), except Color,
//! Sharpness, Clarity, and MonochromaticColor, whose grids are
//! whole-number steps.
//!
//! Four fields are read-only in the reference app (confirmed in the
//! live X RAW STUDIO): DynamicRange, DRangePriority, LensModulationOpt,
//! and DigitalTeleConv. They render the as-shot state; the reference
//! app refuses to edit them, and `apply_settings` implements the one
//! guard the vendor's camera needs (the DR as-shot cap, because an
//! above-as-shot render greens out). The TUI marks the matching rows
//! read-only. A programmatic caller can still write these arms, but
//! the camera's behavior for such writes matches the vendor app's
//! judgment that they are capture settings: make them read-only in
//! the caller too unless hardware capture proves otherwise.
//!
//! Camera reads are shorter than host writes (601/605/625/629 bytes have
//! been seen; the count of physically present cells shrinks on older
//! bodies while the order stays identical). The host always writes the
//! 629-byte form: numParams 29 (cells minus one), IOPCode length byte 9
//! counting the NUL, and 30 cells.

use crate::settings::{
    ColorSpace, DRangePriority, Effect, FilmSimulation, Grain, OutputFormat, PortraitEnhancer,
    WhiteBalance,
};
use crate::{Error, Result};

/// Byte offset of the first cell (index 0) in the blob.
pub const CELL_BASE: usize = 0x1FD;
/// Total cells in the host-write form, including uncharacterized cell 0.
pub const CELL_COUNT: usize = 30;
/// Blob length of the host-write form.
pub const HOST_WRITE_LEN: usize = CELL_BASE + 4 * CELL_COUNT;

// Named cells, FilmKit numbering (see module docs).
pub const CELL_SHOOTING_CONDITION: usize = 1;
pub const CELL_FILE_TYPE: usize = 2;
pub const CELL_IMAGE_SIZE: usize = 3;
pub const CELL_IMAGE_QUALITY: usize = 4;
pub const CELL_EXPOSURE_BIAS: usize = 5;
pub const CELL_DYNAMIC_RANGE: usize = 6;
pub const CELL_DRANGE_PRIORITY: usize = 7;
pub const CELL_FILM_SIMULATION: usize = 8;
pub const CELL_GRAIN_EFFECT: usize = 9;
pub const CELL_COLOR_CHROME: usize = 10;
pub const CELL_WB_SOURCE: usize = 11;
pub const CELL_WB_MODE: usize = 12;
pub const CELL_WB_SHIFT_R: usize = 13;
pub const CELL_WB_SHIFT_B: usize = 14;
pub const CELL_WB_COLOR_TEMP: usize = 15;
pub const CELL_HIGHLIGHT_TONE: usize = 16;
pub const CELL_SHADOW_TONE: usize = 17;
pub const CELL_COLOR: usize = 18;
pub const CELL_SHARPNESS: usize = 19;
pub const CELL_NOISE_REDUCTION: usize = 20;
pub const CELL_LENS_MODULATION: usize = 21;
pub const CELL_COLOR_SPACE: usize = 22;
/// The warm-cool mono color axis, signed x10; X RAW Studio's own
/// getters expose it under both the legacy name BlackImageTone and
/// WarmAdjust.
pub const CELL_MONO_WARM_COOL: usize = 23;
pub const CELL_SMOOTH_SKIN: usize = 24;
pub const CELL_COLOR_CHROME_BLUE: usize = 25;
pub const CELL_MONO_GREEN_MAGENTA: usize = 26;
pub const CELL_CLARITY: usize = 27;
/// 1 on, 2 off, confirmed against the X RAW Studio binary's value
/// table.
pub const CELL_DIGITAL_TELECONV: usize = 28;
/// Portrait enhancer: 1 Off, 2 Soft, 3 Medium, 4 Hard; 0 is neutral
/// filler that hosts and short camera reads carry.
pub const CELL_PORTRAIT_ENHANCER: usize = 29;

/// IOPCode used when no camera profile supplies one (an X-T30's).
pub const DEFAULT_IOP_CODE: &str = "FF159502";

/// Noise-reduction cell codes, keyed by the camera's -4..=4 setting level.
const NR_CODES: [(i32, i32); 9] = [
    (4, 0x5000),
    (3, 0x6000),
    (2, 0x0000),
    (1, 0x1000),
    (0, 0x2000),
    (-1, 0x3000),
    (-2, 0x4000),
    (-3, 0x7000),
    (-4, 0x8000),
];

pub fn noise_reduction_to_wire(level: i32) -> Result<i32> {
    NR_CODES
        .iter()
        .find(|(l, _)| *l == level)
        .map(|(_, code)| *code)
        .ok_or(Error::UnsupportedValue {
            field: "noise_reduction",
            value: level as i64,
        })
}

pub fn noise_reduction_from_wire(code: i32) -> i32 {
    NR_CODES
        .iter()
        .find(|(_, c)| *c == code)
        .map(|(l, _)| *l)
        .unwrap_or(0)
}

/// The camera's conversion profile, kept as the exact bytes read: patching
/// writes single cells and leaves every other byte untouched, so no
/// field is ever rebuilt from a lossy decode.
#[derive(Debug, Clone)]
pub struct Profile {
    bytes: Vec<u8>,
    /// Cell count physically present in `bytes`.
    cells: usize,
    iop_code: String,
}

impl Profile {
    /// Parse a camera-read blob. The cell table sits at a fixed byte
    /// offset in every observed profile, so a blob is accepted only
    /// when it reads sanely there: the DynamicRange cell holds
    /// 100/200/400 and the film-simulation cell a known code.
    /// Anything else is rejected rather than written to.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < CELL_BASE + 4 {
            return Err(Error::SettingsTooShort {
                got: bytes.len(),
                need: CELL_BASE + 4,
            });
        }
        let num_params = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if num_params == 0 || num_params > CELL_COUNT + 1 {
            return Err(Error::BadSettingsHeader {
                size: bytes.len() as u16,
                marker: num_params as u16,
            });
        }
        let iop_code = read_iop_code(bytes)?;
        let cells = (bytes.len() - CELL_BASE) / 4;
        if cells >= 2 {
            let dr = cell_at(bytes, CELL_BASE, CELL_DYNAMIC_RANGE);
            let film = cell_at(bytes, CELL_BASE, CELL_FILM_SIMULATION);
            // The cell holds either a rawst-writable value or one of
            // the camera-shot states; anything else means the base
            // guess is wrong or the blob is not a profile.
            if (DYNAMIC_RANGE_STEPS.contains(&dr) || DYNAMIC_RANGE_SHOT_STATES.contains(&dr))
                && (1..=0x14).contains(&film)
            {
                return Ok(Self {
                    bytes: bytes.to_vec(),
                    cells,
                    iop_code,
                });
            }
        }
        Err(Error::BadSettingsHeader {
            size: bytes.len() as u16,
            marker: num_params as u16,
        })
    }

    /// Number of cells physically present.
    pub fn cell_count(&self) -> usize {
        self.cells
    }

    /// The exact bytes as read from the camera.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The IOPCode string from the blob header.
    pub fn iop_code(&self) -> &str {
        &self.iop_code
    }

    pub fn cell(&self, index: usize) -> Option<i32> {
        if index >= self.cells {
            return None;
        }
        Some(cell_at(&self.bytes, CELL_BASE, index))
    }

    pub fn set_cell(&mut self, index: usize, value: i32) -> Result<()> {
        if index >= self.cells {
            return Err(Error::BadCellIndex {
                index,
                count: self.cells,
            });
        }
        let off = CELL_BASE + 4 * index;
        self.bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    /// The as-shot dynamic range of the loaded RAF (cell 6), when the
    /// cell exists and holds a percentage. A requested DR above this
    /// value is capped to it before writing: higher values render with a
    /// heavy green cast.
    pub fn as_shot_dynamic_range(&self) -> Option<i32> {
        match self.cell(CELL_DYNAMIC_RANGE) {
            Some(v) if DYNAMIC_RANGE_STEPS.contains(&v) => Some(v),
            _ => None,
        }
    }

    /// Build the 629-byte host-write form: the camera's IOPCode, every
    /// cell the camera supplied, and capture-verified defaults for any
    /// trailing cells the body did not send.
    pub fn to_host_write_form(&self) -> Vec<u8> {
        let mut b = vec![0u8; HOST_WRITE_LEN];
        b[0..2].copy_from_slice(&((CELL_COUNT - 1) as u16).to_le_bytes());
        // IOPCode string: length byte counts the NUL, matching every
        // inspected host write.
        let units: Vec<u16> = self.iop_code.encode_utf16().take(16).collect();
        let mut off = 2;
        b[off] = (units.len() + 1) as u8;
        off += 1;
        for u in &units {
            b[off..off + 2].copy_from_slice(&u.to_le_bytes());
            off += 2;
        }
        b[off..off + 2].copy_from_slice(&0u16.to_le_bytes());
        for i in 0..CELL_COUNT {
            let value = self.cell(i).or_else(|| default_cell(i)).unwrap_or(0);
            let o = CELL_BASE + 4 * i;
            b[o..o + 4].copy_from_slice(&value.to_le_bytes());
        }
        b
    }
}

/// Value of one cell in a blob at the given base, 0 when the bytes are
/// cut off (cameras claim more cells than they send).
fn cell_at(bytes: &[u8], base: usize, index: usize) -> i32 {
    let off = base + 4 * index;
    if off + 4 > bytes.len() {
        return 0;
    }
    i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
}

/// Defaults for cells the camera did not send, taken from the committed
/// 629-byte host-write capture (tests/fixtures/xt5_d185_2.bin, cells 9,
/// 10, 11, 21, 22 hold 1; the rest hold 0 or a code-table value).
fn default_cell(index: usize) -> Option<i32> {
    Some(match index {
        CELL_SHOOTING_CONDITION => 2,
        CELL_FILE_TYPE => 7,
        CELL_IMAGE_SIZE => 7,
        CELL_IMAGE_QUALITY => 2,
        CELL_DYNAMIC_RANGE => 100,
        CELL_FILM_SIMULATION => 1,
        CELL_GRAIN_EFFECT => 1,
        CELL_COLOR_CHROME => 1,
        CELL_WB_SOURCE => 1,
        CELL_NOISE_REDUCTION => 0x2000,
        CELL_LENS_MODULATION => 1,
        CELL_COLOR_SPACE => 1,
        _ => 0,
    })
}

fn read_iop_code(bytes: &[u8]) -> Result<String> {
    if bytes.len() < 3 {
        return Err(Error::TruncatedPacket);
    }
    let count = bytes[2] as usize;
    let mut chars = Vec::with_capacity(count);
    let mut off = 3;
    for _ in 0..count {
        if off + 2 > bytes.len() {
            break;
        }
        let u = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
        off += 2;
        if u == 0 {
            break;
        }
        chars.push(u);
    }
    if chars.is_empty() {
        return Ok(DEFAULT_IOP_CODE.to_string());
    }
    String::from_utf16(&chars).map_err(|_| Error::TruncatedPacket)
}

/// Decode the profile's cells into the typed settings view. The decode is
/// lenient by design: unknown or missing values fall back to neutral
/// defaults rather than failing, since the read must succeed for any
/// camera the parser validated.
pub fn read_settings(profile: &Profile) -> RawSettingsView {
    let cell = |i: usize| profile.cell(i).or_else(|| default_cell(i)).unwrap_or(0);
    let wb_source = match cell(CELL_WB_SOURCE) {
        2 => WhiteBalanceSource::CameraMode,
        _ => WhiteBalanceSource::AsShot,
    };
    RawSettingsView {
        shooting_condition: cell(CELL_SHOOTING_CONDITION),
        file_type: OutputFormat::from_wire_or_default(cell(CELL_FILE_TYPE)),
        image_size: cell(CELL_IMAGE_SIZE),
        image_quality: cell(CELL_IMAGE_QUALITY),
        exposure_bias_milli_ev: cell(CELL_EXPOSURE_BIAS),
        dynamic_range: cell(CELL_DYNAMIC_RANGE),
        d_range_priority: DRangePriority::from_wire_or_default(cell(CELL_DRANGE_PRIORITY)),
        film_simulation: FilmSimulation::from_wire_or_default(cell(CELL_FILM_SIMULATION)),
        grain: Grain::from_wire(cell(CELL_GRAIN_EFFECT)),
        wb_source,
        white_balance: WhiteBalance::from_wire_or_default(cell(CELL_WB_MODE)),
        wb_shift_r: cell(CELL_WB_SHIFT_R),
        wb_shift_b: cell(CELL_WB_SHIFT_B),
        color_temperature: cell(CELL_WB_COLOR_TEMP),
        highlight_tone: cell(CELL_HIGHLIGHT_TONE),
        shadow_tone: cell(CELL_SHADOW_TONE),
        color: cell(CELL_COLOR) / 10,
        sharpness: cell(CELL_SHARPNESS) / 10,
        noise_reduction: noise_reduction_from_wire(cell(CELL_NOISE_REDUCTION)),
        lens_modulation_on: cell(CELL_LENS_MODULATION) == 1,
        color_space: if cell(CELL_COLOR_SPACE) == 2 {
            ColorSpace::AdobeRgb
        } else {
            ColorSpace::Srgb
        },
        smooth_skin: Effect::from_wire_or_default_1based(cell(CELL_SMOOTH_SKIN)),
        color_chrome: Effect::from_wire_or_default_1based(cell(CELL_COLOR_CHROME)),
        color_chrome_blue: Effect::from_wire_or_default_1based(cell(CELL_COLOR_CHROME_BLUE)),
        mono_warm_cool: cell(CELL_MONO_WARM_COOL) / 10,
        mono_green_magenta: cell(CELL_MONO_GREEN_MAGENTA) / 10,
        clarity: cell(CELL_CLARITY) / 10,
        digital_teleconv_on: cell(CELL_DIGITAL_TELECONV) == 1,
        portrait_enhancer: PortraitEnhancer::from_wire_or_default(cell(CELL_PORTRAIT_ENHANCER)),
    }
}

/// The typed view of a profile, with neutral values for cells the camera
/// did not send. Used as the base for patching and as the TUI's panel
/// state. The neutral values are camera-legal: the pane starts with
/// values every body accepts, so resetting an empty pane never
/// produces a sendable-less state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawSettingsView {
    pub shooting_condition: i32,
    pub file_type: OutputFormat,
    pub image_size: i32,
    pub image_quality: i32,
    pub exposure_bias_milli_ev: i32,
    pub dynamic_range: i32,
    pub d_range_priority: DRangePriority,
    pub film_simulation: FilmSimulation,
    pub grain: Grain,
    pub wb_source: WhiteBalanceSource,
    pub white_balance: WhiteBalance,
    pub wb_shift_r: i32,
    pub wb_shift_b: i32,
    pub color_temperature: i32,
    /// Highlight tone as the wire value (x10: 15 is +1.5), matching the
    /// camera's half-step grid on Std2 bodies.
    pub highlight_tone: i32,
    /// Shadow tone as the wire value (x10: 15 is +1.5).
    pub shadow_tone: i32,
    pub color: i32,
    pub sharpness: i32,
    pub noise_reduction: i32,
    pub lens_modulation_on: bool,
    pub color_space: ColorSpace,
    pub smooth_skin: Effect,
    pub color_chrome: Effect,
    pub color_chrome_blue: Effect,
    /// Warm-cool mono color axis, whole steps of the signed x10 cell.
    pub mono_warm_cool: i32,
    pub mono_green_magenta: i32,
    pub clarity: i32,
    pub digital_teleconv_on: bool,
    pub portrait_enhancer: PortraitEnhancer,
}

impl Default for RawSettingsView {
    /// Neutral values every camera accepts. Two cells leave the
    /// zero default: a plain 0 sits on no camera's dynamic-range
    /// and Kelvin grids, so the neutral view carries DR 100 and
    /// 5500 K instead.
    fn default() -> Self {
        Self {
            dynamic_range: 100,
            color_temperature: 5500,
            ..Self {
                shooting_condition: 0,
                file_type: Default::default(),
                image_size: 0,
                image_quality: 0,
                exposure_bias_milli_ev: 0,
                dynamic_range: 0,
                d_range_priority: Default::default(),
                film_simulation: Default::default(),
                grain: Default::default(),
                wb_source: WhiteBalanceSource::default(),
                white_balance: Default::default(),
                wb_shift_r: 0,
                wb_shift_b: 0,
                color_temperature: 0,
                highlight_tone: 0,
                shadow_tone: 0,
                color: 0,
                sharpness: 0,
                noise_reduction: 0,
                lens_modulation_on: false,
                color_space: Default::default(),
                smooth_skin: Default::default(),
                color_chrome: Default::default(),
                color_chrome_blue: Default::default(),
                mono_warm_cool: 0,
                mono_green_magenta: 0,
                clarity: 0,
                digital_teleconv_on: false,
                portrait_enhancer: Default::default(),
            }
        }
    }
}

/// Which white balance the conversion uses: the RAF's own, or the mode
/// written into the profile's WB cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteBalanceSource {
    #[default]
    AsShot,
    CameraMode,
}

/// The exposure-bias cell's legal values, in milli-EV: the 1/3-EV grid
/// up to the -2..+3 EV range, measured on hardware (probe-out/expo,
/// 2025): on-grid values render at their face value, off-grid values
/// are accepted on the wire but silently ignored at render time.
pub const EXPOSURE_BIAS_STEPS_MILLI_EV: [i32; 16] = [
    -2000, -1667, -1333, -1000, -667, -333, 0, 333, 667, 1000, 1333, 1667, 2000, 2333, 2667, 3000,
];

/// The dynamic-range cell's values rawst may write, in wire units:
/// 100, 200, and 400 (%). `Profile::parse` additionally accepts two
/// camera-shot states rawst never writes, see `DYNAMIC_RANGE_SHOT_STATES`.
pub const DYNAMIC_RANGE_STEPS: [i32; 3] = [100, 200, 400];

/// Extra dynamic-range values an as-shot profile can carry, from
/// measured d185 evidence (fujifilm-ptp-reference docs/06, built on
/// libfuji/FilmKit/fujicli captures): -1 is the DR-Auto state (no
/// proven Auto encoding exists; renders like DR100), 800 is HDR
/// capture (HDR800+ pairs it with cell 7 = 3). Capture-time camera
/// states: the DR row is read-only on the camera path and the write
/// path accepts only `DYNAMIC_RANGE_STEPS`.
pub const DYNAMIC_RANGE_SHOT_STATES: [i32; 2] = [-1, 800];

/// Validate an exposure-bias request against the render grid: the
/// value is either written as-is or rejected, never silently ignored
/// by the camera as an off-grid request would be.
pub fn exposure_bias_for_wire(milli_ev: i32) -> Result<i32> {
    if EXPOSURE_BIAS_STEPS_MILLI_EV.contains(&milli_ev) {
        Ok(milli_ev)
    } else {
        Err(Error::UnsupportedValue {
            field: "exposure_bias_milli_ev",
            value: milli_ev as i64,
        })
    }
}

/// Write the cells where `new` differs from `base` into `profile`,
/// leaving every other byte untouched. A requested dynamic range above
/// the RAF's as-shot value is capped to the as-shot value (higher values
/// render with a green cast). The shooting-condition, image-size,
/// and image-quality cells are never written either: they are the
/// camera's own choices, not host settings, and patch-in-place already
/// preserves them. A dynamic-range request that is not 100/200/400 is
/// ignored rather than written, so a default-zero view cannot corrupt
/// the cell. `model` is the camera's USB product string, which decides
/// how a requested Kelvin value snaps to a value the body honors.
pub fn apply_settings(
    profile: &mut Profile,
    new: &RawSettingsView,
    base: &RawSettingsView,
    model: &str,
) -> Result<()> {
    let set = |profile: &mut Profile, cell: usize, value: i32| profile.set_cell(cell, value);
    if new.file_type != base.file_type {
        set(profile, CELL_FILE_TYPE, new.file_type.wire())?;
    }
    if new.exposure_bias_milli_ev != base.exposure_bias_milli_ev {
        set(
            profile,
            CELL_EXPOSURE_BIAS,
            exposure_bias_for_wire(new.exposure_bias_milli_ev)?,
        )?;
    }
    if new.dynamic_range != base.dynamic_range && DYNAMIC_RANGE_STEPS.contains(&new.dynamic_range) {
        let capped = match profile.as_shot_dynamic_range() {
            Some(shot) if new.dynamic_range > shot => shot,
            _ => new.dynamic_range,
        };
        set(profile, CELL_DYNAMIC_RANGE, capped)?;
    }
    if new.d_range_priority != base.d_range_priority {
        set(profile, CELL_DRANGE_PRIORITY, new.d_range_priority.wire())?;
    }
    if new.film_simulation != base.film_simulation {
        set(profile, CELL_FILM_SIMULATION, new.film_simulation.wire())?;
    }
    if new.grain != base.grain {
        set(profile, CELL_GRAIN_EFFECT, new.grain.wire())?;
    }
    if new.wb_source != base.wb_source || new.white_balance != base.white_balance {
        // Both cells go together, matching the camera's own as-shot
        // pairs (source 1 with mode 0): the camera validates nothing,
        // so a mode value left behind a source switch back to As Shot
        // would keep steering the render.
        match new.wb_source {
            WhiteBalanceSource::AsShot => {
                set(profile, CELL_WB_SOURCE, 1)?;
                set(profile, CELL_WB_MODE, 0)?;
            }
            WhiteBalanceSource::CameraMode => {
                set(profile, CELL_WB_SOURCE, 2)?;
                set(profile, CELL_WB_MODE, new.white_balance.wire())?;
            }
        }
    }
    if new.wb_shift_r != base.wb_shift_r {
        // The camera ignores out-of-range shifts instead of clamping.
        set(profile, CELL_WB_SHIFT_R, new.wb_shift_r.clamp(-9, 9))?;
    }
    if new.wb_shift_b != base.wb_shift_b {
        set(profile, CELL_WB_SHIFT_B, new.wb_shift_b.clamp(-9, 9))?;
    }
    if new.color_temperature != base.color_temperature {
        let honored = crate::settings::kelvin_for_model(new.color_temperature, model);
        set(profile, CELL_WB_COLOR_TEMP, honored)?;
    }
    if new.highlight_tone != base.highlight_tone {
        set(profile, CELL_HIGHLIGHT_TONE, new.highlight_tone)?;
    }
    if new.shadow_tone != base.shadow_tone {
        set(profile, CELL_SHADOW_TONE, new.shadow_tone)?;
    }
    if new.color != base.color {
        set(profile, CELL_COLOR, new.color * 10)?;
    }
    if new.sharpness != base.sharpness {
        set(profile, CELL_SHARPNESS, new.sharpness * 10)?;
    }
    if new.noise_reduction != base.noise_reduction {
        set(
            profile,
            CELL_NOISE_REDUCTION,
            noise_reduction_to_wire(new.noise_reduction)?,
        )?;
    }
    if new.lens_modulation_on != base.lens_modulation_on {
        set(
            profile,
            CELL_LENS_MODULATION,
            if new.lens_modulation_on { 1 } else { 2 },
        )?;
    }
    if new.color_space != base.color_space {
        set(profile, CELL_COLOR_SPACE, new.color_space.wire())?;
    }
    if new.smooth_skin != base.smooth_skin {
        set(profile, CELL_SMOOTH_SKIN, new.smooth_skin.wire_1based())?;
    }
    if new.color_chrome != base.color_chrome {
        set(profile, CELL_COLOR_CHROME, new.color_chrome.wire_1based())?;
    }
    if new.color_chrome_blue != base.color_chrome_blue {
        set(
            profile,
            CELL_COLOR_CHROME_BLUE,
            new.color_chrome_blue.wire_1based(),
        )?;
    }
    if new.mono_warm_cool != base.mono_warm_cool {
        set(profile, CELL_MONO_WARM_COOL, new.mono_warm_cool * 10)?;
    }
    if new.mono_green_magenta != base.mono_green_magenta {
        set(
            profile,
            CELL_MONO_GREEN_MAGENTA,
            new.mono_green_magenta * 10,
        )?;
    }
    if new.clarity != base.clarity {
        set(profile, CELL_CLARITY, new.clarity * 10)?;
    }
    if new.digital_teleconv_on != base.digital_teleconv_on {
        set(
            profile,
            CELL_DIGITAL_TELECONV,
            if new.digital_teleconv_on { 1 } else { 2 },
        )?;
    }
    if new.portrait_enhancer != base.portrait_enhancer {
        set(
            profile,
            CELL_PORTRAIT_ENHANCER,
            new.portrait_enhancer.wire(),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
        std::fs::read(&path).unwrap_or_else(|_| {
            panic!("fixture {name} missing; see tests/fixtures/README for sources")
        })
    }

    #[test]
    fn parses_fixture_captures() {
        // xt5_d185_2.bin is a host-write capture with ImageQuality 3
        // (Normal); the two camera-read captures use 2 (Fine).
        let expect_quality = |name: &str| if name == "xt5_d185_2.bin" { 3 } else { 2 };
        for name in [
            "xt5_d185_initial.bin",
            "xt5_d185_3_to_host.bin",
            "xt5_d185_2.bin",
        ] {
            let raw = fixture(name);
            let p = Profile::parse(&raw).expect(name);
            assert_eq!(p.cell(CELL_SHOOTING_CONDITION), Some(2), "{name}");
            assert_eq!(p.cell(CELL_FILE_TYPE), Some(7), "{name}");
            assert_eq!(p.cell(CELL_IMAGE_SIZE), Some(7), "{name}");
            assert_eq!(
                p.cell(CELL_IMAGE_QUALITY),
                Some(expect_quality(name)),
                "{name}"
            );
            assert_eq!(p.cell(CELL_DYNAMIC_RANGE), Some(100), "{name}");
            assert_eq!(p.cell(CELL_FILM_SIMULATION), Some(1), "{name}");
            // 0x7000 is high-ISO NR -3 in the code table.
            assert_eq!(p.cell(CELL_NOISE_REDUCTION), Some(0x7000), "{name}");
            assert_eq!(p.cell(CELL_WB_SOURCE), Some(1), "{name}");
            assert_eq!(p.cell(CELL_WB_MODE), Some(0), "{name}");
        }
    }

    #[test]
    fn cell_base_is_one_f_d_not_two_zero_one() {
        // The historic bug this guards against: treating 0x201 as the base.
        // Cell 6 (DR, value 100) sits at 0x1FD + 24 = 0x215; a 0x201-based
        // read of "cell 5" would land on the same bytes.
        let p = Profile::parse(&fixture("xt5_d185_2.bin")).unwrap();
        assert_eq!(CELL_BASE, 0x1FD);
        let dr_off = CELL_BASE + 4 * CELL_DYNAMIC_RANGE;
        assert_eq!(dr_off, 0x215);
        assert_eq!(
            i32::from_le_bytes(p.as_bytes()[0x215..0x219].try_into().unwrap()),
            100
        );
    }

    #[test]
    fn host_write_form_shape() {
        let p = Profile::parse(&fixture("xt5_d185_initial.bin")).unwrap();
        let b = p.to_host_write_form();
        assert_eq!(b.len(), HOST_WRITE_LEN);
        assert_eq!(b.len(), 629);
        assert_eq!(u16::from_le_bytes([b[0], b[1]]), 29);
        assert_eq!(b[2], 9); // IOPCode length byte counts the NUL
        assert_eq!(p.iop_code(), "FF129504");
        // Cells the camera supplied are copied verbatim.
        assert_eq!(cell_at(&b, CELL_BASE, CELL_FILE_TYPE), 7);
        assert_eq!(cell_at(&b, CELL_BASE, CELL_NOISE_REDUCTION), 0x7000);
        // Trailing cells the 601-byte body did not send take the defaults.
        assert_eq!(cell_at(&b, CELL_BASE, CELL_COLOR_CHROME_BLUE), 0);
        assert_eq!(cell_at(&b, CELL_BASE, CELL_SMOOTH_SKIN), 0);
        assert_eq!(cell_at(&b, CELL_BASE, CELL_PORTRAIT_ENHANCER), 0);
    }

    #[test]
    fn patch_touches_only_changed_cells() {
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        let base = read_settings(&p);
        let mut new = base;
        new.film_simulation = FilmSimulation::ClassicChrome;
        new.highlight_tone = 20;
        apply_settings(&mut p, &new, &base, "X-T30").unwrap();
        // Only the film-sim and highlight cells differ from the original.
        let original = &raw[..];
        let patched = p.as_bytes();
        let mut diffs = Vec::new();
        for i in 0..p.cell_count() {
            let off = CELL_BASE + 4 * i;
            if patched[off..off + 4] != original[off..off + 4] {
                diffs.push(i);
            }
        }
        assert_eq!(diffs, vec![CELL_FILM_SIMULATION, CELL_HIGHLIGHT_TONE]);
        assert_eq!(p.cell(CELL_FILM_SIMULATION), Some(11));
        assert_eq!(p.cell(CELL_HIGHLIGHT_TONE), Some(20));
    }

    #[test]
    fn dynamic_range_is_capped_to_as_shot() {
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        let base = read_settings(&p);
        assert_eq!(base.dynamic_range, 100);
        let mut new = base;
        new.dynamic_range = 400;
        apply_settings(&mut p, &new, &base, "X-T30").unwrap();
        assert_eq!(p.cell(CELL_DYNAMIC_RANGE), Some(100));
    }

    #[test]
    fn new_setting_cells_decode_and_round_trip() {
        // The four cells the TUI's new rows ride on: 7 D-Range
        // priority, 23 warm-cool (dial = wire/10), 28 teleconverter,
        // 29 portrait enhancer. The 629-byte capture carries them all
        // physically; a 3 as-shot value additionally proves the wired
        // portrait code off the neutral filler 0.
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        p.set_cell(CELL_DRANGE_PRIORITY, 2).unwrap();
        p.set_cell(CELL_MONO_WARM_COOL, 70).unwrap();
        p.set_cell(CELL_DIGITAL_TELECONV, 1).unwrap();
        p.set_cell(CELL_PORTRAIT_ENHANCER, 3).unwrap();
        let base = read_settings(&p);
        assert_eq!(base.d_range_priority, DRangePriority::Strong);
        assert_eq!(base.mono_warm_cool, 7, "wire 70 decodes as dial +7");
        assert!(base.digital_teleconv_on);
        assert_eq!(base.portrait_enhancer, PortraitEnhancer::Medium);
        // Stepping each through apply_settings writes back the wire
        // domain: 3 for Auto, dial x10, 2 for off, 4 for Hard.
        let mut new = base;
        new.d_range_priority = DRangePriority::Auto;
        new.mono_warm_cool = -9;
        new.digital_teleconv_on = false;
        new.portrait_enhancer = PortraitEnhancer::Hard;
        apply_settings(&mut p, &new, &base, "X-T5").unwrap();
        assert_eq!(p.cell(CELL_DRANGE_PRIORITY), Some(3));
        assert_eq!(p.cell(CELL_MONO_WARM_COOL), Some(-90));
        assert_eq!(p.cell(CELL_DIGITAL_TELECONV), Some(2));
        assert_eq!(p.cell(CELL_PORTRAIT_ENHANCER), Some(4));
        // A decoded view re-reads identically: the round trip is
        // closed on the wire values, not the dial-scale fields.
        let back = read_settings(&p);
        assert_eq!(back.d_range_priority, DRangePriority::Auto);
        assert_eq!(back.mono_warm_cool, -9);
        assert!(!back.digital_teleconv_on);
        assert_eq!(back.portrait_enhancer, PortraitEnhancer::Hard);
    }

    #[test]
    fn short_read_decodes_absent_new_cells_as_defaults() {
        // A 601-byte read stops at cell 22: warm-cool, teleconverter,
        // and portrait enhancer are not physically present, so the
        // view carries the filler decode rather than a camera value.
        let raw = fixture("xt5_d185_initial.bin");
        let p = Profile::parse(&raw).unwrap();
        assert_eq!(p.cell_count(), 23);
        let view = read_settings(&p);
        assert_eq!(view.d_range_priority, DRangePriority::Off);
        assert_eq!(view.mono_warm_cool, 0);
        assert!(!view.digital_teleconv_on);
        assert_eq!(view.portrait_enhancer, PortraitEnhancer::Off);
    }

    #[test]
    fn default_view_carries_supported_dr_and_kelvin() {
        // The neutral view must sit on every grid: a plain 0 is on
        // no camera's dynamic-range or Kelvin lists, so the Fixed
        // defaults carry DR 100 and 5500 K and `R` never leaves the
        // no-picture baseline unsupported.
        let d = RawSettingsView::default();
        assert_eq!(d.dynamic_range, 100);
        assert_eq!(d.color_temperature, 5500);
    }

    #[test]
    fn wb_change_sets_source_and_mode() {
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        let base = read_settings(&p);
        let mut new = base;
        new.wb_source = WhiteBalanceSource::CameraMode;
        new.white_balance = WhiteBalance::Shade;
        apply_settings(&mut p, &new, &base, "X-T30").unwrap();
        assert_eq!(p.cell(CELL_WB_SOURCE), Some(2));
        assert_eq!(p.cell(CELL_WB_MODE), Some(0x8006));
    }

    #[test]
    fn returning_to_as_shot_clears_the_mode_cell() {
        // Changing WB then asking for As Shot must restore the pair the
        // camera's own as-shot profile carries (source 1, mode 0), not
        // only the source: the camera stores whatever lands in the
        // cells without validation, so a leftover mode value survives
        // the source switch and the render keeps using it.
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        let base = read_settings(&p);
        let mut new = base;
        new.wb_source = WhiteBalanceSource::CameraMode;
        new.white_balance = WhiteBalance::Shade;
        apply_settings(&mut p, &new, &base, "X-T30").unwrap();
        assert_eq!(p.cell(CELL_WB_MODE), Some(0x8006));
        let back = read_settings(&p);
        let mut restored = back;
        restored.wb_source = WhiteBalanceSource::AsShot;
        restored.white_balance = WhiteBalance::AsShot;
        apply_settings(&mut p, &restored, &back, "X-T30").unwrap();
        assert_eq!(p.cell(CELL_WB_SOURCE), Some(1));
        assert_eq!(p.cell(CELL_WB_MODE), Some(0));
    }

    #[test]
    fn kelvin_snaps_when_patched() {
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        let base = read_settings(&p);
        let mut new = base;
        new.wb_source = WhiteBalanceSource::CameraMode;
        new.white_balance = WhiteBalance::ColorTemperature;
        new.color_temperature = 5555;
        // On a preset-limited body 5555 K is not honored.
        apply_settings(&mut p, &new, &base, "X-T30").unwrap();
        assert_eq!(p.cell(CELL_WB_COLOR_TEMP), Some(5600));
        // A fine-step body rounds to the nearest 10 K.
        let mut p = Profile::parse(&raw).unwrap();
        apply_settings(&mut p, &new, &base, "X-T5").unwrap();
        assert_eq!(p.cell(CELL_WB_COLOR_TEMP), Some(5560));
    }

    #[test]
    fn default_view_writes_no_camera_owned_cells() {
        // A default view (all zeros) against a real profile must not
        // write the camera-owned cells: shooting condition, image size,
        // image quality (stay by patch-in-place), and dynamic range
        // (guarded to valid codes).
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        let base = read_settings(&p);
        apply_settings(&mut p, &RawSettingsView::default(), &base, "X-T30").unwrap();
        for cell in [
            CELL_SHOOTING_CONDITION,
            CELL_IMAGE_SIZE,
            CELL_IMAGE_QUALITY,
            CELL_DYNAMIC_RANGE,
        ] {
            let off = CELL_BASE + 4 * cell;
            assert_eq!(
                p.as_bytes()[off..off + 4],
                raw[off..off + 4],
                "cell {cell} must keep the camera's value"
            );
        }
    }

    #[test]
    fn rejects_garbage() {
        assert!(Profile::parse(&[0u8; 64]).is_err());
        let mut b = fixture("xt5_d185_2.bin");
        // Break the film-sim cell so no candidate base validates.
        let off = CELL_BASE + 4 * CELL_FILM_SIMULATION;
        b[off..off + 4].copy_from_slice(&0xFFFFi32.to_le_bytes());
        assert!(Profile::parse(&b).is_err());
    }

    #[test]
    fn rejects_a_shifted_cell_table() {
        // The cell table lives at a fixed offset; a blob whose table
        // begins 4 bytes later (num_params 29 on a 629-byte blob would
        // suggest it) must be rejected, not read from the fixed base.
        let mut b = vec![0u8; HOST_WRITE_LEN];
        b[0..2].copy_from_slice(&((CELL_COUNT - 1) as u16).to_le_bytes());
        b[2] = 0; // empty IOPCode
                  // A table that would validate if the base were 0x201.
        let shifted = CELL_BASE + 4;
        let set = |b: &mut [u8], cell: usize, v: i32| {
            let off = shifted + 4 * cell;
            b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        set(&mut b, CELL_DYNAMIC_RANGE, 100);
        set(&mut b, CELL_FILM_SIMULATION, 1);
        // At the fixed base the dynamic-range cell is 0, so parse must
        // reject the blob outright.
        assert!(Profile::parse(&b).is_err());
    }

    #[test]
    fn noise_reduction_codes_round_trip() {
        for level in -4..=4 {
            assert_eq!(
                noise_reduction_from_wire(noise_reduction_to_wire(level).unwrap()),
                level
            );
        }
        assert!(noise_reduction_to_wire(5)
            .unwrap_err()
            .to_string()
            .contains("noise_reduction"));
    }

    #[test]
    fn tone_stays_at_wire_scale() {
        // A half-step tone cell (wire 15 = +1.5) must read back as 15,
        // not truncated to 1, and must be written unchanged.
        let raw = fixture("xt5_d185_2.bin");
        let mut p = Profile::parse(&raw).unwrap();
        p.set_cell(CELL_HIGHLIGHT_TONE, 15).unwrap();
        p.set_cell(CELL_SHADOW_TONE, -15).unwrap();
        let base = read_settings(&p);
        assert_eq!(base.highlight_tone, 15);
        assert_eq!(base.shadow_tone, -15);
        assert_eq!(p.cell(CELL_HIGHLIGHT_TONE), Some(15));
        let mut new = base;
        new.highlight_tone = 25; // +2.5, a Std2-only half step
        new.shadow_tone = 5; // +0.5
        apply_settings(&mut p, &new, &base, "X-T5").unwrap();
        assert_eq!(p.cell(CELL_HIGHLIGHT_TONE), Some(25));
        assert_eq!(p.cell(CELL_SHADOW_TONE), Some(5));
    }
}
