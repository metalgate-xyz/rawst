//! # rawst-link
//!
//! Rust client for the camera-side RAW conversion that FUJIFILM X RAW
//! STUDIO performs: upload a RAF to the camera over PTP (ISO 15740),
//! patch the conversion profile, and download the JPEG/TIFF the camera's
//! own processor renders.
//!
//! The wire sequence is:
//!
//! 1. OpenSession (transaction IDs restart at 1 each session),
//! 2. upload the RAF (vendor ops 0x900C SendObjectInfo + 0x900D SendObject),
//! 3. `GetDevicePropValue(0xD185)`: the as-shot conversion profile,
//! 4. patch only the changed cells and write the 629-byte host form back
//!    via `SetDevicePropValue(0xD185)`,
//! 5. trigger with `0xD183` (u16: 1 full resolution, 0 reduced preview),
//! 6. poll `GetObjectHandles` for a handle that was not there before the
//!    trigger,
//! 7. download it (`GetThumb` for previews, else `GetObject`) and delete
//!    it from the camera.
//!
//! No USB access is needed for the pure-wire modules ([`profile`],
//! [`settings`], [`ptp`]); the transport in [`usb`] requires a connected
//! camera.

pub mod error;
pub mod ops;
pub mod profile;
pub mod ptp;
pub mod settings;
pub mod usb;

pub use error::{Error, Result};
pub use profile::{Profile, RawSettingsView, WhiteBalanceSource};

use ops::ResponseCode;
use ptp::DeviceInfo;
use std::time::{Duration, Instant};

/// How long a conversion may take before giving up. A camera that stops
/// responding mid-conversion answers 0x2019 to further commands and
/// needs a power cycle; retrying in software makes it worse.
pub const CONVERSION_TIMEOUT_MS: u64 = 30_000;
/// Poll cycle for the conversion-result handle list.
pub const CONVERSION_POLL_MS: u64 = 100;
/// Timeout for the converted-object list read (selector 0xD212).
pub const CONVERTED_LIST_TIMEOUT_MS: u64 = 15_000;
/// Attempts for a profile write answered with 0x1006 (busy), and the
/// pause between them.
pub const PROFILE_WRITE_ATTEMPTS: u32 = 10;
pub const PROFILE_WRITE_RETRY_MS: u64 = 100;

/// A live conversation with a camera: one PTP session over one USB
/// interface. The protocol needs no vendor handshake beyond OpenSession:
/// the camera serves conversion operations as soon as a session exists.
pub struct Camera {
    pub(crate) inner: usb::UsbCamera,
    session: u32,
    transaction: u32,
    /// Object handles listed immediately before the last trigger; the
    /// result of that conversion is a handle not among these.
    handles_before_trigger: Vec<u32>,
}

impl Camera {
    /// Enumerate Fujifilm cameras on the USB bus and open the first one
    /// that yields a PTP session. A device that fails to open or session
    /// is closed and the search moves to the next; only after all devices
    /// fail does the last failure surface.
    pub fn open() -> Result<Self> {
        Self::enumerate(usb::FUJIFILM_VID, 0)
    }

    pub fn open_vid_pid(vid: u16, pid: u16) -> Result<Self> {
        Self::enumerate(vid, pid)
    }

    fn enumerate(vid: u16, pid: u16) -> Result<Self> {
        let devices = usb::UsbCamera::list_vid_pid(vid, pid)?;
        let mut last_err = Error::NoCamera;
        for device in devices {
            let inner = match usb::UsbCamera::open_device(device) {
                Ok(cam) => cam,
                Err(e) => {
                    // Surface what actually failed instead of collapsing
                    // every open error into NoCamera: a claim rejected by
                    // the OS PTP stack must not be reported as "no camera".
                    last_err = e;
                    continue;
                }
            };
            match Self::open_with(inner) {
                Ok(cam) => return Ok(cam),
                Err(e) => {
                    last_err = e;
                    continue;
                }
            }
        }
        Err(last_err)
    }

    /// Open a session on an already-claimed USB device without any
    /// vendor steps. Public so a probe can observe the camera's state
    /// with plain PTP property reads.
    pub fn open_unchecked() -> Result<Self> {
        let devices = usb::UsbCamera::list_vid_pid(usb::FUJIFILM_VID, 0)?;
        let device = devices.into_iter().next().ok_or(Error::NoCamera)?;
        let inner = usb::UsbCamera::open_device(device)?;
        Self::open_with(inner)
    }

    fn open_with(inner: usb::UsbCamera) -> Result<Self> {
        let mut cam = Self {
            inner,
            session: 0,
            transaction: 0,
            handles_before_trigger: Vec::new(),
        };
        cam.start_session(1)?;
        Ok(cam)
    }

    pub fn session_id(&self) -> u32 {
        self.session
    }

    /// USB product string of the camera (model name), from the descriptor.
    pub fn product_name(&self) -> &str {
        self.inner.product_name()
    }

    // ===============================
    // Session management
    // ===============================

    /// OpenSession with the session-ID parameter. The camera restarts
    /// transaction numbering for a new session: an OpenSession that
    /// continues the old count is answered with 0x2006, so the counter
    /// is reset before the OpenSession itself, which makes a
    /// close-then-reopen on this object work like a fresh attach.
    /// A SessionAlreadyOpen answer closes the stale session and
    /// retries once.
    pub fn start_session(&mut self, id: u32) -> Result<()> {
        self.transaction = 0;
        match self.simple_command_ok(ops::OPEN_SESSION, &[id]) {
            Ok(()) => {
                self.session = id;
                Ok(())
            }
            Err(Error::PtpResponse(0x201E)) => {
                // A stale session from a dropped connection: close (the
                // camera may refuse, which is fine) and open again with a
                // fresh transaction count.
                let _ = self.simple_command(ops::CLOSE_SESSION, &[]);
                self.transaction = 0;
                self.simple_command_ok(ops::OPEN_SESSION, &[id])?;
                self.session = id;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// CloseSession. The operation takes no parameters; sending the
    /// session ID gets 0x2006 and leaves the session open on the
    /// camera, which blocks the next connection.
    pub fn close_session(&mut self) -> Result<()> {
        let r = self.simple_command(ops::CLOSE_SESSION, &[])?;
        ResponseCode(r).check()?;
        self.session = 0;
        Ok(())
    }

    // ===============================
    // Conversion flow
    // ===============================

    /// Upload a RAF to the camera's conversion buffer: vendor op 0x900C
    /// announcing the file (standard PTP ObjectInfo: format 0xF802, size,
    /// filename "FUP_FILE.dat"), then 0x900D carrying the bytes. The
    /// announced size is a u32, so a larger input is refused rather
    /// than wrapped.
    pub fn upload_raf(&mut self, raf: &[u8]) -> Result<()> {
        let size = u32::try_from(raf.len()).map_err(|_| {
            Error::RafRejected(format!(
                "file is {} bytes, over the u32 size limit",
                raf.len()
            ))
        })?;
        let info = settings::ObjectInfo::for_raw(size).to_bytes();
        self.send_data_ok(ops::FUJI_SEND_OBJECT_INFO, &[0, 0, 0], &info)?;
        self.send_data_ok(ops::FUJI_SEND_OBJECT, &[], raf)?;
        Ok(())
    }

    /// Read the conversion profile (device property 0xD185): the as-shot
    /// settings of the RAF in the conversion buffer. Readable only after
    /// an upload of a RAF this body shot; otherwise the camera answers
    /// 0x2002.
    pub fn read_profile(&mut self) -> Result<Profile> {
        let (_, data) = self.receive_prop(ops::PROP_CONVERSION_PROFILE)?;
        Profile::parse(&data)
    }

    /// Write the conversion profile in the 629-byte host form. The
    /// camera can answer 0x1006 (busy) to a settings write; retry
    /// that answer up to [`PROFILE_WRITE_ATTEMPTS`] times with a
    /// [`PROFILE_WRITE_RETRY_MS`] pause. Any other non-OK code is
    /// surfaced immediately.
    pub fn write_profile(&mut self, profile: &Profile) -> Result<()> {
        let data = profile.to_host_write_form();
        for attempt in 1..=PROFILE_WRITE_ATTEMPTS {
            match self.send_prop(
                ops::SET_DEVICE_PROP_VALUE,
                ops::PROP_CONVERSION_PROFILE,
                &data,
            ) {
                Ok(0x2001) => return Ok(()),
                Ok(0x1006) if attempt < PROFILE_WRITE_ATTEMPTS => {
                    std::thread::sleep(Duration::from_millis(PROFILE_WRITE_RETRY_MS));
                }
                Ok(0x1006) => {
                    return Err(Error::CameraBusy(
                        "the camera kept answering busy to the profile write".into(),
                    ))
                }
                Ok(0x2019) => {
                    return Err(Error::CameraBusy(
                        "a leftover conversion output may be blocking new ones".into(),
                    ))
                }
                Ok(code) => return Err(Error::PtpResponse(code)),
                Err(e) => return Err(e),
            }
        }
        unreachable!("the loop returns on its last iteration")
    }

    /// Trigger the conversion of the uploaded RAF (device property
    /// 0xD183, u16): `true` renders at full resolution, `false` a
    /// reduced-size image the camera produces faster. The snapshot of
    /// existing object handles is taken here, so the caller identifies
    /// the result as a handle that is new since the trigger.
    pub fn trigger_conversion(&mut self, full_resolution: bool) -> Result<()> {
        self.handles_before_trigger = self.object_handles()?;
        let value: u16 = u16::from(full_resolution);
        self.send_prop_ok(ops::PROP_START_CONVERSION, &value.to_le_bytes())
    }

    /// All object handles on the camera (GetObjectHandles with
    /// storage=any, format=any, parent=0). The uploaded RAF is not
    /// listed; conversion outputs are.
    pub fn object_handles(&mut self) -> Result<Vec<u32>> {
        let (_, data) = self.receive_data(
            ops::GET_OBJECT_HANDLES,
            &[0xFFFF_FFFF, 0, 0],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        if data.len() < 4 {
            return Ok(Vec::new());
        }
        let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
        let available = (data.len() - 4) / 4;
        let count = count.min(available);
        Ok((0..count)
            .map(|i| u32::from_le_bytes(data[4 + 4 * i..8 + 4 * i].try_into().unwrap()))
            .collect())
    }

    /// Poll for the conversion result: the first handle that appeared
    /// since [`Camera::trigger_conversion`] took its snapshot. `None`
    /// when `timeout` elapses first. A timeout usually means the camera
    /// stopped responding mid-conversion; do not trigger again,
    /// power-cycle instead.
    pub fn wait_for_result(&mut self, timeout: Duration) -> Result<Option<u32>> {
        let deadline = Instant::now() + timeout;
        loop {
            let handles = self.object_handles()?;
            if let Some(&h) = handles
                .iter()
                .find(|h| !self.handles_before_trigger.contains(h))
            {
                return Ok(Some(h));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(CONVERSION_POLL_MS));
        }
    }

    /// Download the converted image (`GetObject`). The returned bytes are
    /// the whole output file; the container may differ from the
    /// requested one if the body does not support it.
    pub fn get_object(&mut self, handle: u32) -> Result<Vec<u8>> {
        let (_, data) = self.receive_data(
            ops::GET_OBJECT,
            &[handle],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        Ok(data)
    }

    /// Download only the object's thumbnail payload (`GetThumb`): for a
    /// conversion output this is a small JPEG a fraction of the full
    /// size. Errors (some bodies refuse the request) are surfaced to the
    /// caller, which can fall back to [`Camera::get_object`].
    pub fn get_thumb(&mut self, handle: u32) -> Result<Vec<u8>> {
        let (_, data) = self.receive_data(
            ops::GET_THUMB,
            &[handle],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        Ok(data)
    }

    /// DeleteObject for a conversion output. A refusal is not fatal for
    /// the caller's data (the output is already downloaded); it only
    /// leaves the object on the camera, where a later clear removes it.
    pub fn delete_object(&mut self, handle: u32) -> Result<()> {
        let r = self.simple_command(ops::DELETE_OBJECT, &[handle])?;
        ResponseCode(r).check()
    }

    /// Delete conversion outputs an earlier run left on the camera. A
    /// leftover makes the camera answer "busy" (0x2019) to new
    /// conversions, even in a fresh session. Only JPEG/TIFF objects are
    /// deleted; anything else is kept. Returns the deleted object
    /// handles.
    pub fn clear_leftover_outputs(&mut self) -> Result<Vec<u32>> {
        let mut deleted = Vec::new();
        for handle in self.object_handles()? {
            let info = self.object_info(handle)?;
            if !matches!(info.object_format, 0x3801 | 0x380D) {
                continue;
            }
            match self.delete_object(handle) {
                Ok(()) => deleted.push(handle),
                Err(e) => return Err(e),
            }
        }
        Ok(deleted)
    }

    /// ObjectInfo for a handle (standard PTP dataset).
    pub fn object_info(&mut self, handle: u32) -> Result<settings::ObjectInfo> {
        let (_, data) = self.receive_data(
            ops::GET_OBJECT_INFO,
            &[handle],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        settings::ObjectInfo::parse_standard(&data)
    }

    // ===============================
    // Convenience flows
    // ===============================

    /// One full conversion: upload, read the as-shot profile, apply the
    /// changed settings (None keeps the RAF's own values), write the
    /// profile, trigger, wait, download, and delete the output from
    /// the camera.
    pub fn convert(
        &mut self,
        raf: &[u8],
        changes: Option<&RawSettingsView>,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        self.upload_raf(raf)?;
        let mut profile = self.read_profile()?;
        if let Some(changes) = changes {
            let base = profile::read_settings(&profile);
            profile::apply_settings(&mut profile, changes, &base, self.product_name())?;
            self.write_profile(&profile)?;
        }
        self.trigger_conversion(true)?;
        let handle = self
            .wait_for_result(timeout)?
            .ok_or(Error::ConversionTimeout)?;
        let data = self.get_object(handle)?;
        self.delete_object(handle)?;
        Ok(data)
    }

    /// One reduced-size preview conversion of an already-uploaded RAF:
    /// optionally patch the profile with the changed settings, trigger,
    /// download its thumbnail (falling back to the full output), and
    /// delete the output from the camera. Returns the uploaded RAF's
    /// as-shot settings (before any patch) and the image bytes.
    pub fn preview(
        &mut self,
        changes: Option<&RawSettingsView>,
        timeout: Duration,
    ) -> Result<(RawSettingsView, Vec<u8>)> {
        let profile = self.read_profile()?;
        let base = profile::read_settings(&profile);
        if let Some(changes) = changes {
            let mut profile = profile;
            profile::apply_settings(&mut profile, changes, &base, self.product_name())?;
            self.write_profile(&profile)?;
        }
        self.trigger_conversion(false)?;
        let handle = self
            .wait_for_result(timeout)?
            .ok_or(Error::ConversionTimeout)?;
        let data = match self.get_thumb(handle) {
            Ok(d) if !d.is_empty() => d,
            _ => self.get_object(handle)?,
        };
        self.delete_object(handle)?;
        Ok((base, data))
    }

    // ===============================
    // Generic PTP property and command plumbing
    // ===============================

    /// GetDevicePropValue for a blob property: the raw response code and
    /// payload.
    pub fn get_device_prop_blob(&mut self, prop: u16) -> Result<Vec<u8>> {
        let (_, data) = self.receive_prop(prop)?;
        Ok(data)
    }

    /// SetDevicePropValue with a data phase, returning the raw response
    /// code. Used by diagnostics that must keep the camera's answer.
    pub fn set_device_prop_blob_code(&mut self, prop: u16, data: &[u8]) -> Result<u16> {
        self.send_prop(ops::SET_DEVICE_PROP_VALUE, prop, data)
    }

    /// GetDevicePropValue for a string-typed property, with all spaces
    /// removed as X RAW STUDIO does.
    pub fn get_device_prop_string(&mut self, prop: u16) -> Result<String> {
        let (_, data) = self.receive_data(
            ops::GET_DEVICE_PROP_VALUE,
            &[prop as u32],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        Ok(ptp::trim_spaces(&ptp::parse_ptp_string(&data)?))
    }

    /// GetDevicePropValue for a u16-typed property.
    pub fn get_device_prop_u16(&mut self, prop: u16) -> Result<u16> {
        let (_, data) = self.receive_data(
            ops::GET_DEVICE_PROP_VALUE,
            &[prop as u32],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        if data.len() < 2 {
            return Err(Error::TruncatedPacket);
        }
        Ok(u16::from_le_bytes(data[0..2].try_into().unwrap()))
    }

    /// SetDevicePropValue for a u16-typed property.
    pub fn set_device_prop_u16(&mut self, prop: u16, value: u16) -> Result<()> {
        self.send_prop_ok(prop, &value.to_le_bytes())
    }

    /// The converted-object event list (vendor read 0x1015 with selector
    /// 0xD212): entries of (code, value); code 0xD20E marks a conversion
    /// event, which X RAW STUDIO uses as its completion signal.
    pub fn converted_list(&mut self) -> Result<Vec<u32>> {
        let (_, data) = self.receive_data(
            ops::GET_DEVICE_PROP_VALUE,
            &[ops::CONVERTED_LIST_SELECTOR],
            Duration::from_millis(CONVERTED_LIST_TIMEOUT_MS),
        )?;
        settings::parse_converted_list(&data)
    }

    /// The camera's PTP DeviceInfo (standard op 0x1001).
    pub fn device_info(&mut self) -> Result<DeviceInfo> {
        let (_, data) = self.receive_data(
            ops::GET_DEVICE_INFO,
            &[],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        )?;
        DeviceInfo::parse(&data)
    }

    /// Read one PTP event packet from the interrupt-in endpoint, if the
    /// device exposes one. `Ok(None)` means no packet arrived within the
    /// timeout.
    pub fn read_event_packet(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        self.inner.read_event_packet(timeout)
    }

    /// Raw vendor exchange without any fixed op shape: the probe's
    /// escape hatch. [`VendorData`] selects the data phase (none, out
    /// with these bytes, or in), `params` travels in the command
    /// container. Returns the PTP response code, response params, and
    /// the data-in payload.
    pub fn vendor_raw(
        &mut self,
        code: u16,
        params: &[u32],
        data: VendorData<'_>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u32>, Vec<u8>)> {
        let xid = self.next_transaction();
        self.inner.command_only(code, xid, params)?;
        let mut rx = Vec::new();
        match data {
            VendorData::Out(bytes) => {
                self.inner.write_data(code, xid, bytes, timeout)?;
            }
            VendorData::In => {
                rx = self.inner.read_data(xid, timeout)?;
            }
            VendorData::None => {}
        }
        let resp = self.inner.read_response(xid)?;
        Ok((resp.code, resp.params.to_vec(), rx))
    }

    /// Diagnostic reprise of the old SDK-count write (device property
    /// 0xD040): the working conversion flow never sends it, but a probe
    /// can still observe what the camera answers. Returns the raw
    /// response code; failures are not fatal to a session.
    pub fn probe_sdk_count(&mut self, value: i32) -> Result<u16> {
        self.send_prop(
            ops::SET_DEVICE_PROP_VALUE,
            ops::PROP_SDK_COUNT,
            &value.to_le_bytes(),
        )
    }

    fn next_transaction(&mut self) -> u32 {
        self.transaction = self.transaction.wrapping_add(1);
        self.transaction
    }

    pub(crate) fn simple_command(&mut self, code: u16, params: &[u32]) -> Result<u16> {
        let xid = self.next_transaction();
        self.inner.command_only(code, xid, params)?;
        let resp = self.inner.read_response(xid)?;
        Ok(resp.code)
    }

    fn simple_command_ok(&mut self, code: u16, params: &[u32]) -> Result<()> {
        let r = self.simple_command(code, params)?;
        ResponseCode(r).check()
    }

    fn send_data_ok(&mut self, code: u16, params: &[u32], data: &[u8]) -> Result<()> {
        let timeout = Duration::from_millis(usb::UPLOAD_TIMEOUT_MS);
        let xid = self.next_transaction();
        self.inner.command_only(code, xid, params)?;
        self.inner.write_data(code, xid, data, timeout)?;
        let resp = self.inner.read_response(xid)?;
        ResponseCode(resp.code).check()
    }

    fn receive_data(
        &mut self,
        code: u16,
        params: &[u32],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let xid = self.next_transaction();
        self.inner.command_only(code, xid, params)?;
        let data = self.inner.read_data(xid, timeout)?;
        let resp = self.inner.read_response(xid)?;
        ResponseCode(resp.code).check()?;
        Ok((resp.code, data))
    }

    fn receive_prop(&mut self, prop: u16) -> Result<(u16, Vec<u8>)> {
        match self.receive_data(
            ops::GET_DEVICE_PROP_VALUE,
            &[prop as u32],
            Duration::from_millis(usb::USB_TIMEOUT_MS),
        ) {
            Ok(r) => Ok(r),
            Err(Error::PtpResponse(0x2002)) => Err(Error::RafRejected(
                "the camera refused the conversion profile read; it only converts RAFs it shot itself".into(),
            )),
            Err(Error::PtpResponse(0x2019)) => Err(Error::CameraBusy(
                "a leftover conversion output may be blocking new ones".into(),
            )),
            Err(e) => Err(e),
        }
    }

    fn send_prop(&mut self, code: u16, prop: u16, data: &[u8]) -> Result<u16> {
        let xid = self.next_transaction();
        self.inner.command_only(code, xid, &[prop as u32])?;
        self.inner
            .write_data(code, xid, data, Duration::from_millis(usb::USB_TIMEOUT_MS))?;
        let resp = self.inner.read_response(xid)?;
        Ok(resp.code)
    }

    fn send_prop_ok(&mut self, prop: u16, data: &[u8]) -> Result<()> {
        match self.send_prop(ops::SET_DEVICE_PROP_VALUE, prop, data) {
            Ok(0x2001) => Ok(()),
            Ok(0x2019) => Err(Error::CameraBusy(
                "a leftover conversion output may be blocking new ones".into(),
            )),
            Ok(code) => Err(Error::PtpResponse(code)),
            Err(e) => Err(e),
        }
    }
}

/// Data phase selection for [`Camera::vendor_raw`].
pub enum VendorData<'a> {
    /// No data phase, command and response only.
    None,
    /// Data-out toward the camera with exactly these bytes.
    Out(&'a [u8]),
    /// Data-in from the camera, returned by the call.
    In,
}

impl Drop for Camera {
    fn drop(&mut self) {
        if self.session != 0 {
            let _ = self.close_session();
        }
    }
}
