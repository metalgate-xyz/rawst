//! Storage tokens: the "how is each settings value spelled in the
//! recipe database" concern of the settings model. The DB's column
//! values are canonical uppercase tokens (settings/PROGRESS.txt,
//! "Wire conventions"), a third representation of every value beside
//! its wire code (the parent module's enums) and its menu label.
//! This module is the one bidirectional mapping between a value and
//! its token: the DB schema, the seed files, and every client that
//! reads or writes stored recipes go through it, so the spelling
//! cannot drift between them. It maps only: it knows neither the
//! DB layout (that belongs to the storage client) nor the per-body
//! vocabulary (`fields`), and it never touches the wire.
//!
//! Conventions the encodings preserve: grain rides two columns
//! (effect, size) with OFF winning over the size; the WB token
//! states the source and mode pair as one word, AS_SHOT for the
//! file's own white balance; dynamic range is DR100/200/400 and a
//! DR-Auto capture decision is unencodable on purpose (None, the
//! row keeps its base); unknown tokens decode as None or the
//! neutral value rather than failing the whole load.

use crate::settings::{
    ColorSpace, DRangePriority, Effect, FilmSimulation, Grain, PortraitEnhancer, WhiteBalance,
};
use crate::WhiteBalanceSource;

pub fn wb_from_token(token: &str) -> Option<(WhiteBalanceSource, WhiteBalance)> {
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

pub fn wb_token(source: WhiteBalanceSource, mode: WhiteBalance) -> &'static str {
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

pub fn grain_from_tokens(effect: &str, size: &str) -> Grain {
    match (effect, size) {
        ("OFF", _) => Grain::Off,
        ("WEAK", "LARGE") => Grain::WeakLarge,
        ("STRONG", "LARGE") => Grain::StrongLarge,
        ("WEAK", _) => Grain::WeakSmall,
        ("STRONG", _) => Grain::StrongSmall,
        _ => Grain::Off,
    }
}

pub fn grain_tokens(g: Grain) -> (&'static str, &'static str) {
    match g {
        Grain::Off => ("OFF", "OFF"),
        Grain::WeakSmall => ("WEAK", "SMALL"),
        Grain::StrongSmall => ("STRONG", "SMALL"),
        Grain::WeakLarge => ("WEAK", "LARGE"),
        Grain::StrongLarge => ("STRONG", "LARGE"),
    }
}

pub fn effect_token(e: Effect) -> &'static str {
    match e {
        Effect::Off => "OFF",
        Effect::Weak => "WEAK",
        Effect::Strong => "STRONG",
    }
}

pub fn effect_from_token(token: &str) -> Option<Effect> {
    match token {
        "OFF" => Some(Effect::Off),
        "WEAK" => Some(Effect::Weak),
        "STRONG" => Some(Effect::Strong),
        _ => None,
    }
}

pub fn dr_priority_token(p: DRangePriority) -> &'static str {
    match p {
        DRangePriority::Off => "OFF",
        DRangePriority::Weak => "WEAK",
        DRangePriority::Strong => "STRONG",
        DRangePriority::Auto => "AUTO",
    }
}

pub fn dr_priority_from_token(token: &str) -> Option<DRangePriority> {
    match token {
        "OFF" => Some(DRangePriority::Off),
        "WEAK" => Some(DRangePriority::Weak),
        "STRONG" => Some(DRangePriority::Strong),
        "AUTO" => Some(DRangePriority::Auto),
        _ => None,
    }
}

pub fn dr_token(v: i32) -> String {
    format!("DR{v}")
}

pub fn dr_from_token(token: &str) -> Option<i32> {
    match token {
        "DR100" => Some(100),
        "DR200" => Some(200),
        "DR400" => Some(400),
        // DR-Auto is a capture decision the profile cell cannot
        // encode into a pane value; the pane row keeps its base.
        _ => None,
    }
}

pub fn portrait_token(p: PortraitEnhancer) -> &'static str {
    match p {
        PortraitEnhancer::Off => "OFF",
        PortraitEnhancer::Soft => "SOFT",
        PortraitEnhancer::Medium => "MEDIUM",
        PortraitEnhancer::Hard => "HARD",
    }
}

pub fn portrait_from_token(token: &str) -> Option<PortraitEnhancer> {
    match token {
        "OFF" => Some(PortraitEnhancer::Off),
        "SOFT" => Some(PortraitEnhancer::Soft),
        "MEDIUM" => Some(PortraitEnhancer::Medium),
        "HARD" => Some(PortraitEnhancer::Hard),
        _ => None,
    }
}

pub fn color_space_token(c: ColorSpace) -> &'static str {
    match c {
        ColorSpace::Srgb => "SRGB",
        ColorSpace::AdobeRgb => "ADOBE RGB",
    }
}

pub fn color_space_from_token(token: &str) -> Option<ColorSpace> {
    match token {
        "SRGB" => Some(ColorSpace::Srgb),
        "ADOBE RGB" => Some(ColorSpace::AdobeRgb),
        _ => None,
    }
}

pub fn film_token(f: FilmSimulation) -> &'static str {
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
        FilmSimulation::ForteChrome => "FORTE CHROME",
    }
}

pub fn film_from_token(token: &str) -> Option<FilmSimulation> {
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
        "FORTE CHROME" => FilmSimulation::ForteChrome,
        _ => return None,
    })
}
