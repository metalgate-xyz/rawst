# rawst-tui

Terminal UI over [rawst-link](../rawst-link): attach a
Fujifilm camera over USB, browse the filesystem, pick RAF files, edit
the conversion settings, run the conversion on the camera, and save the
JPEG/TIFF/HEIF it produces.

## Run

```
cargo run
```

Requires a PTP-speaking Fujifilm camera attached over USB. On Linux, the
device must be readable by your user (udev rule or root).

## Session flow

The camera is not opened implicitly. Conversion requires a live session:

1. Press `a` to attach. The app opens the PTP session, runs the vendor
   handshake (camera-mode check, host-attached state), reads the
   camera's current settings, and shows the model in the status bar.
2. If the attach fails, the status bar shows the reason. The most common
   one: the camera is not in USB-RAW (tether conversion) mode; enable it
   in the camera menu and press `a` again.
3. Press `d` to detach.

Settings can only be edited while a camera is attached; when detached the
settings pane is dimmed. The values start from what the camera reports
at attach, and are pushed to the camera as part of each conversion.

If the USB connection drops mid-batch, the session is dropped, remaining
files are skipped, and the status bar reports the failure; attach again
to continue.

## Keys

The left pane lists files, the right pane lists settings. The yellow
border marks the focused pane.

| Key | Action |
| --- | --- |
| a / d | attach / detach the camera |
| Tab | switch focus between files and settings |
| Up / Down | move the cursor in the focused pane |
| Enter | open a directory, or pick/unpick a `.raf` file (files pane) |
| Left / Right | change the selected setting's value (settings pane; h/l also work) |
| o | set the output directory to the directory being browsed |
| c | convert all picked files, saving results to the output directory |
| r | reset job state and picks |
| q | quit |

The mouse also works: scroll either pane, click a file to pick it, click
a setting to select it.

Output format is the first row of the settings pane; Left/Right on it
cycles JPEG, TIFF, HEIF. Output files are written as
`<input-stem>.<ext>` in the output directory, which is shown in the
status bar.

Conversion runs in a background thread that owns the camera session; the
status bar reports progress per file, and the job panel lists each saved
file or the error instead.

Note: the exact wire offsets for individual settings inside the settings
blob are still being verified against hardware; see the caveats in the
library README before relying on a specific setting.
