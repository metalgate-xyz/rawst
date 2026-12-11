//! PTP operation codes, Fujifilm vendor opcodes, and response codes.

/// Standard PTP operation codes used by the protocol.
pub const GET_DEVICE_INFO: u16 = 0x1001;
pub const OPEN_SESSION: u16 = 0x1002;
pub const CLOSE_SESSION: u16 = 0x1003;
pub const GET_OBJECT_HANDLES: u16 = 0x1007;
pub const GET_OBJECT_INFO: u16 = 0x1008;
pub const GET_OBJECT: u16 = 0x1009;
pub const GET_THUMB: u16 = 0x100A;
pub const DELETE_OBJECT: u16 = 0x100B;
pub const GET_DEVICE_PROP_VALUE: u16 = 0x1015;
pub const SET_DEVICE_PROP_VALUE: u16 = 0x1016;

/// Fujifilm vendor upload ops.
pub const FUJI_SEND_OBJECT_INFO: u16 = 0x900C;
pub const FUJI_SEND_OBJECT: u16 = 0x900D;

/// Fujifilm device property: start RAW conversion (u16). 1 renders at
/// full resolution, 0 a reduced-size image.
pub const PROP_START_CONVERSION: u16 = 0xD183;
/// Fujifilm device property: the conversion profile (variable-length
/// blob; see [`crate::profile`]).
pub const PROP_CONVERSION_PROFILE: u16 = 0xD185;
/// Fujifilm device property: IOP code (string).
pub const PROP_IOP_CODE: u16 = 0xD184;
/// Fujifilm device property: host SDK count (int32). X RAW STUDIO
/// writes 1 on attach; the camera may answer 0x200A, and the working
/// conversion flow never sends it.
pub const PROP_SDK_COUNT: u16 = 0xD040;
/// Fujifilm device property: camera mode (u16).
pub const PROP_CAMERA_MODE: u16 = 0xD16E;
/// Fujifilm device property: tether RAW condition code (string), the
/// key into X RAW STUDIO's ConversionCaps capability table.
pub const PROP_TETHER_CONDITION: u16 = 0xD186;

/// Selector parameter that switches the GetDevicePropValue read of
/// 0xD212 into the converted-object event-list mode.
pub const CONVERTED_LIST_SELECTOR: u32 = 0xD212;

/// PTP standard response code wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseCode(pub u16);

impl ResponseCode {
    pub const OK: ResponseCode = ResponseCode(0x2001);
    pub const SESSION_ALREADY_OPEN: ResponseCode = ResponseCode(0x201E);

    /// Error if the code is not OK.
    pub fn check(self) -> Result<(), crate::Error> {
        if self.0 == Self::OK.0 {
            Ok(())
        } else {
            Err(crate::Error::PtpResponse(self.0))
        }
    }
    pub fn is_ok(self) -> bool {
        self.0 == Self::OK.0
    }
}
