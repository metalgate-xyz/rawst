//! Probe phases: each runs one step of the conversion flow against
//! live hardware and logs the camera's answers. A phase's failure is
//! logged and the run moves on where the next phase does not depend on
//! it.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rawst_link::ops;
use rawst_link::profile::{
    self, Profile, CELL_DYNAMIC_RANGE, CELL_EXPOSURE_BIAS, CELL_FILE_TYPE, CELL_IMAGE_QUALITY,
    CELL_MONO_WARM_COOL, CELL_NOISE_REDUCTION, CELL_PORTRAIT_ENHANCER,
};
use rawst_link::usb;
use rawst_link::Camera;

use crate::wire;

pub struct Probe {
    pub log: crate::log::ProbeLog,
    pub raf: Vec<u8>,
    /// As-shot profile read after the upload, for artifact dumps and the
    /// restore experiments.
    pub as_shot: Option<Profile>,
    /// Optional ConversionCaps.xml path; its row for the camera's
    /// condition code is printed when it matches.
    pub caps: Option<std::path::PathBuf>,
}

impl Probe {
    /// Phase 1: USB bus inventory.
    pub fn phase_usb(&mut self) -> Result<()> {
        for device in usb::UsbCamera::list_vid_pid(usb::FUJIFILM_VID, 0)? {
            let desc = device.device_descriptor()?;
            self.log.line(
                "usb",
                "device",
                &format!(
                    "bus={} port={} vid=0x{:04X} pid=0x{:04X}",
                    device.bus_number(),
                    device.port_number(),
                    desc.vendor_id(),
                    desc.product_id()
                ),
            );
            if let Ok(handle) = device.open() {
                let name = handle.read_product_string_ascii(&desc).unwrap_or_default();
                self.log.line("usb", "product_string", &name);
            }
        }
        Ok(())
    }

    /// Phase 2: OpenSession with no vendor handshake (the working flow
    /// has none), then log the camera's identity properties.
    pub fn phase_open(&mut self) -> Result<Camera> {
        let phase = "open";
        let mut cam =
            Camera::open_unchecked().context("no camera found; connect one and switch it on")?;
        self.log.line(phase, "opened_session", "1");

        for (tag, prop) in [
            ("iop_code", ops::PROP_IOP_CODE),
            ("tether_condition", ops::PROP_TETHER_CONDITION),
            ("tether_compat", PROP_TETHER_COMPAT),
        ] {
            match wire::prop_str(&mut cam, prop) {
                Ok((code, s)) => {
                    self.log
                        .line(phase, tag, &format!("resp=0x{code:04X} value='{s}'"));
                }
                Err(e) => self.log.error(phase, tag, &e),
            }
        }
        if let Some(path) = &self.caps {
            if let Ok((_, s)) = wire::prop_str(&mut cam, ops::PROP_TETHER_CONDITION) {
                match crate::caps::lookup(path, &s) {
                    Ok(row) => self.log.line(phase, "caps_row", &row),
                    Err(e) => self.log.error(phase, "caps_lookup_error", &e),
                }
            }
        }
        let (code, mode) = wire::prop_u16(&mut cam, ops::PROP_CAMERA_MODE)?;
        self.log.line(
            phase,
            "camera_mode_u16",
            &format!("resp=0x{code:04X} value=0x{mode:04X}"),
        );
        let info = cam.device_info()?;
        let vendor: Vec<String> = info
            .operations_supported
            .iter()
            .map(|o| format!("0x{o:04X}"))
            .collect();
        self.log
            .line(phase, "operations_supported", &vendor.join(" "));
        Ok(cam)
    }

    /// Phase 2b: diagnostic SDK-count write the working flow never sends
    /// (findings question: does the camera still answer 0x200A).
    pub fn phase_sdk_count(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "sdk_count";
        let code = cam.probe_sdk_count(1)?;
        self.log.hex(phase, "set_d040_one_resp", code.into());
        Ok(())
    }

    /// Phase 3: delete leftover converted objects from earlier sessions,
    /// logging the object handles before and after.
    pub fn phase_clean(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "clean";
        self.dump_handles(phase, "before", cam)?;
        let deleted = cam.clear_leftover_outputs()?;
        for handle in &deleted {
            self.log.hex(phase, "deleted", (*handle).into());
        }
        self.dump_handles(phase, "after", cam)?;
        Ok(())
    }

    /// Phase 4: upload the RAF (vendor ops 0x900C/0x900D), then read and
    /// log the as-shot profile.
    pub fn phase_upload(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "upload";
        let t = Instant::now();
        cam.upload_raf(&self.raf)?;
        self.log.timed(phase, "upload", t.elapsed().as_millis());
        let profile = cam.read_profile()?;
        self.log_profile(phase, "as_shot", &profile);
        self.as_shot = Some(profile);
        Ok(())
    }

    /// Phase 5: profile ground truth. Dumps the parsed cells and the
    /// 629-byte host-write form the library produces from the camera's
    /// own read.
    pub fn phase_blob(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "blob";
        let profile = cam.read_profile()?;
        self.log_profile(phase, "as_shot", &profile);
        let host_form = profile.to_host_write_form();
        self.log.hex(phase, "host_form_len", host_form.len() as u64);
        self.log
            .artifact(phase, "host_write_form", &host_form, "bin");
        self.log.line(
            phase,
            "num_params",
            &format!(
                "{}",
                u16::from_le_bytes(host_form[0..2].try_into().unwrap())
            ),
        );
        self.log
            .line(phase, "iop_code", &format!("'{}'", profile.iop_code()));
        self.log
            .line(phase, "cell_count", &format!("{}", profile.cell_count()));
        self.as_shot = Some(profile);
        Ok(())
    }

    /// Phase 6: full preview flow: patch nothing (as-shot settings),
    /// trigger a reduced render, wait on the handle list, download the
    /// thumbnail, delete the output.
    pub fn phase_preview(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "preview";
        let t = Instant::now();
        cam.trigger_conversion(false)?;
        self.log.timed(phase, "trigger", t.elapsed().as_millis());
        let t = Instant::now();
        let handle = cam
            .wait_for_result(Duration::from_secs(30))?
            .context("preview conversion did not finish")?;
        self.log.timed(phase, "wait_ready", t.elapsed().as_millis());
        self.log.hex(phase, "converted_handle", handle.into());
        let t = Instant::now();
        let preview = cam.get_thumb(handle)?;
        self.log.timed(phase, "get_thumb", t.elapsed().as_millis());
        self.log.hex(phase, "preview_len", preview.len() as u64);
        self.log.dump(phase, "preview_head", &preview, 32);
        self.log.artifact(phase, "preview", &preview, "bin");
        let code = wire::delete_object_raw(cam, handle)?;
        self.log.hex(phase, "delete_resp", code.into());
        Ok(())
    }

    /// Phase 7/8/9: full conversion with a patched file type and
    /// image quality, exercising the profile write path.
    /// `format` selects the output container.
    pub fn phase_convert(
        &mut self,
        cam: &mut Camera,
        format: rawst_link::settings::OutputFormat,
    ) -> Result<()> {
        let phase = format!("convert_{}", format.extension());
        let t = Instant::now();
        cam.upload_raf(&self.raf)?;
        self.log.timed(&phase, "upload", t.elapsed().as_millis());
        let mut profile = cam.read_profile()?;
        let base = profile::read_settings(&profile);
        let mut view = base;
        view.file_type = format;
        self.log
            .line(&phase, "patched_file_type", &format!("{:?}", format));

        let t = Instant::now();
        profile::apply_settings(&mut profile, &view, &base, cam.product_name())?;
        cam.write_profile(&profile)?;
        self.log
            .timed(&phase, "write_profile", t.elapsed().as_millis());

        let t = Instant::now();
        cam.trigger_conversion(true)?;
        self.log.timed(&phase, "trigger", t.elapsed().as_millis());
        let t = Instant::now();
        let handle = cam
            .wait_for_result(Duration::from_secs(60))?
            .with_context(|| format!("{:?} conversion did not finish", format))?;
        self.log
            .timed(&phase, "conversion_time", t.elapsed().as_millis());
        self.log.hex(&phase, "converted_handle", handle.into());

        let info = cam.object_info(handle)?;
        self.log
            .hex(&phase, "ptp_object_format", info.object_format.into());
        self.log.hex(&phase, "object_size", info.object_size.into());

        let t = Instant::now();
        let data = cam.get_object(handle)?;
        self.log.timed(&phase, "getobject", t.elapsed().as_millis());
        self.log.dump(&phase, "converted_head", &data, 32);
        self.log
            .artifact(&phase, "converted", &data, format.extension());

        let code = wire::delete_object_raw(cam, handle)?;
        self.log.hex(&phase, "delete_resp", code.into());
        Ok(())
    }

    /// Phase 10: close and reopen the session; a converted object must
    /// not survive the full read (leftover assertion).
    pub fn phase_reopen(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "reopen";
        cam.close_session()?;
        self.log.line(phase, "closed", "session=0");
        cam.start_session(1)?;
        self.log.line(phase, "reopened", "session=1");
        self.dump_handles(phase, "after_reopen", cam)?;
        Ok(())
    }

    /// Phase 11: sentinel read-back. Writes one distinctive value at a
    /// time into each cell whose read-back behavior on this body is
    /// unknown (mono warm-cool, PortraitEnhancer, ExposureBias),
    /// reads the profile back, and logs whether the camera kept,
    /// changed, or zeroed the value.
    /// Plain property I/O: no conversion is triggered. The as-shot
    /// profile is restored at the end. One value per attempt,
    /// safest first: benign values before risky ones.
    pub fn phase_sentinel(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "sentinel";
        let as_shot = cam.read_profile()?;
        self.log_profile(phase, "as_shot_before", &as_shot);

        // Exposure values sit on the wire's 1/3-EV grid: only multiples
        // of 100/3 milli-EV are legal. +333 is one 1/3-stop, +1000 one
        // full stop, both inside the X-T5's advertised -2..+3 EV range.
        let probes: [(&str, usize, Vec<i32>); 3] = [
            ("mono_warm_cool", CELL_MONO_WARM_COOL, vec![10, 20]),
            ("portrait_enhancer", CELL_PORTRAIT_ENHANCER, vec![1]),
            ("exposure_bias", CELL_EXPOSURE_BIAS, vec![333, 1000]),
        ];

        for (name, cell, values) in probes {
            for value in values {
                let mut profile = as_shot.clone();
                if profile.set_cell(cell, value).is_err() {
                    self.log.line(
                        phase,
                        &format!("{name}_{value}_skipped"),
                        "cell not present in this body's profile",
                    );
                    continue;
                }
                cam.write_profile(&profile)?;
                let back = cam.read_profile()?;
                let read = back.cell(cell);
                self.log.line(
                    phase,
                    &format!("{name}_{value}"),
                    &match read {
                        Some(v) if v == value => {
                            format!("kept ({v})")
                        }
                        Some(v) => format!("camera answered with {v}"),
                        None => "cell absent after write".to_string(),
                    },
                );
                // Restore the as-shot profile before the next attempt
                // so a rejected value never lingers.
                cam.write_profile(&as_shot)?;
            }
        }
        let restored = cam.read_profile()?;
        self.log_profile(phase, "restored", &restored);
        Ok(())
    }

    /// Phase 12: exposure-cell grid probe. For each candidate value:
    /// write the cell through a full profile write (as the application
    /// does), read the profile back and log whether the camera kept or
    /// snapped the value, trigger a reduced conversion, and save the
    /// rendered thumbnail as an artifact. After each attempt restore
    /// the as-shot profile. The rendered artifacts answer what the
    /// echo alone cannot: whether an off-grid value is ignored,
    /// snapped, or rendered literally.
    pub fn phase_exposure_grid(&mut self, cam: &mut Camera) -> Result<()> {
        let phase = "exposure_grid";
        let as_shot = cam.read_profile()?;
        self.log_profile(phase, "as_shot_before", &as_shot);

        // Known-good values first (they verify the phase works), then
        // the unknowns: 667 is the other 1/3-grid point candidates use,
        // 500 and 1500 are multiples of 100 off the 1/3 grid, -333
        // tests the negative range.
        const CANDIDATES: [i32; 7] = [0, 333, 1000, 667, 500, 1500, -333];

        for value in CANDIDATES {
            let mut profile = as_shot.clone();
            profile.set_cell(CELL_EXPOSURE_BIAS, value)?;
            cam.write_profile(&profile)?;

            let back = cam.read_profile()?;
            let read = back.cell(CELL_EXPOSURE_BIAS);
            self.log.line(
                phase,
                &format!("echo_{value}"),
                &match read {
                    Some(v) if v == value => "kept".to_string(),
                    Some(v) => format!("snapped_to_{v}"),
                    None => "cell_absent".to_string(),
                },
            );

            cam.trigger_conversion(false)?;
            let handle = cam
                .wait_for_result(Duration::from_secs(30))?
                .with_context(|| format!("no conversion result for exposure {value}"))?;
            let thumb = cam.get_thumb(handle)?;
            self.log
                .artifact(phase, &format!("render_{value}"), &thumb, "bin");
            wire::delete_object_raw(cam, handle)?;

            cam.write_profile(&as_shot)?;
        }

        let restored = cam.read_profile()?;
        self.log_profile(phase, "restored", &restored);
        Ok(())
    }

    fn dump_handles(&mut self, phase: &str, tag: &str, cam: &mut Camera) -> Result<()> {
        let handles = cam.object_handles()?;
        self.log
            .line(phase, &format!("handles_{tag}"), &format!("{handles:?}"));
        Ok(())
    }

    fn log_profile(&mut self, phase: &str, tag: &str, profile: &Profile) {
        self.log.hex(
            phase,
            &format!("{tag}_len"),
            profile.as_bytes().len() as u64,
        );
        self.log
            .artifact(phase, &format!("{tag}_blob"), profile.as_bytes(), "bin");
        for (name, value) in [
            ("file_type", profile.cell(CELL_FILE_TYPE)),
            ("image_quality", profile.cell(CELL_IMAGE_QUALITY)),
            ("dynamic_range", profile.cell(CELL_DYNAMIC_RANGE)),
            ("noise_reduction", profile.cell(CELL_NOISE_REDUCTION)),
        ] {
            self.log.line(
                phase,
                &format!("{tag}_{name}"),
                &match value {
                    Some(v) => format!("{v} (0x{v:X})"),
                    None => "absent".to_string(),
                },
            );
        }
    }
}

/// Fujifilm device property: tether RAW compatibility code (string).
pub const PROP_TETHER_COMPAT: u16 = 0xD187;
