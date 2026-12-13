# Plan: capability-aware settings pane (rawst-tui)

## Problem

The TUI shows every settings row to every camera. The X RAW STUDIO
binaries filter both row existence and value lists through
ConversionCaps data keyed by the camera's tether condition code;
the TUI does not, so it can offer a value the camera ignores.
Measured example (probe-out/expo/log.txt, X-T5): the sentinel phase
writes black-image-tone values and read-back echoes `kept` even
though X-T5Config2 declares BlackImageTone=false, so read-back
cannot tell a supported edit from a dropped one. The capability
table is the only way to know in advance.

On the X-T5 (X-T5Config2) every pane row is already true, so
filtering changes no row on that body; the visible X-T5 effects are
inside the value lists (see "Material" below): Std2 tone rows step
in halves, WhiteBalance Std2 adds the two Auto modes. On older
bodies the row set itself shrinks: X-H1Config1 hides Clarity
(absent) and Smooth skin (false) from the pane's 20 rows, and
filters the grain row to strength-only (GrainEffect type Std1).

## Decision

Capability checking is a TUI concern. rawst-link stays generic: it
encodes and sends whatever it is asked to. The TUI decides what to
offer. The capability data ships inside the binary as a vendored file;
no runtime download, no file the user must install.

## Source of truth

`ConversionCaps.decoded.xml` (decoded from XRFC.DAT, Application
"Tether-RAW" Version 1.9). Structure:

1. `<Compatibility Device="X-T5_0200">X-T5Config2</Compatibility>`
   maps a camera's tether condition code (PTP property 0xD186, e.g.
   `X-T5_0200`) to a config name.
2. `<PropertyGroup Config="X-T5Config2">...` holds that body's row
   set: one element per setting, either a boolean
   (`<ExposureBias>true</ExposureBias>`, `<Rating>false</Rating>`) or a
   variant name
   (`<FilmSimulation type="Std6">true</FilmSimulation>`).
3. `<DefaultConfig>StdConfig1</DefaultConfig>` is dead weight: no
   PropertyGroup named StdConfig1 exists, and nothing in the XRFC
   binary reads DefaultConfig. The reference behavior on an unknown
   condition code is to fail (GetCapIndex returns -1, every Get*
   answers "Capability is not exist"). The TUI defines its own
   fallback instead: show the full unfiltered pane, warn on the
   status line, and append the code to the log file (see step 2).
4. `<ExposureBiasRange>M2P3</ExposureBiasRange>` is identical in all
   36 groups: minus 2 to plus 3 EV, matching the probed
   EXPOSURE_BIAS_STEPS_MILLI_EV table in rawst-link.

## Implementation steps

1. **Vendor the file.**
   `rawst-tui/src/ConversionCaps.xml`, embedded from the new
   `rawst-tui/src/caps.rs` module with `std::include_str!`. Sub-plan
   if the 40 KB in-binary size ever matters: keep only the
   Compatibility table plus the 36 PropertyGroup blocks, stripped of
   comments.

2. **Parse it in the TUI** (`rawst-tui/src/caps.rs`).
   `fn caps_for(condition_code: &str) -> Option<PropertyGroup>`:
   resolve Device -> Config -> group lines. The parser is a text scan
   over the embedded string, same approach as
   `rawst-probe/src/caps.rs` (which stays as-is; the probe prints the
   row for logging, the TUI consumes it as data). Unknown condition
   code: no group (the reference app errors out there; the TUI shows
   the full pane instead). Both are plain unit-testable
   functions; no XML crate.

   An unresolvable code is reported twice: a warning on the status
   line (the existing app.warning field, e.g. "unknown camera,
   offering all values") and a line in the session log (see step 2b)
   with timestamp, model name, and the code. The log covers the
   unknown-code case and the failed 0xD186 read; both are silent
   today.

2b. **Session log.** The app has no logging at all: worker failures
   reach the user only as status-line strings, and anything that
   happens outside a user-visible transition (a preview that died
   mid-render, a worker thread that panicked) vanishes. Add a log
   file at `~/.config/rawst-tui/log`, emptied at every start and
   appended during the session: one line per event, ISO timestamp
   plus tag plus detail. A small `log` module owns it (open-truncate
   at startup, one `log::line(tag, detail)` function, write failures
   ignored: logging must never break the app). Events: start (cwd,
   args), attach result and condition code, detach and session-lost
   with the reason, preview request/result and its duration, convert
   request/result and its duration, unknown or failed condition code
   (the entry step 2 writes), and worker panics (the worker thread's
   catch/propagation path already funnels through WorkerEvent; the
   thread wrapper sends a SessionLost-style event instead of dying
   silently). No levels, no config, no third-party crate: a
   timestamped line printer, same approach as rawst-probe's ProbeLog.

3. **Resolve the condition code at attach.**
   The worker, in its Attach handler, already has the camera open; it
   reads property 0xD186 with the existing
   `Camera::get_device_prop_string` and ships the string to the UI in
   the `WorkerEvent::Attached` payload alongside the model name. No
   new library surface. A failed or empty read is not an attach
   failure: there is simply no code, which is the unknown-body case
   below.

4. **Filter the settings pane.**
   At attach, main.rs calls `set_caps(Some(group))`, which rebuilds
   `rows` from the resolved group (rows is a plain Vec, and the pane
   already owns it); a detach calls `set_caps(None)`. Row lists are
   computed from the group on demand, never stored per row.
   Rules per row during the rebuild:
   - element false or absent: hide the row. FileType false (12 older
     bodies) is the one case where the binary resolves a list anyway
     (just JPG(7)), but hiding is equivalent for the TUI: the row's
     value stays at the as-shot one, which the camera treats as JPG
     whenever it honors the cell, and apply_settings never writes an
     unchanged cell. The uniform hide-all-false rule therefore holds
     for every row including FileType.
   - element true with no variant: show the row with its full value
     list as today
   - element true with a variant (StdN/ExtN): return that variant's
     value list (see "Variant tables" below).
   - Value lists are computed, not copied: a row's cycling values are
     a function of the row and `Option<&PropertyGroup>`, evaluated
     when stepped or drawn. The 13 fixed rows (DynamicRange and the
     rest) ignore the group; only Output format, Film simulation,
     White balance, Color temperature, the two Tone rows, and Grain
     effect read it, replacing their const-array closures.
   - `set_caps` clamps `selected` into the rebuilt row list
     (`selected = selected.min(rows.len().saturating_sub(1))`);
     main.rs indexes `rows[self.selected]` directly on every key, so
     an out-of-range index would panic.

5. **No extra gating in app.rs.** `request_preview` and `start_job`
   gate on detach and busy, not on settings values. A hidden row
   cannot be stepped onto, so its value stays at the as-shot one and
   apply_settings never writes that cell (it only writes cells that
   differ from the as-shot base). Nothing to add there.

6. **Two rawst-link edits this feature needs** (both plain encoding
   fixes, not capability policy; see "Cross-check against
   rawst-link"):
   - Add `AutoWhite` (0x8020) and `AutoAmbience` (0x8021) to the
     WhiteBalance enum in rawst-link/src/settings.rs, with wire()
     and from_wire_lenient arms. Today from_wire_lenient silently
     maps both to AsShot, so a TUI that offers them could not encode
     the selection.
   - Store Highlight/ShadowTone in RawSettingsView as the wire value
     (x10, i.e. wire 15 for +1.5) instead of the truncated
     cell/10 (rawst-link/src/profile.rs, read_settings); render in
     halves, step 0.5 on Std2 bodies, and clamp the pane to the
     variant grid (-2..+4). apply_settings writes the field
     unchanged instead of multiplying back by 10, and the lib tests
     that assert whole-number tone cells move to the wire values.

## Material: what the pane draws and how the XML drives it

The pane has 25 rows (app.rs `SettingsUi::new()`). Mapping to the XML
and to variant-aware behavior:

| Pane row | XML element | Variant handling the TUI must apply |
|----------|-------------|--------------------------------------|
| Output format | FileType | list by variant (Ext2 on X-T5) |
| Film simulation | FilmSimulation | list by variant (Std6 on X-T5); the pane's 20-entry FILM array matches Std6. Filter the FILM array by the variant's code set, not by position: the cumulative variants (Std1..Std6) happen to be prefixes of the pane's order, but the filter should keep only entries whose wire code is in the variant list, so it survives a future reorder or new sim inserted mid-list |
| White balance | WhiteBalance | Std1: 12-mode list; Std2: adds Auto_White/Auto_Ambience (X-T5). The variant list replaces the mode entries of the pane's WB array; the trailing "As Shot" pseudo-entry and the source-switching logic stay exactly as they are (source flips to CameraMode when the list is entered, back to AsShot on wrap past the last mode) |
| Color temperature | WBColorTemp | Std1: step through the 31 Kelvin presets (WB_KELVIN_PRESETS order); Std2: free kelvin 2500..10000, stepping 10 K to match the binary's free-kelvin step and kelvin_for_model's rounding on fine-step bodies (the pane's current 100 K step is coarser than the camera's grid) |

Kelvin has two independent sources: the pane steps by the XML
variant, and rawst-link's kelvin_for_model rounds by a hard-coded
model list as the fallback for callers that have no XML. They
disagree on one body: the library list lacks GFX100, whose
firmware 3 (Gfx100Config3) is free-kelvin Std2 while earlier
firmware is Std1. Add GFX100 to the list, accepting that a
firmware 1/2 GFX100 without caps then gets 10 K rounding instead
of preset snapping. Any other body where the two sources disagree
is a wrong entry in one of the two lists, to fix in the data,
never with precedence code in the TUI or the library.
| WB shift R/B | WBShift_RB | no map lookup in the binary; true stores constant ±9 limits, matching the pane's current clamps |
| Dynamic range | DynamicRange | fixed 100/200/400 when true |
| Exposure bias | ExposureBias + ExposureBiasRange | grid from the range token (M2P3 everywhere); unit is EV x 30 in the binary, milli-EV in the profile, same grid |
| Highlight/Shadow tone | HighlightTone/ShadowTone | Std1: integer steps -2..+4; Std2: half steps (see "Cross-check" for the storage fix) |
| Color, Sharpness | Color, Sharpness | fixed ±4 when true |
| Noise reduction | NoiseReduction | fixed -4..+4 when true |
| Grain effect | GrainEffect | Std1: strength only (Off/Weak/Strong; LARGE sizes are Std2-only); Std2: strength + Large sizes (X-T5). The single GRAIN list in the pane must be filtered so Std1 bodies cannot cycle onto a Large variant |
| Color chrome / blue / Smooth skin | ChromeEffect, ColorChromeBlue, SmoothSkinEffect | fixed Off/Weak/Strong when true |
| Clarity | Clarity | fixed ±5 when true; absent in 12 of 36 groups (e.g. X-H1) |
| Lens modulation | LensModulationOpt | On/Off when true |
| Color space | ColorSpace | sRGB/AdobeRGB when true |

Element semantics are per-capability in the binary, not one uniform
rule; the table above bakes in the verified cases. For list-valued
capabilities the variant label is the map key for most of them, with
three exceptions the implementation must respect: GrainEffect (the
element text gates the strength list; the type attribute, "Std2",
gates the Large sizes), WBColorTemp (Std2 replaces the 31-preset
list with free-kelvin min/max), and WBShift_RB (no map at all: true
stores fixed ±9 limits).

| D-Range priority | WideDynamicRange | fixed Off/Weak/Strong/Plus (0/1/2/3) when true; true on 29 groups, false on 7 (X-T2, XPro2, both Gfx, X100F, X-T20, X-E3) |
| Portrait enhancer | PortraitEnhancer | fixed Off/Soft/Medium/Hard (1/2/3/4) when true; true on only X-M5Config1 and X-T30IIIConfig1 |
| Mono warm-cool | MonochromaticColor / BlackImageTone | one axis, two element names by era: BlackImageTone (4 groups, ±9 dial) is the legacy name, MonochromaticColor (24 groups, ±18) the modern one; no group carries both true. Row shows on either, clamp by which element fired, wire is dial x10 |
| Mono magenta-green | MonochromaticColor | fixed -18..+18 when true; absent on every BlackImageTone-era body (the axis ships only with the modern element) |
| Teleconverter | DigitalTeleConv | On/Off toggle when true; the type attribute (Std2/Std3) carries no value-list difference (the binary's table holds exactly ON(1)/OFF(2)) |

Rows the XML carries but the pane does not draw: MonochromaticColor,
HDR, CustomSetting, Rating, Battery, ImageSize, ImageQuality,
PreviewImage. No pane change for any of them; if a row is added
later, its variant rules belong in the table above first.

## Tests

- Caps parser: condition code `X-T5_0200` resolves to the X-T5Config2
  group; an unknown code yields no group; X-H1Config1 (the group for
  `X-H1_0100`) drops Clarity (absent) and Smooth skin (false) from
  the row list. All against the vendored string, no fixtures needed.
- Pane: with no caps applied (before attach, or unknown code), the
  row list is the full 20 rows unchanged.
- Value-list filtering: with X-T5Config2 applied, the tone rows step 0.5
  (Std2) and the WB row's offered modes include the two Auto additions;
  with X-H1Config1 (FilmSimulation Std2, GrainEffect Std1), the film
  row cannot cycle past Eterna and the grain row cannot cycle onto a
  Large variant.
- Film row filtering is by code set: a FILM array in arbitrary order
  filtered to Std2 keeps exactly the Std2 codes, not a positional
  prefix.
- `set_caps` on a pane whose selection sits past the end of the
  rebuilt list moves `selected` into range (the pre-fix behavior is a
  panic on the next key press; write the test against the pane with
  the cursor on Clarity, then apply X-H1Config1 caps).
- Kelvin row: on a Std2 group the row steps 10 K; on a Std1 group it
  steps through WB_KELVIN_PRESETS and lands only on preset values.
- rawst-link: WhiteBalance round-trips AutoWhite (0x8020) and
  AutoAmbience (0x8021) through wire()/from_wire_lenient; a profile
  with wire tone cell 15 reads back as +1.5, not +1, and
  apply_settings writes the tone cell as the stored value.
- No test can cover a real camera's 0xD186 answer; that stays with the
  probe's open phase, which already logs it (probe-out/expo/log.txt).

## Variant tables

The XML names variants (`FilmSimulation type="Std6"`, `FileType
type="Ext2"`) but the file itself does not define what Std6 contains.
The variant composition tables live in X RAW STUDIO's XRFC.dylib: a
static initializer builds one `std::multimap<std::string(label),
long(code)>` per capability (global `__ZL*Param`, e.g. FilmSimParam,
WhiteBalanceParam), and the SetCap* methods resolve their value lists
from those maps, keyed by the variant label for most list-valued
capabilities (exceptions are listed in the pane-row table above). The
maps are populated regardless of XRFC.DAT: they are pure static
data, so they can be read by dlopen-ing the dylib and walking the maps
(symbols listed by `nm XRFC.dylib`, `b __ZL*Param`), no camera needed.

For FilmSimulation and FileType the variants are cumulative (Std1 is
a subset of Std2 ... Std6; Std1 a subset of Ext1 and Ext2). The
ImageSize variants are parallel lists, not nested. The code numbers
are the converter's own codes. rawst-link uses the same numbers
everywhere (profile cells, bank properties), confirmed value by value
against these tables.

### FileType

| Variant | Values |
|---------|--------|
| Std1    | JPG(7), TIF(9) |
| Ext1    | JPG(7), TIF(9), TIF_16BIT(11) |
| Ext2    | JPG(7), HIF(18), TIF(9), TIF_16BIT(11) (binary insertion order; set-equal to JPG/TIF/HIF/TIF_16BIT) |
| false   | JPG(7) |

### ImageQuality

| Variant | Values |
|---------|--------|
| Std1    | Fine(2), Normal(3) |
| Ext1    | SuperFine(6), Fine(2), Normal(3) |

### ExposureBias ranges

The converter's codes are EV x 30, so a stop is 30 and a third is 10
(different unit from the profile cell's milli-EV; the grid at 1/3
steps is the same).

| Range | Legal values |
|-------|---------------------------|
| M2P3  | -60..+90 step 10 (-2.0 to +3.0 EV in 1/3 stops; 16 codes). Matches EXPOSURE_BIAS_STEPS_MILLI_EV in rawst-link. |
| M5P5  | -150..+150 step 10 (±5.0 EV; 31 codes). Not used by any group in the shipped XML. |

### FilmSimulation

| Variant | Values |
|---------|--------|
| Std1    | Provia(1), Velvia(2), Astia(3), Classic(11), NEGAhi(4), NEGAStd(5), Acros(12), AcrosYe(13), AcrosR(14), AcrosG(15), BW(6), BYe(7), BR(8), BG(9), Sepia(10) |
| Std2    | Std1 + Eterna(16) |
| Std3    | Std2 + ClassicNEGA(17) |
| Std4    | Std3 + BleachBypass(18) |
| Std5    | Std4 + NostalgicNEGA(19) |
| Std6    | Std5 + Reala(20) |

### WhiteBalance

| Variant | Values |
|---------|--------|
| Std1    | Auto(2), Custom1(0x8008), Custom2(0x8009), Custom3(0x800A), Temperature(0x8007), Daylight(4), Shade(0x8006), FLight1(0x8001), FLight2(0x8002), FLight3(0x8003), Incand(6), UWater(8) |
| Std2    | Auto_White(0x8020), Auto(2), Auto_Ambience(0x8021), then the full Std1 list |

The binary's GetWBMode can also answer 0x9001 (not an XML-declared
mode; it surfaces as the value when the loaded file's white-balance
shooting condition is 1). The TUI offers only XML-declared modes and
never writes 0x9001, so no pane or enum handling is needed for it.

### ImageSize

| Variant | Values |
|---------|--------|
| Std1    | L3x2(7), L16x9(8), L1x1(9), M3x2(4), M16x9(5), M1x1(6), S3x2(1), S16x9(2), S1x1(3) |
| Std2    | same as Std1 |
| Std3    | Std1 + L4x3(14), L5x4(16), M4x3(18), M5x4(20), S4x3(10), S5x4(12) |
| Std4    | Std1 + INSTAX_MINI(28), INSTAX_SQ(29), INSTAX_WIDE(30) |
| Ext1    | L4x3(14), L3x2(7), L16x9(8), L1x1(9), L65x24(15), L5x4(16), L7x6(17), S4x3(10), S3x2(1), S16x9(2), S1x1(3), S65x24(11), S5x4(12), S7x6(13) |
| Ext2    | L4x3(14), L3x2(7), L16x9(8), L1x1(9), L65x24(15), L5x4(16), L7x6(17), M4x3(18), M3x2(4), M16x9(5), M1x1(6), M65x24(19), M5x4(20), M7x6(21), S4x3(10), S3x2(1), S16x9(2), S1x1(3), S65x24(11), S5x4(12), S7x6(13) |
| Ext3    | all 27 values: every L/M/S size in every aspect (3x2, 16x9, 1x1, 65x24, 17x6, 3x4, 7x6, 5x4, 4x3) |

The Ext variants are parallel lists, not Std1 supersets: Ext1
drops Std1's M sizes and adds the 4x3/65x24/5x4/7x6 L aspects plus
the four extra S aspects; Ext2 also brings the matching M aspects
back. Pane rows do not use ImageSize, so these lists are reference
data only.

### GrainEffectSize

| Variant | Values |
|---------|--------|
| Std2    | SMALL(1), LARGE(2) |

### HighlightTone / ShadowTone

| Variant | Values |
|---------|--------|
| Std1    | -2..+4 integer steps (7 values) |
| Std2    | -2..+4 in 0.5 steps (13 values) |

### NoiseReduction

| Variant | Values |
|---------|--------|
| Std1    | -4..+4 |
| Std2    | -4..+4 |

### Capabilities with no variants (single global list when true)

DynamicRange 100/200/400; WideDRange 0(0)/P1(1)/P2(2)/P3(3);
GrainEffect, ColorChromeEffect, ColorChromeBlue, SmoothSkinEffect
OFF(1)/WEAK(2)/STRONG(3); ColorSpace sRGB(1)/AdobeRGB(2);
Clarity -5..+5; Color and Sharpness -4..+4; BlackImageTone -9..+9;
MonochromaticColorRG and MonochromaticColorWC -18..+18 (all x10 on
the wire); HDR 200(1)/400(2)/800(3)/800PLUS(4); DigitalTeleConv
ON(1)/OFF(2); PortraitEnhancer OFF(1)/SOFT(2)/MEDIUM(3)/HARD(4);
LMOMode ON(1)/OFF(2). Tone and color axes use code = value x 10 (so
Highlight "1.5" is wire 15).

### WB color temperature

WhiteBalance Temperature uses 2500K..10000K in 31 steps: 2500, 2550,
2650, 2700, 2800, 2850, 2950, 3000, 3100, 3200, 3300, 3400, 3600,
3700, 3800, 4000, 4200, 4300, 4500, 4800, 5000, 5300, 5600, 5900,
6300, 6700, 7100, 7700, 8300, 9100, 10000.

### Notes

- Three tables carry a `false` entry: FileType false = JPG(7); Rating
  and CustomSetting false = 0. It is the value list the binary
  resolves for those capabilities when their XML element is disabled.
- The XML's `<ExposureBiasRange>M2P3</ExposureBiasRange>` is identical
  across all 36 groups, so M5P5 never appears in the shipped XML; it
  is extra headroom in the binary. The TUI builds the exposure row
  from the group's range token, not a fixed list.
- GrainEffectSize has only a Std2 list (SMALL/LARGE). The XML's
  GrainEffect element gates the strength list; its `type` attribute
  gates the size list ("Std2" enables LARGE), so a body with
  `GrainEffect type="Std1"` (X-H1 among others) gets strengths but no
  Large sizes: the pane's single GRAIN list needs filtering by the
  same type attribute when the filter lands.

## Cross-check against rawst-link

Every enum the library carries was compared with the dumped tables:

- OutputFormat, FilmSimulation, WhiteBalance, ColorSpace, Grain,
  Effect, and the NR code table all match the binary value for value.
  WB_KELVIN_PRESETS equals the WBColorTemp list entry for entry.
- LensModulationOpt and DigitalTeleConv match (ON=1/OFF=2; the
  LMOMode and DigitalTeleConv tables in the binary each hold exactly
  ON(1)/OFF(2), confirming the 1/2 encoding the TUI already writes
  for both cells).
- WhiteBalance Std2 (the X-T5's variant) adds Auto_White(0x8020) and
  Auto_Ambience(0x8021), which the library enum lacks; as read-back
  modes they decode to As Shot/lenient defaults. When the variant
  filter lands, the enum needs the two modes or the pane will offer
  a camera-supported mode it cannot encode.
- The tone axes (Highlight/ShadowTone) are the one real gap: the
  camera grid on X-T5 (XML Std2) is -2..+4 in 0.5 steps, i.e. wire
  -20..+40 step 5, but RawSettingsView stores the cell divided by 10
  as a whole number and the TUI steps by whole stops. Three defects
  follow: a half-step as-shot value (wire 15) displays as +1 until the
  user touches the row; the user cannot set the half-step values the
  camera supports (+0.5, +1.5, +2.5, +3.5); and the pane clamps at
  -4..+4 while the camera grid starts at -2, so -3 and -4 are
  off-grid writes whose render effect is unverified. apply_settings
  itself is safe from the truncation because it diffs against the
  same truncated base, so an untouched tone cell is never
  rewritten. Fix belongs in this
  feature: store the cell as-is (x10), display in halves, step 0.5
  on Std2 bodies, clamp to the variant grid. Color/Sharpness
  (-4..+4) and Clarity (-5..+5) match their binary grids and the
  pane's current clamps.

## Out of scope (stays as is)

- rawst-link: no capability knowledge, no XML, no condition-code API
  beyond the existing generic property read. The two library changes
  this feature does need are listed under "Cross-check against
  rawst-link" and are exceptions, not a scope break: the
  WhiteBalance enum's two Std2 modes, and the tone-cell scale fix.
  Both are mechanical encodings of what the camera accepts, not
  capability policy.
- rawst-probe: keeps its optional --caps diagnostic unchanged.
- Exposure grid: already handled by the library table; the XML's
  uniform M2P3 range agrees with it.
