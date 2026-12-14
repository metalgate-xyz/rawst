//! Wire interpretation the probe needs beyond the library surface:
//! small helpers over [`Camera::vendor_raw`] that surface raw PTP
//! response codes for logging.

use rawst_link::ops;
use rawst_link::ptp::{parse_ptp_string, trim_spaces};
use rawst_link::usb;
use rawst_link::{Camera, Error, VendorData};
use std::time::Duration;

/// One raw exchange: the PTP response code, response params, and (for
/// data-in) the payload, with the response code kept verbatim however
/// the camera answered.
pub fn raw_exchange(
    cam: &mut Camera,
    code: u16,
    params: &[u32],
    data: VendorData<'_>,
) -> Result<(u16, Vec<u32>, Vec<u8>), Error> {
    cam.vendor_raw(
        code,
        params,
        data,
        Duration::from_millis(usb::USB_TIMEOUT_MS),
    )
}

/// GetDevicePropValue as a data-in exchange, keeping the response code.
/// Returns the code and the raw value bytes.
pub fn prop_raw(cam: &mut Camera, prop: u16) -> Result<(u16, Vec<u8>), Error> {
    let (code, _, data) = raw_exchange(
        cam,
        ops::GET_DEVICE_PROP_VALUE,
        &[prop as u32],
        VendorData::In,
    )?;
    Ok((code, data))
}

/// GetDevicePropValue for a u16-typed property, keeping the response
/// code. A non-OK code yields a zero value.
pub fn prop_u16(cam: &mut Camera, prop: u16) -> Result<(u16, u16), Error> {
    let (code, data) = prop_raw(cam, prop)?;
    let value = if code == 0x2001 && data.len() >= 2 {
        u16::from_le_bytes(data[0..2].try_into().unwrap())
    } else {
        0
    };
    Ok((code, value))
}

/// GetDevicePropValue for a string-typed property (spaces removed as
/// X RAW STUDIO does), keeping the response code. A non-OK code yields
/// an empty string.
pub fn prop_str(cam: &mut Camera, prop: u16) -> Result<(u16, String), Error> {
    let (code, data) = prop_raw(cam, prop)?;
    let value = if code == 0x2001 {
        trim_spaces(&parse_ptp_string(&data)?)
    } else {
        String::new()
    };
    Ok((code, value))
}

/// DeleteObject (standard 0x100B) keeping the response code.
pub fn delete_object_raw(cam: &mut Camera, handle: u32) -> Result<u16, Error> {
    let (code, _, _) = raw_exchange(cam, ops::DELETE_OBJECT, &[handle, 0], VendorData::None)?;
    Ok(code)
}
