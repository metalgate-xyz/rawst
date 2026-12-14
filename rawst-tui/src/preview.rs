//! Preview pane: image state for the camera-preview rendering.

use std::sync::mpsc::{self, Receiver};

use image::DynamicImage;
use ratatui_image::{
    picker::Picker,
    thread::{ResizeRequest, ThreadProtocol},
};

/// Image state of the preview pane: the terminal-graphics picker plus
/// the stateful protocol the draw loop renders. Resizing and encoding
/// are offloaded to a worker thread through the channel returned by
/// [`PreviewPane::new`], as the crate's threaded protocol requires: one
/// worker thread drains resize requests and hands the finished protocol
/// back to the event loop.
pub struct PreviewPane {
    picker: Picker,
    pub protocol: ThreadProtocol,
}

impl PreviewPane {
    /// Probe the terminal for graphics capability and font size, then
    /// build the pane and the channel that feeds its resize worker.
    /// The probe queries the terminal and reads the reply from stdin, so
    /// call it after entering raw mode and before the event loop starts
    /// reading keys. A terminal that does not answer gets the
    /// unicode-halfblocks fallback.
    pub fn new() -> (Self, Receiver<ResizeRequest>) {
        let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
        let (tx, rx) = mpsc::channel();
        let protocol = ThreadProtocol::new(tx, None);
        (Self { picker, protocol }, rx)
    }

    /// Display a newly decoded preview image.
    pub fn set_image(&mut self, image: DynamicImage) {
        let proto = self.picker.new_resize_protocol(image);
        self.protocol.replace_protocol(proto);
    }
}

impl Default for PreviewPane {
    /// A non-probing pane: the halfblocks picker, no terminal query.
    /// For tests; the app itself uses [`PreviewPane::new`].
    fn default() -> Self {
        let (tx, _rx) = mpsc::channel();
        Self {
            picker: Picker::halfblocks(),
            protocol: ThreadProtocol::new(tx, None),
        }
    }
}
