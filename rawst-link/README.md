# rawst-link

Rust client for the camera-side RAW conversion that FUJIFILM X RAW STUDIO
performs: upload a RAF (RAW) file to a Fujifilm camera over PTP (ISO 15740),
patch the conversion profile, and download the JPEG or TIFF the camera's
own processor renders.

The conversion flow follows the wire sequence of the original application,
verified against the evidence-tagged fujifilm-ptp-reference captures, the
disassembled XGFXAPI binary, and libfuji's real 0xD185 profile dumps
(committed under `tests/fixtures/`).

## Protocol summary

Standard PTP over USB bulk endpoints, plus Fujifilm vendor operations:

| Step | Operation | Code | Notes |
|------|-----------|------|-------|
| 1 | OpenSession | 0x1002 | standard PTP; transaction IDs restart at 1 each session |
| 2 | SendObjectInfo (vendor) | 0x900C | 0x72-byte object info: RAF format code 0xF802, size, name "FUP_FILE.dat" |
| 3 | SendObject (vendor) | 0x900D | whole RAF file |
| 4 | GetDevicePropValue 0xD185 | 0x1015 | the as-shot conversion profile (variable length, see below) |
| 5 | SetDevicePropValue 0xD185 | 0x1016 | patched profile, always the 629-byte host-write form |
| 6 | SetDevicePropValue 0xD183 | 0x1016 | u16 trigger: 1 full resolution, 0 reduced-size preview |
| 7 | GetObjectHandles | 0x1007 | poll for a handle new since the trigger |
| 8 | GetThumb / GetObject | 0x100A / 0x1009 | download the preview thumbnail or the full output |
| 9 | DeleteObject | 0x100B | remove the output from the camera |

No vendor handshake is needed: no 0xD040 SDK-count write, no camera-mode
gate. Attach is find, claim, OpenSession. CloseSession takes no parameters;
sending one wedges the camera for the next connection. The camera only
converts RAFs it shot itself: the 0xD185 read of a foreign RAF answers
0x2002.

## The 0xD185 conversion profile

A PTP header (u16 numParams, an IOPCode string, padding), then signed
little-endian u32 cells from byte 0x1FD: 30 cells in the host-write form
(numbered 1..29 after the uncharacterized cell 0). Camera reads are
shorter (601/605/625/629 bytes observed); the host always writes 629.
Full layout and value tables are documented in `src/profile.rs`; unit
tests validate the parser against the committed captures.

## Usage

```rust
use std::time::Duration;
use rawst_link::settings::{FilmSimulation, OutputFormat};
use rawst_link::{profile::RawSettingsView, Camera};

let mut camera = Camera::open()?;
let raf = std::fs::read("DSCF0001.RAF")?;

let mut changes = RawSettingsView::default();
changes.film_simulation = FilmSimulation::ClassicChrome;
changes.file_type = OutputFormat::Jpeg;

// Changed cells are patched onto the file's as-shot profile; everything
// else keeps the camera's own values.
let image = camera.convert(&raf, Some(&changes), Duration::from_secs(30))?;
std::fs::write("DSCF0001.jpg", image)?;
```

## Module layout

- `ptp`: PTP container encode/decode and string helpers. Pure.
- `ops`: operation and property code constants, response codes. Pure.
- `profile`: the 0xD185 profile (parse, patch-in-place, host-write form)
  and the typed settings view. Pure, tested against real captures.
- `settings`: output/WB/film-simulation enums, the upload object info,
  and the converted-list parser. Pure.
- `usb`: rusb bulk transport with STALL recovery (requires a camera).
- `error`: crate error type.

`rawst-probe` (sibling crate) drives each wire step against live
hardware and logs the camera's answers; `rawst-tui` is the
interactive frontend.

## Testing

`cargo test` runs unit tests over the wire formats, including the three
real 0xD185 captures in `tests/fixtures/` (from libfuji, MIT; see the
fixtures README). No camera is required.
