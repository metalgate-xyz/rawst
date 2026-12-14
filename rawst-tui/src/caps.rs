//! Capability lookup for the settings pane: resolves the camera's tether
//! condition code to its property group in the vendored
//! ConversionCaps.xml (decoded from XRFC.DAT, Application "Tether-RAW"),
//! the table X RAW STUDIO itself filters its settings pane by.
//!
//! The file is small and flat, so a targeted text scan suffices; no XML
//! parser is pulled in for one lookup. The scan is a pure function of
//! the vendored string and unit-testable without fixtures.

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
#[derive(Debug, Default, PartialEq, Eq)]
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
