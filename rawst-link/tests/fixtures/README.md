# d185 conversion-profile fixtures

Captures of the Fujifilm device property 0xD185 (the RAW conversion
profile exchanged during tether conversion), taken from the libfuji
project (https://github.com/petabyt/libfuji, MIT license), directory
`fp/d185/`. Do not modify these files.

* `xt5_d185_initial.bin` (601 bytes): a camera-read profile as it looks
  right after a RAF upload, before any host write. Camera reads can be
  shorter than the 629-byte host form: this body physically sends 23
  cells.
* `xt5_d185_3_to_host.bin` (601 bytes): a camera read echoing the host
  layout (numParams 29) while still truncating trailing cells.
* `xt5_d185_2.bin` (629 bytes): the host-write form in full: 30 cells,
  numParams 29, IOPCode length byte 9 (counting the NUL), tail cell 0.
  This capture has ImageQuality 3 (Normal); the two 601-byte captures
  have 2 (Fine).

The profile parser in `src/profile.rs` is validated against all three;
`tests/fixtures/README.md` here documents their provenance.
