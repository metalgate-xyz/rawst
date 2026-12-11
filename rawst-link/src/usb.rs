//! USB transport: PTP over USB bulk endpoints via `rusb`.

use std::time::Duration;

use crate::ptp::{Container, PtpPacket, Response, HEADER_LEN};
use crate::{Error, Result};

/// Base USB timeout for command/data exchange with the camera, in
/// milliseconds. Large transfers (RAF uploads, profile writes) use
/// [`UPLOAD_TIMEOUT_MS`] instead.
pub const USB_TIMEOUT_MS: u64 = 60_000;
/// Data-phase timeout for uploads and profile writes: a large RAF
/// transfer takes minutes on some bodies.
pub const UPLOAD_TIMEOUT_MS: u64 = 600_000;

/// Fujifilm vendor id. Individual camera models use various product ids;
/// opening scans all present Fujifilm devices for one exposing a PTP
/// interface.
pub const FUJIFILM_VID: u16 = 0x04CB;

const CLASS_PTP: u8 = 6;
const SUBCLASS_PTP: u8 = 1;

/// An open USB device handle with resolved PTP bulk endpoints.
pub struct UsbCamera {
    device: rusb::Device<rusb::GlobalContext>,
    handle: rusb::DeviceHandle<rusb::GlobalContext>,
    iface: u8,
    endpoint_in: u8,
    endpoint_out: u8,
    endpoint_int: Option<u8>,
    /// wMaxPacketSize of the bulk-out endpoint, from its descriptor.
    /// Bulk transfers must end with a short packet; this size decides
    /// when a transfer needs the final byte split off to provide one.
    out_max_packet: usize,
    /// USB product string, e.g. the camera model name.
    product: String,
    /// Response container consumed during read_data, handed out by the next
    /// read_response call.
    pending_response: Option<Response>,
}

impl UsbCamera {
    /// Open the first Fujifilm PTP device found.
    pub fn open_default() -> Result<Self> {
        Self::open_vid_pid(FUJIFILM_VID, 0)
    }

    /// Open by vendor/product id. `pid == 0` accepts any product id.
    pub fn open_vid_pid(vid: u16, pid: u16) -> Result<Self> {
        let devices = Self::list_vid_pid(vid, pid)?;
        let device = devices.into_iter().next().ok_or(Error::NoCamera)?;
        Self::open_device(device)
    }

    /// Enumerate USB devices matching the vendor/product id. `pid == 0`
    /// accepts any product id. The devices are returned unopened.
    pub fn list_vid_pid(vid: u16, pid: u16) -> Result<Vec<rusb::Device<rusb::GlobalContext>>> {
        let mut out = Vec::new();
        for device in rusb::DeviceList::new()?.iter() {
            let desc = match device.device_descriptor() {
                Ok(d) => d,
                Err(_) => continue,
            };
            if desc.vendor_id() != vid {
                continue;
            }
            if pid != 0 && desc.product_id() != pid {
                continue;
            }
            out.push(device);
        }
        Ok(out)
    }

    /// Claim the PTP interface of an already-enumerated device.
    pub fn open_device(device: rusb::Device<rusb::GlobalContext>) -> Result<Self> {
        let handle = device.open()?;
        let desc = device.device_descriptor()?;
        let config = device.config_descriptor(0)?;
        let mut found = None;
        'outer: for iface in config.interfaces() {
            for setting in iface.descriptors() {
                if setting.class_code() == CLASS_PTP
                    && setting.sub_class_code() == SUBCLASS_PTP
                {
                    let mut ep_in = None;
                    let mut ep_out = None;
                    let mut ep_int = None;
                    let mut ep_out_max: u16 = 0;
                    for ep in setting.endpoint_descriptors() {
                        match (ep.transfer_type(), ep.direction()) {
                            (rusb::TransferType::Bulk, rusb::Direction::In) => {
                                ep_in = Some(ep.address())
                            }
                            (rusb::TransferType::Bulk, rusb::Direction::Out) => {
                                ep_out = Some(ep.address());
                                ep_out_max = ep.max_packet_size();
                            }
                            (rusb::TransferType::Interrupt, rusb::Direction::In) => {
                                ep_int = Some(ep.address())
                            }
                            _ => {}
                        }
                    }
                    if let (Some(i), Some(o)) = (ep_in, ep_out) {
                        found = Some((iface.number(), i, o, ep_int, ep_out_max));
                        break 'outer;
                    }
                }
            }
        }
        let (iface, endpoint_in, endpoint_out, endpoint_int, ep_out_max) =
            found.ok_or(rusb::Error::NotSupported)?;
        if cfg!(not(target_os = "windows")) {
            let _ = handle.kernel_driver_active(iface).and_then(|a| {
                if a {
                    handle.detach_kernel_driver(iface)
                } else {
                    Ok(())
                }
            });
        }
        handle.claim_interface(iface)?;
        // A camera STALLs a bulk endpoint as ordinary error signaling
        // (Still Image class spec 7.2: the device halts the pipe to end a
        // data phase or refuse a request), and the halt lives in the
        // camera's hardware: it survives the offending process exiting,
        // and the next attach meets a pipe where every transfer fails
        // until the halt is cleared. Clear all endpoints before the first
        // transaction.
        let _ = handle.clear_halt(endpoint_in);
        let _ = handle.clear_halt(endpoint_out);
        if let Some(ep) = endpoint_int {
            let _ = handle.clear_halt(ep);
        }
        let product = handle
            .read_product_string_ascii(&desc)
            .unwrap_or_default();
        Ok(Self {
            device,
            handle,
            iface,
            endpoint_in,
            endpoint_out,
            endpoint_int,
            out_max_packet: ep_out_max.max(1) as usize,
            product,
            pending_response: None,
        })
    }

    /// USB product string of the opened device (camera model name).
    pub fn product_name(&self) -> &str {
        &self.product
    }

    pub fn vendor_id(&self) -> u16 {
        self.device
            .device_descriptor()
            .map(|d| d.vendor_id())
            .unwrap_or(0)
    }

    pub fn product_id(&self) -> u16 {
        self.device
            .device_descriptor()
            .map(|d| d.product_id())
            .unwrap_or(0)
    }

    /// Send a command container with no data phase.
    pub fn command_only(&mut self, code: u16, transaction: u32, params: &[u32]) -> Result<()> {
        let pkt = PtpPacket::command(code, transaction, params)?;
        self.write_all(&pkt.to_bytes(), Duration::from_millis(USB_TIMEOUT_MS))
    }

    /// Send the data phase toward the camera: exactly one data
    /// container whose header declares the full payload length. The
    /// camera reads that length and takes the whole stream; a second
    /// container header where the payload should continue is malformed
    /// input and the camera halts the bulk pipe (observed as a USB
    /// Pipe error about 1 MB into a RAF upload). `code` is the
    /// operation code of the transaction, per the spec.
    pub fn write_data(
        &mut self,
        code: u16,
        transaction: u32,
        data: &[u8],
        timeout: Duration,
    ) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let pkt = PtpPacket::data(code, transaction, data);
        self.write_all(&pkt.to_bytes(), timeout)
    }

    /// Read a full data phase. The phase ends when a non-data container
    /// arrives (which the caller consumes as the response) or when a data
    /// container is followed by one announcing the end. Cameras signal the
    /// end of the data phase by sending the response container next, so this
    /// reads containers until the response shows up and returns only data.
    pub fn read_data(&mut self, transaction: u32, timeout: Duration) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let bytes = self.read_packet(timeout)?;
            let pkt = PtpPacket::parse(&bytes)?;
            if pkt.transaction != transaction && pkt.typ != Container::RESPONSE {
                return Err(Error::TruncatedPacket);
            }
            match pkt.typ {
                Container::DATA => out.extend_from_slice(&pkt.data),
                Container::RESPONSE => {
                    // Park the response for the read_response call that
                    // follows in the transaction sequence.
                    self.pending_response = Some(Response {
                        code: pkt.code,
                        params: pkt.payload,
                    });
                    break;
                }
                _ => return Err(Error::TruncatedPacket),
            }
        }
        Ok(out)
    }

    /// Read a single PTP event container from the interrupt-in endpoint,
    /// if the device exposes one. `Ok(None)` means no packet arrived
    /// within the timeout; `Err(NoCamera)` is never returned, an absent
    /// endpoint behaves like a permanent timeout.
    pub fn read_event_packet(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let Some(ep) = self.endpoint_int else {
            return Ok(None);
        };
        let mut buf = [0u8; 64];
        match self.handle.read_interrupt(ep, &mut buf, timeout) {
            Ok(n) => Ok(Some(buf[..n].to_vec())),
            Err(rusb::Error::Timeout) => Ok(None),
            // A halted interrupt pipe never delivers an event; clear the
            // halt and report none, so event polling never blocks.
            Err(rusb::Error::Pipe) => {
                let _ = self.handle.clear_halt(ep);
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Read the response container for a transaction.
    pub fn read_response(&mut self, transaction: u32) -> Result<Response> {
        if let Some(r) = self.pending_response.take() {
            return Ok(r);
        }
        let bytes = self.read_packet(Duration::from_millis(USB_TIMEOUT_MS))?;
        let pkt = PtpPacket::parse(&bytes)?;
        if pkt.typ != Container::RESPONSE || pkt.transaction != transaction {
            return Err(Error::TruncatedPacket);
        }
        Ok(Response { code: pkt.code, params: pkt.payload })
    }

    fn write_all(&mut self, bytes: &[u8], timeout: Duration) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let (body, tail) = match short_packet_split(bytes.len(), self.out_max_packet) {
            Some(split) => (&bytes[..split], &bytes[split..]),
            None => (bytes, &[][..]),
        };
        let mut off = 0;
        while off < body.len() {
            let n = self.write_bulk_out(&body[off..], timeout)?;
            off += n;
        }
        if !tail.is_empty() {
            self.write_bulk_out(tail, timeout)?;
        }
        Ok(())
    }

    /// Bulk OUT with STALL recovery: on a pipe error clear the endpoint
    /// halt and retry the same transfer once. A second stall also clears
    /// the halt before surfacing, so the endpoint is left usable whether
    /// the recovery worked or not.
    fn write_bulk_out(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize> {
        match self.handle.write_bulk(self.endpoint_out, bytes, timeout) {
            Ok(n) => return Ok(n),
            Err(rusb::Error::Pipe) => {
                let _ = self.handle.clear_halt(self.endpoint_out);
            }
            Err(e) => return Err(e.into()),
        }
        match self.handle.write_bulk(self.endpoint_out, bytes, timeout) {
            Ok(n) => Ok(n),
            Err(e) => {
                if matches!(e, rusb::Error::Pipe) {
                    let _ = self.handle.clear_halt(self.endpoint_out);
                }
                Err(e.into())
            }
        }
    }

    /// Bulk IN with STALL recovery, mirroring [`UsbCamera::write_bulk_out`].
    fn read_bulk_in(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        match self.handle.read_bulk(self.endpoint_in, buf, timeout) {
            Ok(n) => return Ok(n),
            Err(rusb::Error::Pipe) => {
                let _ = self.handle.clear_halt(self.endpoint_in);
            }
            Err(e) => return Err(e.into()),
        }
        match self.handle.read_bulk(self.endpoint_in, buf, timeout) {
            Ok(n) => Ok(n),
            Err(e) => {
                if matches!(e, rusb::Error::Pipe) {
                    let _ = self.handle.clear_halt(self.endpoint_in);
                }
                Err(e.into())
            }
        }
    }

    fn read_packet(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        // Read the whole container: USB bulk reads deliver in endpoint-sized
        // packets, so accumulate until the buffer holds the container's
        // declared length. The first read always covers at least the 12-byte
        // container header on sane devices, but read defensively anyway.
        let mut buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 1024];
        let mut want = HEADER_LEN;
        loop {
            if buf.len() >= 4 && want == HEADER_LEN {
                want = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
            }
            if buf.len() >= want && want > 0 {
                break;
            }
            let n = self.read_bulk_in(&mut tmp, timeout)?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        Ok(buf)
    }
}

/// Byte offset at which a bulk-out transfer is split so its final packet
/// is short. USB 2.0 5.8.3 requires a bulk transfer to end with a packet
/// shorter than wMaxPacketSize, or with a zero-length packet; when the
/// payload length is an exact multiple of wMaxPacketSize the natural
/// packetization ends at a full-size packet with no delimiter, and a
/// receiver waiting for the short packet cannot tell the transfer
/// finished. Splitting the last byte into its own transfer leaves the wire
/// bytes unchanged and needs no backend-specific zero-length support.
fn short_packet_split(len: usize, max_packet: usize) -> Option<usize> {
    if len > 0 && max_packet > 0 && len.is_multiple_of(max_packet) {
        Some(len - 1)
    } else {
        None
    }
}

impl Drop for UsbCamera {
    fn drop(&mut self) {
        // Leave the endpoints un-halted for whatever opens the camera
        // next: this process, another one, or the OS-provided PTP stack.
        let _ = self.handle.clear_halt(self.endpoint_in);
        let _ = self.handle.clear_halt(self.endpoint_out);
        if let Some(ep) = self.endpoint_int {
            let _ = self.handle.clear_halt(ep);
        }
        let _ = self.handle.release_interface(self.iface);
        if cfg!(not(target_os = "windows")) {
            let _ = self.handle.kernel_driver_active(self.iface).and_then(|a| {
                if a {
                    self.handle.attach_kernel_driver(self.iface)
                } else {
                    Ok(())
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_multiple_is_split_for_a_short_final_packet() {
        assert_eq!(short_packet_split(512, 512), Some(511));
        assert_eq!(short_packet_split(512 * 3, 512), Some(512 * 3 - 1));
        // One byte at wMaxPacketSize 1 still ends short after the split.
        assert_eq!(short_packet_split(1, 1), Some(0));
    }

    #[test]
    fn other_lengths_need_no_split() {
        // A 12-byte container header plus the 0x275 settings blob is not
        // a packet multiple; the transfer is already delimited by its own
        // short final packet.
        assert_eq!(short_packet_split(12 + 0x275, 512), None);
        assert_eq!(short_packet_split(512 + 1, 512), None);
        assert_eq!(short_packet_split(0, 512), None);
    }

    #[test]
    fn data_container_declares_the_full_payload_length() {
        // The whole data phase travels as one container: its header must
        // announce the full payload size, so a payload beyond the 64 KB
        // u16 container limit still parses back with every byte present.
        let big = vec![0xABu8; 5_000_000];
        let pkt = PtpPacket::data(0x900D, 7, &big);
        let bytes = pkt.to_bytes();
        assert_eq!(bytes.len(), HEADER_LEN + big.len());
        let back = PtpPacket::parse(&bytes).unwrap();
        assert_eq!(back.length as usize, HEADER_LEN + big.len());
        assert_eq!(back.data.len(), big.len());
    }
}
