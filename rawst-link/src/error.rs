//! Error type for the crate.

use thiserror::Error as ThisError;

#[derive(Debug, ThisError)]
pub enum Error {
    #[error("USB transport error: {0}")]
    Usb(#[from] rusb::Error),

    #[error("no Fujifilm camera found on the USB bus")]
    NoCamera,

    #[error("PTP response error: code 0x{0:04X}")]
    PtpResponse(u16),

    #[error("PTP container was truncated or malformed")]
    TruncatedPacket,

    #[error("unknown PTP container type {0}")]
    UnknownContainer(u16),

    #[error("camera did not produce a converted image in time")]
    ConversionTimeout,

    #[error("the camera refused the RAF: {0}")]
    RafRejected(String),

    #[error("the camera is busy: {0}")]
    CameraBusy(String),

    #[error("settings blob too short: got {got} bytes, need {need}")]
    SettingsTooShort { got: usize, need: usize },

    #[error("settings blob header mismatch: size 0x{size:04X}, marker 0x{marker:04X}")]
    BadSettingsHeader { size: u16, marker: u16 },

    #[error("object info blob malformed: got {got} bytes, need at least {need}")]
    BadObjectInfo { got: usize, need: usize },

    #[error("converted list malformed: got {got} bytes, need at least {need}")]
    BadConvertedList { got: usize, need: usize },

    #[error("unsupported settings value {value} for {field}")]
    UnsupportedValue { field: &'static str, value: i64 },

    #[error("cell index {index} out of range: the profile holds {count} cells")]
    BadCellIndex { index: usize, count: usize },

    #[error("PTP command got {got} params; the command block holds at most 5")]
    TooManyParams { got: usize },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// True when the failure means the PTP conversation is desynced or
    /// the USB link is gone, i.e. the session is dead and the camera
    /// must be re-opened: a USB error, or a container that was
    /// truncated or of an unknown type mid-stream.
    pub fn is_transport(&self) -> bool {
        matches!(
            self,
            Error::Usb(_) | Error::TruncatedPacket | Error::UnknownContainer(_)
        )
    }
}
