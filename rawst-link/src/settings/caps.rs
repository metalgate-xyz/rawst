//! Capability lookup: the "which values does this body offer" concern
//! of the settings model. Resolves the camera's tether condition code
//! to its property group in the vendored ConversionCaps.xml (decoded
//! from XRFC.DAT, Application "Tether-RAW"), the table X RAW STUDIO
//! itself filters its settings pane by. This module answers
//! vocabulary-only questions about a group — is an element offered,
//! what variant labels it carries, which cameras and sensor
//! generations the table covers — and nothing else: it does not know
//! what a value means (the enums in the parent module), how a UI
//! steps or snaps a field (the registry in `fields`), or what the
//! wire carries (`profile`).
//!
//! The file is small and flat, so a targeted text scan suffices; no
//! XML parser is pulled in for one lookup. The scan is a pure
//! function of the vendored string and unit-testable without
//! fixtures. The XML is embedded (`include_str!`): consumers need no
//! runtime file, and the table has exactly one copy in the tree.

/// The vendored ConversionCaps table, decoded from XRFC.DAT.
pub const CAPS_XML: &str = include_str!("ConversionCaps.xml");

/// One capability row of a property group: the element's enabled state
/// and, for row kinds that pick a value list, the variant label from
/// its type attribute ("Std2" and friends).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Element {
    /// Element absent, or `false`: the camera ignores the setting.
    AbsentOrFalse,
    /// `true` with no type attribute: one fixed value list.
    True,
    /// `true` with a variant label, e.g. `type="Std2"`.
    Variant(String),
    /// Neither true nor false, but a raw value (e.g. the range token
    /// `M2P3` in `<ExposureBiasRange>`).
    Text(String),
}

/// One property group: the row-set of one camera configuration, as the
/// group's elements declare them.
#[derive(Debug, Default, PartialEq, Eq, Clone)]
pub struct PropertyGroup {
    elements: Vec<(String, Element)>,
}

impl PropertyGroup {
    pub fn get(&self, name: &str) -> Element {
        self.elements
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, e)| e.clone())
            .unwrap_or(Element::AbsentOrFalse)
    }

    /// The element's variant label, borrowed from the group.
    pub fn variant(&self, name: &str) -> Option<&str> {
        match self.elements.iter().find(|(n, _)| n == name) {
            Some((_, Element::Variant(v))) => Some(v),
            _ => None,
        }
    }
}

/// Every body the capability table covers, with its DB spelling and
/// its sensor generation: a camera and its sensor are one pair, so
/// picking a camera states the sensor too. The spellings follow the
/// recipe DB's own normalization (PROGRESS.txt): "GFX 50S" keeps its
/// space while "GFX100S" does not. X-Pro2 is listed by its physical
/// sensor (X-TRANS III).
const CAMERA_SENSORS: &[(&str, &str, &str)] = &[
    // (caps device base name, DB spelling, sensor generation)
    ("X-H1", "X-H1", "X-TRANS III"),
    ("X-T3", "X-T3", "X-TRANS IV"),
    ("X-T2", "X-T2", "X-TRANS III"),
    ("X-Pro2", "X-Pro2", "X-TRANS III"),
    ("X100F", "X100F", "X-TRANS III"),
    ("GFX50S", "GFX 50S", "GFX"),
    ("GFX50R", "GFX 50R", "GFX"),
    ("X-T30", "X-T30", "X-TRANS IV"),
    ("X-T20", "X-T20", "X-TRANS III"),
    ("X-E3", "X-E3", "X-TRANS III"),
    ("GFX100", "GFX100", "GFX"),
    ("X-Pro3", "X-Pro3", "X-TRANS IV"),
    ("X100V", "X100V", "X-TRANS IV"),
    ("X-T4", "X-T4", "X-TRANS IV"),
    ("X-S10", "X-S10", "X-TRANS IV"),
    ("X-E4", "X-E4", "X-TRANS IV"),
    ("X-T30II", "X-T30 II", "X-TRANS IV"),
    ("X-H2S", "X-H2S", "X-TRANS V"),
    ("X-H2", "X-H2", "X-TRANS V"),
    ("X-T5", "X-T5", "X-TRANS V"),
    ("X-S20", "X-S20", "X-TRANS V"),
    ("GFX100S", "GFX100S", "GFX"),
    ("GFX50SII", "GFX 50S II", "GFX"),
    ("GFX100II", "GFX100II", "GFX"),
    ("GFX100SII", "GFX100SII", "GFX"),
    ("GFX100RF", "GFX100RF", "GFX"),
    ("X-T50", "X-T50", "X-TRANS V"),
    ("X100VI", "X100VI", "X-TRANS V"),
    ("X-M5", "X-M5", "X-TRANS V"),
    ("X-E5", "X-E5", "X-TRANS V"),
    ("X-T30III", "X-T30 III", "X-TRANS V"),
    ("X-T6", "X-T6", "X-TRANS VI"),
];

/// The camera models the capability table covers: the Compatibility
/// block's device names with the firmware suffix stripped and the
/// spelling the recipe DB uses, deduplicated and sorted. This is the
/// Camera metadata row's choice list.
pub fn cameras() -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for line in CAPS_XML.lines() {
        let Some(base) = line
            .split("Device=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .and_then(|device| device.rsplit_once('_').map(|(b, _)| b))
        else {
            continue;
        };
        let display = CAMERA_SENSORS
            .iter()
            .find(|(d, _, _)| *d == base)
            .map(|(_, m, _)| *m)
            .unwrap_or(base);
        if !models.iter().any(|m| m == display) {
            models.push(display.to_string());
        }
    }
    models.sort();
    models
}

/// The sensor generations of the capability table's cameras, sorted:
/// the Sensor metadata row's choice list, spelled as the recipe DB
/// stores them.
pub fn sensors() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for (_, _, sensor) in CAMERA_SENSORS {
        if !list.iter().any(|s| s == sensor) {
            list.push(sensor.to_string());
        }
    }
    list.sort();
    list
}

/// The sensor generation of one camera from the table's list, by its
/// DB spelling. None for a name the table does not carry.
pub fn sensor_of(model: &str) -> Option<&'static str> {
    CAMERA_SENSORS
        .iter()
        .find(|(_, m, _)| *m == model)
        .map(|(_, _, s)| *s)
}

/// Resolve a tether condition code to its property group. None means
/// the code is unknown: the reference app fails there, while the TUI
/// falls back to the full unfiltered pane with a warning.
pub fn caps_for(condition_code: &str) -> Option<PropertyGroup> {
    let device = format!("Device=\"{condition_code}\"");
    let config = CAPS_XML
        .lines()
        .find(|l| l.contains(&device))?
        .split('>')
        .nth(1)?
        .split('<')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let group_header = format!("Config=\"{config}\"");
    let mut in_group = false;
    let mut group = PropertyGroup::default();
    for line in CAPS_XML.lines() {
        if !in_group {
            in_group = line.contains("PropertyGroup") && line.contains(&group_header);
            continue;
        }
        if line.contains("</PropertyGroup>") {
            break;
        }
        if let Some((name, element)) = parse_element(line) {
            group.elements.push((name, element));
        }
    }
    if group.elements.is_empty() {
        return None;
    }
    Some(group)
}

/// Parse one `<Name type="V">text</Name>` element line (whitespace
/// trimmed, XML comments skipped) into (element name, capability).
fn parse_element(line: &str) -> Option<(String, Element)> {
    let line = line.trim();
    if !line.starts_with('<') || line.starts_with("<!--") {
        return None;
    }
    let close = line.find('>')?;
    let text = line[close + 1..].split('<').next()?.trim();
    let open = &line[1..close];
    let (name, attr) = match open.split_once(' ') {
        Some((name, rest)) => (name, rest.trim()),
        None => (open, ""),
    };
    let name = name.to_string();
    let element = match text {
        "false" => Element::AbsentOrFalse,
        "true" => match attr
            .strip_prefix("type=\"")
            .and_then(|t| t.strip_suffix('"'))
        {
            Some(variant) if !variant.is_empty() => Element::Variant(variant.to_string()),
            _ => Element::True,
        },
        _ => Element::Text(text.to_string()),
    };
    Some((name, element))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condition_code_resolves_to_x_t5_group() {
        let group = caps_for("X-T5_0200").expect("X-T5_0200 must resolve");
        assert_eq!(group.get("FileType"), Element::Variant("Ext2".into()));
        assert_eq!(group.get("FilmSimulation"), Element::Variant("Std6".into()));
        assert_eq!(group.get("WhiteBalance"), Element::Variant("Std2".into()));
        assert_eq!(group.get("WBColorTemp"), Element::Variant("Std2".into()));
        assert_eq!(group.get("HighlightTone"), Element::Variant("Std2".into()));
        assert_eq!(group.get("ShadowTone"), Element::Variant("Std2".into()));
        assert_eq!(group.get("GrainEffect"), Element::Variant("Std2".into()));
        assert_eq!(group.get("Clarity"), Element::True);
        assert_eq!(group.get("Color"), Element::True);
        assert_eq!(group.get("ExposureBias"), Element::True);
        let range = format!("{:?}", group.get("ExposureBiasRange"));
        assert!(
            range.contains("M2P3"),
            "range element should carry M2P3, got {range}"
        );
        assert_eq!(group.get("Rating"), Element::AbsentOrFalse);
    }

    #[test]
    fn unknown_code_yields_no_group() {
        assert!(caps_for("NOPE_1234").is_none());
        assert!(caps_for("").is_none());
    }

    #[test]
    fn x_h1_drops_clarity_and_smooth_skin() {
        let group = caps_for("X-H1_0100").expect("X-H1_0100 must resolve");
        assert_eq!(group.get("Clarity"), Element::AbsentOrFalse);
        assert_eq!(group.get("SmoothSkinEffect"), Element::AbsentOrFalse);
        assert_eq!(group.get("ChromeEffect"), Element::AbsentOrFalse);
        assert_eq!(group.get("FileType"), Element::AbsentOrFalse);
        assert_eq!(group.get("HighlightTone"), Element::Variant("Std1".into()));
        assert_eq!(group.get("FilmSimulation"), Element::Variant("Std2".into()));
        assert_eq!(group.get("GrainEffect"), Element::Variant("Std1".into()));
        assert_eq!(group.get("WhiteBalance"), Element::Variant("Std1".into()));
        assert_eq!(group.get("ExposureBias"), Element::True);
        assert_eq!(group.get("DynamicRange"), Element::True);
    }
}
