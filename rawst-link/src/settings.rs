//! Camera settings enums shared by the typed profile view and the TUI.
//! Every value here is the camera's own wire encoding, not an API-local
//! scheme.

/// Output container the conversion requests (profile cell 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    #[default]
    Jpeg,
    Tiff8Bit,
    Tiff16Bit,
    Heif,
}

impl OutputFormat {
    pub fn wire(self) -> i32 {
        match self {
            OutputFormat::Jpeg => 7,
            OutputFormat::Tiff8Bit => 9,
            OutputFormat::Tiff16Bit => 11,
            OutputFormat::Heif => 0x12,
        }
    }

    pub fn from_wire_or_default(v: i32) -> Self {
        match v {
            9 => OutputFormat::Tiff8Bit,
            11 => OutputFormat::Tiff16Bit,
            0x12 => OutputFormat::Heif,
            _ => OutputFormat::Jpeg,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            OutputFormat::Jpeg => "jpg",
            OutputFormat::Tiff8Bit | OutputFormat::Tiff16Bit => "tif",
            OutputFormat::Heif => "heif",
        }
    }
}

/// White balance mode (profile cell 12), same values as the camera bank
/// property 0xD199.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteBalance {
    Auto,
    Daylight,
    Incandescent,
    Underwater,
    FluorescentLight1,
    FluorescentLight2,
    FluorescentLight3,
    Shade,
    ColorTemperature,
    Custom1,
    Custom2,
    Custom3,
    /// White-priority auto, a Std2 white-balance variant mode.
    AutoWhite,
    /// Ambience-priority auto, a Std2 white-balance variant mode.
    AutoAmbience,
    #[default]
    AsShot,
}

impl WhiteBalance {
    pub fn wire(self) -> i32 {
        match self {
            WhiteBalance::Auto => 2,
            WhiteBalance::Daylight => 4,
            WhiteBalance::Incandescent => 6,
            WhiteBalance::Underwater => 8,
            WhiteBalance::FluorescentLight1 => 0x8001,
            WhiteBalance::FluorescentLight2 => 0x8002,
            WhiteBalance::FluorescentLight3 => 0x8003,
            WhiteBalance::Shade => 0x8006,
            WhiteBalance::ColorTemperature => 0x8007,
            WhiteBalance::Custom1 => 0x8008,
            WhiteBalance::Custom2 => 0x8009,
            WhiteBalance::Custom3 => 0x800A,
            WhiteBalance::AutoWhite => 0x8020,
            WhiteBalance::AutoAmbience => 0x8021,
            WhiteBalance::AsShot => 0,
        }
    }

    pub fn from_wire_or_default(v: i32) -> Self {
        match v {
            2 => WhiteBalance::Auto,
            4 => WhiteBalance::Daylight,
            6 => WhiteBalance::Incandescent,
            8 => WhiteBalance::Underwater,
            0x8001 => WhiteBalance::FluorescentLight1,
            0x8002 => WhiteBalance::FluorescentLight2,
            0x8003 => WhiteBalance::FluorescentLight3,
            0x8006 => WhiteBalance::Shade,
            0x8007 => WhiteBalance::ColorTemperature,
            0x8008 => WhiteBalance::Custom1,
            0x8009 => WhiteBalance::Custom2,
            0x800A => WhiteBalance::Custom3,
            0x8020 => WhiteBalance::AutoWhite,
            0x8021 => WhiteBalance::AutoAmbience,
            _ => WhiteBalance::AsShot,
        }
    }
}

/// Kelvin values the Temperature white-balance mode accepts, measured on
/// hardware: bodies without fine Kelvin control honor only these exact
/// presets, and any other requested value falls back to the coolest.
pub const WB_KELVIN_PRESETS: [i32; 31] = [
    2500, 2550, 2650, 2700, 2800, 2850, 2950, 3000, 3100, 3200, 3300,
    3400, 3600, 3700, 3800, 4000, 4200, 4300, 4500, 4800, 5000, 5300,
    5600, 5900, 6300, 6700, 7100, 7700, 8300, 9100, 10000,
];

/// Camera models whose Temperature white balance accepts any value in
/// range in 10 K steps; every other model (and an unknown one) gets the
/// presets, which all bodies honor. GFX100 is firmware-dependent
/// (free-Kelvin from firmware 3) and lands here anyway: a firmware 1/2
/// body without capability data gets 10 K rounding instead of preset
/// snapping.
const ANY_KELVIN_MODELS: [&str; 21] = [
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
    "X100V",
    "X100VI",
];

/// Kelvin range every observed body accepts.
pub const KELVIN_MIN: i32 = 2500;
pub const KELVIN_MAX: i32 = 10000;

/// Nearest preset the body honors, for models on the preset list.
fn nearest_kelvin_preset(value: i32) -> i32 {
    WB_KELVIN_PRESETS
        .iter()
        .copied()
        .min_by_key(|p| (p - value).abs())
        .unwrap_or(KELVIN_MIN)
}

/// Model name in normalized form: uppercase, hyphens and spaces removed
/// ("X-T30 II" and "XT30II" are the same model).
fn normalize_model(model: &str) -> String {
    model.to_uppercase().replace(['-', ' '], "")
}

/// Kelvin value the named body actually honors for a requested one:
/// fine-10K-step models round to the nearest 10; all others snap to the
/// nearest preset. Unknown models get the presets, which every body
/// honors.
pub fn kelvin_for_model(value: i32, model: &str) -> i32 {
    let value = value.clamp(KELVIN_MIN, KELVIN_MAX);
    if ANY_KELVIN_MODELS.contains(&normalize_model(model).as_str()) {
        return (value + 5) / 10 * 10;
    }
    nearest_kelvin_preset(value)
}

/// Film simulation (profile cell 8), same values as bank property 0xD192.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilmSimulation {
    #[default]
    Provia,
    Velvia,
    Astia,
    ProNegHi,
    ProNegStd,
    Monochrome,
    MonochromeYe,
    MonochromeR,
    MonochromeG,
    Sepia,
    ClassicChrome,
    Acros,
    AcrosYe,
    AcrosR,
    AcrosG,
    Eterna,
    ClassicNegative,
    EternaBleachBypass,
    NostalgicNegative,
    RealaAce,
}

impl FilmSimulation {
    pub fn wire(self) -> i32 {
        match self {
            FilmSimulation::Provia => 1,
            FilmSimulation::Velvia => 2,
            FilmSimulation::Astia => 3,
            FilmSimulation::ProNegHi => 4,
            FilmSimulation::ProNegStd => 5,
            FilmSimulation::Monochrome => 6,
            FilmSimulation::MonochromeYe => 7,
            FilmSimulation::MonochromeR => 8,
            FilmSimulation::MonochromeG => 9,
            FilmSimulation::Sepia => 10,
            FilmSimulation::ClassicChrome => 11,
            FilmSimulation::Acros => 12,
            FilmSimulation::AcrosYe => 13,
            FilmSimulation::AcrosR => 14,
            FilmSimulation::AcrosG => 15,
            FilmSimulation::Eterna => 16,
            FilmSimulation::ClassicNegative => 17,
            FilmSimulation::EternaBleachBypass => 18,
            FilmSimulation::NostalgicNegative => 19,
            FilmSimulation::RealaAce => 20,
        }
    }

    pub fn from_wire_or_default(v: i32) -> Self {
        match v {
            1 => FilmSimulation::Provia,
            2 => FilmSimulation::Velvia,
            3 => FilmSimulation::Astia,
            4 => FilmSimulation::ProNegHi,
            5 => FilmSimulation::ProNegStd,
            6 => FilmSimulation::Monochrome,
            7 => FilmSimulation::MonochromeYe,
            8 => FilmSimulation::MonochromeR,
            9 => FilmSimulation::MonochromeG,
            10 => FilmSimulation::Sepia,
            11 => FilmSimulation::ClassicChrome,
            12 => FilmSimulation::Acros,
            13 => FilmSimulation::AcrosYe,
            14 => FilmSimulation::AcrosR,
            15 => FilmSimulation::AcrosG,
            16 => FilmSimulation::Eterna,
            17 => FilmSimulation::ClassicNegative,
            18 => FilmSimulation::EternaBleachBypass,
            19 => FilmSimulation::NostalgicNegative,
            20 => FilmSimulation::RealaAce,
            _ => FilmSimulation::Provia,
        }
    }
}

/// Three-step effect strength.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Effect {
    #[default]
    Off,
    Weak,
    Strong,
}

impl Effect {
    /// Off=1/Weak=2/Strong=3, the encoding of the effect cells (10, 24,
    /// 25).
    pub fn wire_1based(self) -> i32 {
        match self {
            Effect::Off => 1,
            Effect::Weak => 2,
            Effect::Strong => 3,
        }
    }

    pub fn from_wire_or_default_1based(v: i32) -> Self {
        match v {
            2 => Effect::Weak,
            3 => Effect::Strong,
            _ => Effect::Off,
        }
    }
}

/// D-Range priority (profile cell 7), the caps element WideDynamicRange.
/// Wire codes 0/1/2/3, copied verbatim both directions, from the X RAW
/// Studio binary's own value table; the names come from the tables its
/// captures produced (fujicli, libfuji, ExifTool DRangePriorityAuto).
/// Auto is bank-property only (0xD191 value 0x8000) and has no profile
/// code; Plus pairs with DR 800 on HDR-capable bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DRangePriority {
    #[default]
    Off,
    Weak,
    Strong,
    /// Only honored on bodies that pair it with DR 800 (HDR800+).
    Plus,
}

impl DRangePriority {
    pub fn wire(self) -> i32 {
        match self {
            DRangePriority::Off => 0,
            DRangePriority::Weak => 1,
            DRangePriority::Strong => 2,
            DRangePriority::Plus => 3,
        }
    }

    pub fn from_wire_or_default(v: i32) -> Self {
        match v {
            1 => DRangePriority::Weak,
            2 => DRangePriority::Strong,
            3 => DRangePriority::Plus,
            _ => DRangePriority::Off,
        }
    }
}

/// Portrait enhancer (profile cell 29). Wire 1 Off, 2 Soft, 3 Medium,
/// 4 Hard, from the X RAW Studio binary's own value table. Wire 0,
/// which hosts and short camera reads carry, is neutral filler and
/// decodes as Off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortraitEnhancer {
    #[default]
    Off,
    Soft,
    Medium,
    Hard,
}

impl PortraitEnhancer {
    pub fn wire(self) -> i32 {
        match self {
            PortraitEnhancer::Off => 1,
            PortraitEnhancer::Soft => 2,
            PortraitEnhancer::Medium => 3,
            PortraitEnhancer::Hard => 4,
        }
    }

    pub fn from_wire_or_default(v: i32) -> Self {
        match v {
            2 => PortraitEnhancer::Soft,
            3 => PortraitEnhancer::Medium,
            4 => PortraitEnhancer::Hard,
            _ => PortraitEnhancer::Off,
        }
    }
}

/// Grain effect (profile cell 9): strength plus size. Wire codes:
/// 1 Off, 2 Weak small, 3 Strong small, 4 Weak large, 5 Strong large.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Grain {
    #[default]
    Off,
    WeakSmall,
    StrongSmall,
    WeakLarge,
    StrongLarge,
}

impl Grain {
    pub fn wire(self) -> i32 {
        match self {
            Grain::Off => 1,
            Grain::WeakSmall => 2,
            Grain::StrongSmall => 3,
            Grain::WeakLarge => 4,
            Grain::StrongLarge => 5,
        }
    }

    pub fn from_wire(v: i32) -> Self {
        match v {
            2 => Grain::WeakSmall,
            3 => Grain::StrongSmall,
            4 => Grain::WeakLarge,
            5 => Grain::StrongLarge,
            _ => Grain::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorSpace {
    #[default]
    Srgb,
    AdobeRgb,
}

impl ColorSpace {
    /// 1 sRGB, 2 Adobe RGB (bank property 0xD1A4 and profile cell 22).
    pub fn wire(self) -> i32 {
        match self {
            ColorSpace::Srgb => 1,
            ColorSpace::AdobeRgb => 2,
        }
    }
}

/// Object information for the RAW upload: the dataset sent with vendor
/// op 0x900C. A standard PTP ObjectInfo with only three nonzero
/// regions: the object format code 0xF802, the RAW byte size, and the
/// fixed upload filename "FUP_FILE.dat" as a PTP string at +0x34.
#[derive(Debug, Clone)]
pub struct ObjectInfo {
    /// Storage id; the upload always announces 0.
    pub storage_id: u32,
    pub object_format: u16,
    pub filename: String,
    /// Byte size of the announced object (ObjectCompressedSize).
    pub object_size: u32,
}

/// Wire size of the object-info blob sent with the upload.
pub const OBJECT_INFO_LEN: usize = 0x72;
/// Object format code for a Fujifilm RAW (RAF) upload.
pub const OBJECT_FORMAT_RAF: u16 = 0xF802;
/// Fixed filename the camera expects the uploaded RAW under.
pub const UPLOAD_NAME: &str = "FUP_FILE.dat";

impl ObjectInfo {
    pub fn for_raw(size: u32) -> Self {
        Self {
            storage_id: 0,
            object_format: OBJECT_FORMAT_RAF,
            filename: UPLOAD_NAME.to_string(),
            object_size: size,
        }
    }

    /// Encode the 0x72-byte vendor blob sent with SendObjectInfo.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; OBJECT_INFO_LEN];
        b[0..4].copy_from_slice(&self.storage_id.to_le_bytes());
        b[4..6].copy_from_slice(&self.object_format.to_le_bytes());
        b[8..12].copy_from_slice(&self.object_size.to_le_bytes());
        let name = crate::ptp::encode_ptp_string(&self.filename);
        let cap = OBJECT_INFO_LEN - 0x34;
        let n = name.len().min(cap);
        b[0x34..0x34 + n].copy_from_slice(&name[..n]);
        b
    }

    /// Parse a standard PTP ObjectInfo dataset (from GetObjectInfo
    /// 0x1008): a fixed 52-byte head, then the filename PTP string.
    pub fn parse_standard(bytes: &[u8]) -> Result<Self, crate::Error> {
        const FIXED: usize = 52;
        if bytes.len() < FIXED {
            return Err(crate::Error::BadObjectInfo { got: bytes.len(), need: FIXED });
        }
        let storage_id = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let object_format = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
        let object_size = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let filename = crate::ptp::parse_ptp_string(&bytes[FIXED..]).unwrap_or_default();
        Ok(Self { storage_id, object_format, filename, object_size })
    }
}

/// List entry code that marks a converted image object.
pub const CONVERTED_ENTRY_CODE: u16 = 0xD20E;

/// Parse the converted-object list: a u16 entry count at +0, then
/// entries of u16 code + u32 value from +2 (stride 6). Entries with
/// code 0xD20E are conversion events; the value is the new object's
/// handle.
pub fn parse_converted_list(bytes: &[u8]) -> Result<Vec<u32>, crate::Error> {
    if bytes.len() < 2 {
        return Err(crate::Error::BadConvertedList { got: bytes.len(), need: 2 });
    }
    let count = u16::from_le_bytes(bytes[0..2].try_into().unwrap()) as usize;
    let mut handles = Vec::with_capacity(count.min(64));
    let mut off = 2;
    for _ in 0..count {
        if off + 6 > bytes.len() {
            return Err(crate::Error::BadConvertedList { got: bytes.len(), need: off + 6 });
        }
        let code = u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap());
        let value = u32::from_le_bytes(bytes[off + 2..off + 6].try_into().unwrap());
        if code == CONVERTED_ENTRY_CODE {
            handles.push(value);
        }
        off += 6;
    }
    Ok(handles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_info_blob_shape() {
        let info = ObjectInfo::for_raw(0x12345678);
        let bytes = info.to_bytes();
        assert_eq!(bytes.len(), OBJECT_INFO_LEN);
        assert_eq!(u16::from_le_bytes(bytes[4..6].try_into().unwrap()), OBJECT_FORMAT_RAF);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0x12345678);
        assert_eq!(bytes[0x34], 13);
        let back = ObjectInfo::parse_standard(&bytes).unwrap();
        assert_eq!(back.object_format, OBJECT_FORMAT_RAF);
        assert_eq!(back.object_size, 0x12345678);
        assert_eq!(back.filename, "FUP_FILE.dat");
    }

    #[test]
    fn object_info_is_zero_outside_three_regions() {
        let bytes = ObjectInfo::for_raw(0x1234).to_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            let in_storage = i < 4;
            let in_format = (4..6).contains(&i);
            let in_size = (8..12).contains(&i);
            let in_name = (0x34..0x34 + 27).contains(&i);
            if !in_storage && !in_format && !in_size && !in_name {
                assert_eq!(b, 0, "byte {i:#x} should be zero, got {b:#x}");
            }
        }
    }

    #[test]
    fn standard_object_info_parsed() {
        let mut b = Vec::new();
        b.extend_from_slice(&0x00010001u32.to_le_bytes()); // storage id
        b.extend_from_slice(&0x3000u16.to_le_bytes()); // object format
        b.extend_from_slice(&0u16.to_le_bytes()); // protection
        b.extend_from_slice(&12345u32.to_le_bytes()); // compressed size
        b.extend_from_slice(&[0u8; 40]); // remaining fixed fields
        b.extend(crate::ptp::encode_ptp_string("DSCF0001.JPG"));
        let info = ObjectInfo::parse_standard(&b).unwrap();
        assert_eq!(info.storage_id, 0x00010001);
        assert_eq!(info.object_format, 0x3000);
        assert_eq!(info.object_size, 12345);
        assert_eq!(info.filename, "DSCF0001.JPG");
    }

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

    #[test]
    fn grain_codes_round_trip_all_five_states() {
        // Wire codes from the reference: 1 off, 2/3 weak/strong small,
        // 4/5 weak/strong large. Every state must survive a round trip.
        for g in [
            Grain::Off,
            Grain::WeakSmall,
            Grain::StrongSmall,
            Grain::WeakLarge,
            Grain::StrongLarge,
        ] {
            assert_eq!(Grain::from_wire(g.wire()), g);
        }
        assert_eq!(Grain::from_wire(0), Grain::Off);
        assert_eq!(Grain::WeakLarge.wire(), 4);
        assert_eq!(Grain::StrongLarge.wire(), 5);
    }

    #[test]
    fn white_balance_codes_round_trip_std2_modes() {
        for wb in [WhiteBalance::AutoWhite, WhiteBalance::AutoAmbience] {
            assert_eq!(WhiteBalance::from_wire_or_default(wb.wire()), wb);
        }
        assert_eq!(WhiteBalance::AutoWhite.wire(), 0x8020);
        assert_eq!(WhiteBalance::AutoAmbience.wire(), 0x8021);
    }

    #[test]
    fn converted_list_parses_events() {
        let raw = fixture_list();
        let handles = parse_converted_list(&raw).unwrap();
        assert_eq!(handles, vec![2]);
    }

    fn fixture_list() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&1u16.to_le_bytes()); // one entry
        b.extend_from_slice(&0xD20Eu16.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b
    }
}
