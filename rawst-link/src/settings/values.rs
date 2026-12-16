//! The wire vocabulary: the "what does a value mean" concern of the
//! settings model. One enum per profile cell with its wire codes and
//! menu labels, the order constants every UI cycles in, the Kelvin
//! range bounds and preset ladder, and `RecipeMeta`, the identity a
//! stored recipe carries beside its values. A wire code exists here
//! and nowhere else. Nothing here knows which bodies offer which
//! values (that is `caps`), how a field steps, gates, or snaps (that
//! is the registry in the master file), or the storage spelling
//! (`tokens`).

/// Recipe identity shown beside the values: the three identity-adjacent
/// TEXT columns every storage UI carries (title, camera model, sensor
/// generation). The registry's metadata rows render from it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipeMeta {
    pub title: String,
    pub camera: String,
    pub sensor: String,
}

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

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            OutputFormat::Jpeg => "JPEG",
            OutputFormat::Tiff8Bit => "TIFF 8-bit",
            OutputFormat::Tiff16Bit => "TIFF 16-bit",
            OutputFormat::Heif => "HEIF",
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

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            WhiteBalance::Auto => "Auto",
            WhiteBalance::Daylight => "Daylight",
            WhiteBalance::Incandescent => "Incandescent",
            WhiteBalance::Underwater => "Underwater",
            WhiteBalance::FluorescentLight1 => "Fluor. 1",
            WhiteBalance::FluorescentLight2 => "Fluor. 2",
            WhiteBalance::FluorescentLight3 => "Fluor. 3",
            WhiteBalance::Shade => "Shade",
            WhiteBalance::ColorTemperature => "Color Temp",
            WhiteBalance::Custom1 => "Custom 1",
            WhiteBalance::Custom2 => "Custom 2",
            WhiteBalance::Custom3 => "Custom 3",
            WhiteBalance::AutoWhite => "Auto White",
            WhiteBalance::AutoAmbience => "Auto Ambience",
            WhiteBalance::AsShot => "As Shot",
        }
    }
}

/// Kelvin values the Temperature white-balance mode accepts, measured on
/// hardware: bodies without fine Kelvin control honor only these exact
/// presets, and any other requested value falls back to the coolest.
pub const WB_KELVIN_PRESETS: [i32; 31] = [
    2500, 2550, 2650, 2700, 2800, 2850, 2950, 3000, 3100, 3200, 3300, 3400, 3600, 3700, 3800, 4000,
    4200, 4300, 4500, 4800, 5000, 5300, 5600, 5900, 6300, 6700, 7100, 7700, 8300, 9100, 10000,
];

/// Kelvin range every observed body accepts.
pub const KELVIN_MIN: i32 = 2500;
pub const KELVIN_MAX: i32 = 10000;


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
    ForteChrome,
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
            FilmSimulation::ForteChrome => 21,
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
            21 => FilmSimulation::ForteChrome,
            _ => FilmSimulation::Provia,
        }
    }

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            FilmSimulation::Provia => "Provia",
            FilmSimulation::Velvia => "Velvia",
            FilmSimulation::Astia => "Astia",
            FilmSimulation::ProNegHi => "Neg. Hi",
            FilmSimulation::ProNegStd => "Neg. Std",
            FilmSimulation::Monochrome => "Monochrome",
            FilmSimulation::MonochromeYe => "Mono Ye",
            FilmSimulation::MonochromeR => "Mono R",
            FilmSimulation::MonochromeG => "Mono G",
            FilmSimulation::Sepia => "Sepia",
            FilmSimulation::ClassicChrome => "Classic Chrome",
            FilmSimulation::Acros => "Acros",
            FilmSimulation::AcrosYe => "Acros Ye",
            FilmSimulation::AcrosR => "Acros R",
            FilmSimulation::AcrosG => "Acros G",
            FilmSimulation::Eterna => "Eterna",
            FilmSimulation::ClassicNegative => "Classic Neg",
            FilmSimulation::EternaBleachBypass => "Bleach Bypass",
            FilmSimulation::NostalgicNegative => "Nostalgic Neg",
            FilmSimulation::RealaAce => "Reala",
            FilmSimulation::ForteChrome => "Forte Chrome",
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

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            Effect::Off => "Off",
            Effect::Weak => "Weak",
            Effect::Strong => "Strong",
        }
    }
}

/// D-Range priority (profile cell 7), the caps element WideDynamicRange.
/// Wire codes 0/1/2/3, copied verbatim both directions; 0-2 from the
/// X RAW Studio binary's own value table, 3 named by the camera menus
/// (X-T4/X-T5: Off, Weak, Strong, Auto), where Auto lets the camera
/// choose Weak or Strong at capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DRangePriority {
    #[default]
    Off,
    Weak,
    Strong,
    /// The camera picks Weak or Strong itself.
    Auto,
}

impl DRangePriority {
    pub fn wire(self) -> i32 {
        match self {
            DRangePriority::Off => 0,
            DRangePriority::Weak => 1,
            DRangePriority::Strong => 2,
            DRangePriority::Auto => 3,
        }
    }

    pub fn from_wire_or_default(v: i32) -> Self {
        match v {
            1 => DRangePriority::Weak,
            2 => DRangePriority::Strong,
            3 => DRangePriority::Auto,
            _ => DRangePriority::Off,
        }
    }

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            DRangePriority::Off => "Off",
            DRangePriority::Weak => "Weak",
            DRangePriority::Strong => "Strong",
            DRangePriority::Auto => "Auto",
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

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            PortraitEnhancer::Off => "Off",
            PortraitEnhancer::Soft => "Soft",
            PortraitEnhancer::Medium => "Medium",
            PortraitEnhancer::Hard => "Hard",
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

    /// Menu label, shown by any UI offering the choice. Size and
    /// strength ride one cell, so the label names both.
    pub fn label(self) -> &'static str {
        match self {
            Grain::Off => "Off",
            Grain::WeakSmall => "Weak",
            Grain::StrongSmall => "Strong",
            Grain::WeakLarge => "Weak L",
            Grain::StrongLarge => "Strong L",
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

    /// Menu label, shown by any UI offering the choice.
    pub fn label(self) -> &'static str {
        match self {
            ColorSpace::Srgb => "sRGB",
            ColorSpace::AdobeRgb => "Adobe RGB",
        }
    }
}

/// Menu order for cycling picklist settings: the order any UI steps
/// a row through, ascending wire value where the camera's own list is
/// ordered (film sims, formats) and the rest in the order the camera
/// menus use. The StdN-variant filtering (which entries a body offers)
/// stays with the capability tables, not these lists.
pub const FILM_SIMULATIONS: [FilmSimulation; 21] = [
    FilmSimulation::Provia,
    FilmSimulation::Velvia,
    FilmSimulation::Astia,
    FilmSimulation::ProNegHi,
    FilmSimulation::ProNegStd,
    FilmSimulation::Monochrome,
    FilmSimulation::MonochromeYe,
    FilmSimulation::MonochromeR,
    FilmSimulation::MonochromeG,
    FilmSimulation::Sepia,
    FilmSimulation::ClassicChrome,
    FilmSimulation::Acros,
    FilmSimulation::AcrosYe,
    FilmSimulation::AcrosR,
    FilmSimulation::AcrosG,
    FilmSimulation::Eterna,
    FilmSimulation::ClassicNegative,
    FilmSimulation::EternaBleachBypass,
    FilmSimulation::NostalgicNegative,
    FilmSimulation::RealaAce,
    FilmSimulation::ForteChrome,
];

/// The Std1 white-balance mode set with the As Shot pseudo-entry last;
/// the Std2 auto modes are inserted ahead of it by the UI when the
/// body's variant carries them.
pub const WHITE_BALANCES: [WhiteBalance; 13] = [
    WhiteBalance::Auto,
    WhiteBalance::Daylight,
    WhiteBalance::Incandescent,
    WhiteBalance::Underwater,
    WhiteBalance::FluorescentLight1,
    WhiteBalance::FluorescentLight2,
    WhiteBalance::FluorescentLight3,
    WhiteBalance::Shade,
    WhiteBalance::ColorTemperature,
    WhiteBalance::Custom1,
    WhiteBalance::Custom2,
    WhiteBalance::Custom3,
    WhiteBalance::AsShot,
];

/// Off/Weak/Strong, the order the three-step effect cells cycle in.
pub const EFFECTS: [Effect; 3] = [Effect::Off, Effect::Weak, Effect::Strong];

/// Off/Weak/Strong/Auto, the D-Range priority cycle.
pub const DRANGE_PRIORITIES: [DRangePriority; 4] = [
    DRangePriority::Off,
    DRangePriority::Weak,
    DRangePriority::Strong,
    DRangePriority::Auto,
];

/// Off/Soft/Medium/Hard, the portrait enhancer cycle.
pub const PORTRAIT_ENHANCERS: [PortraitEnhancer; 4] = [
    PortraitEnhancer::Off,
    PortraitEnhancer::Soft,
    PortraitEnhancer::Medium,
    PortraitEnhancer::Hard,
];

/// The grain cycle, small sizes at strength order then the large
/// sizes, matching the wire code order 1-5.
pub const GRAIN_EFFECTS: [Grain; 5] = [
    Grain::Off,
    Grain::WeakSmall,
    Grain::StrongSmall,
    Grain::WeakLarge,
    Grain::StrongLarge,
];

/// The output-format cycle, ascending wire code.
pub const OUTPUT_FORMATS: [OutputFormat; 4] = [
    OutputFormat::Jpeg,
    OutputFormat::Tiff8Bit,
    OutputFormat::Tiff16Bit,
    OutputFormat::Heif,
];

#[cfg(test)]
mod tests {
    use super::*;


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
}
