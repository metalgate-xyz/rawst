//! Minimal reader for ConversionCaps.xml: resolves the camera's tether
//! RAW condition code to its PropertyGroup row. The file is small and
//! flat, so a targeted text scan suffices; no XML parser is pulled in
//! for one lookup.

use anyhow::{Context, Result};
use std::path::Path;

/// Find `<Compatibility Device="KEY">Config</Compatibility>` for the
/// condition code, then return the `<PropertyGroup Config="Config">`
/// block's inner lines joined into one string.
pub fn lookup(path: &Path, condition_code: &str) -> Result<String> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let compat = format!("Device=\"{condition_code}\"");
    let Some(cfg) = text
        .lines()
        .find(|l| l.contains(&compat))
        .and_then(|l| l.split('>').nth(1))
        .and_then(|rest| rest.split('<').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(format!("no compatibility entry for '{condition_code}'"));
    };
    let group = format!("Config=\"{cfg}\"");
    let mut out = String::new();
    for line in text.lines() {
        if out.is_empty() {
            if line.contains(&group) && line.contains("PropertyGroup") {
                out.push_str(&format!("config={cfg} "));
            }
        } else {
            if line.contains("</PropertyGroup>") {
                break;
            }
            out.push_str(line.trim());
            out.push(' ');
        }
    }
    if out.is_empty() {
        return Ok(format!("compatibility {cfg} has no PropertyGroup"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
<ConversionCaps>
    <Compatibilitys>
        <Compatibility Device="X-T5_0100">X-T5Config1</Compatibility>
        <DefaultConfig>StdConfig1</DefaultConfig>
    </Compatibilitys>
    <PropertyGroups>
        <PropertyGroup Config="X-T5Config1" >
            <FileType type="Ext1">true</FileType>
            <PreviewImage>true</PreviewImage>
        </PropertyGroup>
    </PropertyGroups>
</ConversionCaps>
"#;

    #[test]
    fn resolves_condition_code_to_group() {
        let dir = std::env::temp_dir().join("probe-caps-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("caps.xml");
        std::fs::write(&path, SAMPLE).unwrap();
        let row = lookup(&path, "X-T5_0100").unwrap();
        assert!(row.contains("config=X-T5Config1"), "{row}");
        assert!(
            row.contains("<FileType type=\"Ext1\">true</FileType>"),
            "{row}"
        );
    }

    #[test]
    fn unknown_code_reports_missing() {
        let dir = std::env::temp_dir().join("probe-caps-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("caps.xml");
        std::fs::write(&path, SAMPLE).unwrap();
        let row = lookup(&path, "NOPE_0000").unwrap();
        assert!(row.contains("no compatibility entry"), "{row}");
    }
}
