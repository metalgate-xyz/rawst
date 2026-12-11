# rawst

Rust reimplementation of the camera-side RAW conversion that FUJIFILM X RAW
STUDIO does: send a RAF file to a Fujifilm camera over USB, let the camera's
own processor render it to JPEG or TIFF, and get the result back. The camera
applies its hardware rendering — film simulations, white balance, and the
rest — which no desktop RAW demosaicer reproduces exactly.

## Crates

- **rawst-link** — client library. PTP (ISO 15740) over USB bulk with
  Fujifilm vendor operations: RAF upload, conversion profile read/patch,
  the convert trigger, result polling, download.
- **rawst-tui** — interactive frontend. Pick RAF files, edit settings,
  preview conversions in the terminal.
- **rawst-probe** — hardware probe. Drives each wire phase against a live
  camera and logs the answers.

## Usage

```sh
cargo run -p rawst-tui
```

Attach a camera over USB, select a RAF it shot itself, adjust the
conversion settings, and convert.
