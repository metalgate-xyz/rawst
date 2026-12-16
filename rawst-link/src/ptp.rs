//! PTP packet (container) encoding and decoding.

use crate::Error;

/// PTP container as sent on the wire (USB bulk).
#[derive(Debug, Clone)]
pub struct PtpPacket {
    pub length: u32,
    pub typ: u16,
    pub code: u16,
    pub transaction: u32,
    pub payload: Vec<u32>,
    pub data: Vec<u8>,
}

/// Container type markers for the three container kinds.
#[allow(non_snake_case)]
pub mod Container {
    pub const COMMAND: u16 = 1;
    pub const DATA: u16 = 2;
    pub const RESPONSE: u16 = 3;
}

pub const HEADER_LEN: usize = 12;
/// Command container carries up to 5 parameters.
pub const MAX_PARAMS: usize = 5;

impl PtpPacket {
    /// Build a command container. The PTP command block carries at
    /// most [`MAX_PARAMS`] parameters; more is rejected with an error
    /// rather than a malformed container.
    pub fn command(code: u16, transaction: u32, params: &[u32]) -> Result<Self, Error> {
        if params.len() > MAX_PARAMS {
            return Err(Error::TooManyParams { got: params.len() });
        }
        Ok(Self {
            length: (HEADER_LEN + 4 * params.len()) as u32,
            typ: Container::COMMAND,
            code,
            transaction,
            payload: params.to_vec(),
            data: Vec::new(),
        })
    }

    pub fn data(code: u16, transaction: u32, bytes: &[u8]) -> Self {
        Self {
            length: (HEADER_LEN + bytes.len()) as u32,
            typ: Container::DATA,
            // PIMA 15740 Annex D: "The Data Block will use the
            // OperationCode from the Command Block." A zero here is a
            // malformed container for cameras that parse the field.
            code,
            transaction,
            payload: Vec::new(),
            data: bytes.to_vec(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.length as usize);
        out.extend_from_slice(&self.length.to_le_bytes());
        out.extend_from_slice(&self.typ.to_le_bytes());
        out.extend_from_slice(&self.code.to_le_bytes());
        out.extend_from_slice(&self.transaction.to_le_bytes());
        for p in &self.payload {
            out.extend_from_slice(&p.to_le_bytes());
        }
        out.extend_from_slice(&self.data);
        out
    }

    /// Parse a container from the wire. Returns the packet including any
    /// attached data-phase bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_LEN {
            return Err(Error::TruncatedPacket);
        }
        let length = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let typ = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
        let code = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
        let transaction = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        if (length as usize) < HEADER_LEN || (length as usize) > bytes.len() {
            return Err(Error::TruncatedPacket);
        }
        let body = &bytes[HEADER_LEN..length as usize];
        let (payload, data) = match typ {
            Container::COMMAND | Container::RESPONSE => {
                let n = body.len() / 4;
                let params: Vec<u32> = (0..n)
                    .map(|i| u32::from_le_bytes(body[i * 4..i * 4 + 4].try_into().unwrap()))
                    .collect();
                (params, Vec::new())
            }
            Container::DATA => (Vec::new(), body.to_vec()),
            _ => return Err(Error::UnknownContainer(typ)),
        };
        Ok(Self {
            length,
            typ,
            code,
            transaction,
            payload,
            data,
        })
    }
}

/// A parsed response container.
#[derive(Debug, Clone)]
pub struct Response {
    pub code: u16,
    pub params: Vec<u32>,
}

/// Decode a PTP string: u8 character count (including the null terminator,
/// 0 means empty string) followed by UTF-16LE code units. Returns the
/// UTF-8 text without the terminator.
pub fn parse_ptp_string(bytes: &[u8]) -> Result<String, Error> {
    if bytes.is_empty() {
        return Err(Error::TruncatedPacket);
    }
    let count = bytes[0] as usize;
    if count == 0 {
        return Ok(String::new());
    }
    let units = count - 1;
    if bytes.len() < 1 + units * 2 {
        return Err(Error::TruncatedPacket);
    }
    let mut text = String::with_capacity(units);
    for chunk in bytes[1..1 + units * 2].chunks(2) {
        let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if unit == 0 {
            break;
        }
        text.push(char::from_u32(unit as u32).unwrap_or('\u{FFFD}'));
    }
    Ok(text)
}

/// Encode a string as a PTP string (u8 char count incl. terminator,
/// then UTF-16LE code units including the null terminator).
pub fn encode_ptp_string(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = Vec::with_capacity(2 + units.len() * 2);
    out.push((units.len() + 1) as u8);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// The parts of a PTP DeviceInfo dataset the handshake needs.
#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub operations_supported: Vec<u16>,
}

impl DeviceInfo {
    /// Parse a DeviceInfo data phase (ISO 15740 layout). Only
    /// operations_supported is extracted; the fixed fields and other
    /// arrays are skipped according to their declared lengths.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 6 {
            return Err(Error::TruncatedPacket);
        }
        let mut cur = bytes;
        // StandardVersion (u16), VendorExtensionID (u32): skip fixed part.
        if cur.len() < 6 {
            return Err(Error::TruncatedPacket);
        }
        cur = &cur[6..];
        // VendorExtensionVersion (u16).
        if cur.len() < 2 {
            return Err(Error::TruncatedPacket);
        }
        cur = &cur[2..];
        // VendorExtensionDesc string.
        cur = skip_ptp_string(cur)?;
        // FunctionalMode (u16).
        if cur.len() < 2 {
            return Err(Error::TruncatedPacket);
        }
        cur = &cur[2..];
        // OperationsSupported: u16 count + entries.
        let (ops, rest) = parse_u16_array(cur)?;
        let _ = rest;
        Ok(Self {
            operations_supported: ops,
        })
    }
}

fn skip_ptp_string(mut cur: &[u8]) -> Result<&[u8], Error> {
    if cur.is_empty() {
        return Err(Error::TruncatedPacket);
    }
    let count = cur[0] as usize;
    let len = 1 + count * 2;
    if cur.len() < len {
        return Err(Error::TruncatedPacket);
    }
    cur = &cur[len..];
    Ok(cur)
}

fn parse_u16_array(mut cur: &[u8]) -> Result<(Vec<u16>, &[u8]), Error> {
    if cur.len() < 2 {
        return Err(Error::TruncatedPacket);
    }
    let count = u16::from_le_bytes([cur[0], cur[1]]) as usize;
    cur = &cur[2..];
    if cur.len() < count * 2 {
        return Err(Error::TruncatedPacket);
    }
    let items = (0..count)
        .map(|i| u16::from_le_bytes([cur[i * 2], cur[i * 2 + 1]]))
        .collect();
    cur = &cur[count * 2..];
    Ok((items, cur))
}

/// Remove every space, as the original app does on the capability strings:
/// it repeatedly finds the next space anywhere in the string, erases it,
/// and restarts the scan until none remain. The wire values are
/// space-free, so this coincides with a trailing trim in practice, but the
/// erase-all behavior is what the app implements.
pub fn trim_spaces(s: &str) -> String {
    s.replace(' ', "")
}

/// Object information for the RAW upload: the dataset sent with vendor
/// op 0x900C. A standard PTP ObjectInfo with only three nonzero
/// regions: the object format code 0xF802, the RAW byte size, and the
/// fixed upload filename "FUP_FILE.dat" as a PTP string at +0x34.
#[derive(Debug, Clone)]
pub struct ObjectInfo {
    /// Storage id; the upload always announces 0.
    pub storage_id: u32,
    pub object_format: u16,
    pub filename: String,
    /// Byte size of the announced object (ObjectCompressedSize).
    pub object_size: u32,
}

/// Wire size of the object-info blob sent with the upload.
pub const OBJECT_INFO_LEN: usize = 0x72;
/// Object format code for a Fujifilm RAW (RAF) upload.
pub const OBJECT_FORMAT_RAF: u16 = 0xF802;
/// Fixed filename the camera expects the uploaded RAW under.
pub const UPLOAD_NAME: &str = "FUP_FILE.dat";

impl ObjectInfo {
    pub fn for_raw(size: u32) -> Self {
        Self {
            storage_id: 0,
            object_format: OBJECT_FORMAT_RAF,
            filename: UPLOAD_NAME.to_string(),
            object_size: size,
        }
    }

    /// Encode the 0x72-byte vendor blob sent with SendObjectInfo.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; OBJECT_INFO_LEN];
        b[0..4].copy_from_slice(&self.storage_id.to_le_bytes());
        b[4..6].copy_from_slice(&self.object_format.to_le_bytes());
        b[8..12].copy_from_slice(&self.object_size.to_le_bytes());
        let name = crate::ptp::encode_ptp_string(&self.filename);
        let cap = OBJECT_INFO_LEN - 0x34;
        let n = name.len().min(cap);
        b[0x34..0x34 + n].copy_from_slice(&name[..n]);
        b
    }

    /// Parse a standard PTP ObjectInfo dataset (from GetObjectInfo
    /// 0x1008): a fixed 52-byte head, then the filename PTP string.
    pub fn parse_standard(bytes: &[u8]) -> Result<Self, crate::Error> {
        const FIXED: usize = 52;
        if bytes.len() < FIXED {
            return Err(crate::Error::BadObjectInfo {
                got: bytes.len(),
                need: FIXED,
            });
        }
        let storage_id = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let object_format = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
        let object_size = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let filename = crate::ptp::parse_ptp_string(&bytes[FIXED..]).unwrap_or_default();
        Ok(Self {
            storage_id,
            object_format,
            filename,
            object_size,
        })
    }
}

/// List entry code that marks a converted image object.
pub const CONVERTED_ENTRY_CODE: u16 = 0xD20E;

/// Parse the converted-object list: a u16 entry count at +0, then
/// entries of u16 code + u32 value from +2 (stride 6). Entries with
/// code 0xD20E are conversion events; the value is the new object's
/// handle.
pub fn parse_converted_list(bytes: &[u8]) -> Result<Vec<u32>, crate::Error> {
    if bytes.len() < 2 {
        return Err(crate::Error::BadConvertedList {
            got: bytes.len(),
            need: 2,
        });
    }
    let count = u16::from_le_bytes(bytes[0..2].try_into().unwrap()) as usize;
    let mut handles = Vec::with_capacity(count.min(64));
    let mut off = 2;
    for _ in 0..count {
        if off + 6 > bytes.len() {
            return Err(crate::Error::BadConvertedList {
                got: bytes.len(),
                need: off + 6,
            });
        }
        let code = u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap());
        let value = u32::from_le_bytes(bytes[off + 2..off + 6].try_into().unwrap());
        if code == CONVERTED_ENTRY_CODE {
            handles.push(value);
        }
        off += 6;
    }
    Ok(handles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_info_blob_shape() {
        let info = ObjectInfo::for_raw(0x12345678);
        let bytes = info.to_bytes();
        assert_eq!(bytes.len(), OBJECT_INFO_LEN);
        assert_eq!(
            u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            OBJECT_FORMAT_RAF
        );
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            0x12345678
        );
        assert_eq!(bytes[0x34], 13);
        let back = ObjectInfo::parse_standard(&bytes).unwrap();
        assert_eq!(back.object_format, OBJECT_FORMAT_RAF);
        assert_eq!(back.object_size, 0x12345678);
        assert_eq!(back.filename, "FUP_FILE.dat");
    }
    #[test]
    fn object_info_is_zero_outside_three_regions() {
        let bytes = ObjectInfo::for_raw(0x1234).to_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            let in_storage = i < 4;
            let in_format = (4..6).contains(&i);
            let in_size = (8..12).contains(&i);
            let in_name = (0x34..0x34 + 27).contains(&i);
            if !in_storage && !in_format && !in_size && !in_name {
                assert_eq!(b, 0, "byte {i:#x} should be zero, got {b:#x}");
            }
        }
    }
    #[test]
    fn standard_object_info_parsed() {
        let mut b = Vec::new();
        b.extend_from_slice(&0x00010001u32.to_le_bytes()); // storage id
        b.extend_from_slice(&0x3000u16.to_le_bytes()); // object format
        b.extend_from_slice(&0u16.to_le_bytes()); // protection
        b.extend_from_slice(&12345u32.to_le_bytes()); // compressed size
        b.extend_from_slice(&[0u8; 40]); // remaining fixed fields
        b.extend(crate::ptp::encode_ptp_string("DSCF0001.JPG"));
        let info = ObjectInfo::parse_standard(&b).unwrap();
        assert_eq!(info.storage_id, 0x00010001);
        assert_eq!(info.object_format, 0x3000);
        assert_eq!(info.object_size, 12345);
        assert_eq!(info.filename, "DSCF0001.JPG");
    }
    #[test]
    fn converted_list_parses_events() {
        let raw = fixture_list();
        let handles = parse_converted_list(&raw).unwrap();
        assert_eq!(handles, vec![2]);
    }
    fn fixture_list() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&1u16.to_le_bytes()); // one entry
        b.extend_from_slice(&0xD20Eu16.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b
    }

    #[test]
    fn command_container_round_trip() {
        let pkt = PtpPacket::command(0x1002, 7, &[1, 2, 3]).unwrap();
        let bytes = pkt.to_bytes();
        let back = PtpPacket::parse(&bytes).unwrap();
        assert_eq!(back.typ, Container::COMMAND);
        assert_eq!(back.code, 0x1002);
        assert_eq!(back.transaction, 7);
        assert_eq!(back.payload, vec![1, 2, 3]);
        assert_eq!(back.length as usize, bytes.len());
    }

    #[test]
    fn data_container_round_trip() {
        let pkt = PtpPacket::data(0x1016, 9, b"rawbytes");
        let bytes = pkt.to_bytes();
        let back = PtpPacket::parse(&bytes).unwrap();
        assert_eq!(back.typ, Container::DATA);
        assert_eq!(back.code, 0x1016);
        assert_eq!(back.data, b"rawbytes".to_vec());
    }

    #[test]
    fn data_container_carries_the_operation_code() {
        // PIMA 15740 Annex D: the data block repeats the operation code
        // from the command block. Zero is a malformed value here.
        let pkt = PtpPacket::data(0x900D, 3, b"x");
        let bytes = pkt.to_bytes();
        let code = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
        assert_eq!(code, 0x900D);
        assert_ne!(code, 0);
    }

    #[test]
    fn more_than_five_params_is_rejected() {
        let six: Vec<u32> = (0..6).collect();
        assert!(matches!(
            PtpPacket::command(1, 1, &six),
            Err(Error::TooManyParams { got: 6 })
        ));
    }

    #[test]
    fn truncated_header_rejected() {
        assert!(matches!(
            PtpPacket::parse(&[0u8; 8]),
            Err(Error::TruncatedPacket)
        ));
    }

    #[test]
    fn unknown_container_rejected() {
        let mut bytes = PtpPacket::data(0x1016, 1, b"x").to_bytes();
        bytes[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert!(matches!(
            PtpPacket::parse(&bytes),
            Err(Error::UnknownContainer(99))
        ));
    }

    #[test]
    fn ptp_string_round_trip() {
        let enc = encode_ptp_string("GFX50R");
        assert_eq!(parse_ptp_string(&enc).unwrap(), "GFX50R");
    }

    #[test]
    fn ptp_string_empty_is_zero_count() {
        assert_eq!(parse_ptp_string(&[0]).unwrap(), "");
        assert_eq!(encode_ptp_string("").len(), 3);
    }

    #[test]
    fn ptp_string_stops_at_terminator() {
        // Count says 4 chars but data ends early with a null unit.
        let bytes = [3u8, b'A', 0, 0, 0];
        assert_eq!(parse_ptp_string(&bytes).unwrap(), "A");
    }

    #[test]
    fn device_info_operations_parsed() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&100u16.to_le_bytes()); // StandardVersion
        bytes.extend_from_slice(&6u32.to_le_bytes()); // VendorExtensionID
        bytes.extend_from_slice(&0u16.to_le_bytes()); // VendorExtensionVersion
        bytes.push(0); // no vendor extension desc
        bytes.extend_from_slice(&0u16.to_le_bytes()); // FunctionalMode
        bytes.extend_from_slice(&2u16.to_le_bytes()); // 2 operations
        bytes.extend_from_slice(&0x1002u16.to_le_bytes());
        bytes.extend_from_slice(&0x100Eu16.to_le_bytes());
        let info = DeviceInfo::parse(&bytes).unwrap();
        assert_eq!(info.operations_supported, vec![0x1002, 0x100E]);
    }

    #[test]
    fn trim_spaces_matches_app() {
        assert_eq!(trim_spaces("X-T5    "), "X-T5");
        assert_eq!(trim_spaces("A B C"), "ABC");
    }
}
