//! rawst-probe: wire-evidence probe for the Fujifilm X RAW Studio
//! camera protocol. Runs each phase against live hardware, logging
//! everything the open reverse-engineering questions need.

mod caps;
mod log;
mod phases;
mod wire;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Parser;
use rawst_link::settings::OutputFormat;

/// Phases, in run order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PhaseId {
    Usb,
    Open,
    SdkCount,
    Clean,
    Upload,
    Blob,
    Preview,
    ConvertJpeg,
    ConvertTiff,
    ConvertTiff16,
    Reopen,
    Sentinel,
    ExposureGrid,
}

impl PhaseId {
    const ALL: [PhaseId; 13] = [
        PhaseId::Usb,
        PhaseId::Open,
        PhaseId::SdkCount,
        PhaseId::Clean,
        PhaseId::Upload,
        PhaseId::Blob,
        PhaseId::Preview,
        PhaseId::ConvertJpeg,
        PhaseId::ConvertTiff,
        PhaseId::ConvertTiff16,
        PhaseId::Reopen,
        PhaseId::Sentinel,
        PhaseId::ExposureGrid,
    ];
    fn name(self) -> &'static str {
        match self {
            PhaseId::Usb => "usb",
            PhaseId::Open => "open",
            PhaseId::SdkCount => "sdk-count",
            PhaseId::Clean => "clean",
            PhaseId::Upload => "upload",
            PhaseId::Blob => "blob",
            PhaseId::Preview => "preview",
            PhaseId::ConvertJpeg => "convert-jpeg",
            PhaseId::ConvertTiff => "convert-tiff",
            PhaseId::ConvertTiff16 => "convert-tiff16",
            PhaseId::Reopen => "reopen",
            PhaseId::Sentinel => "sentinel",
            PhaseId::ExposureGrid => "exposure-grid",
        }
    }
    fn output_format(self) -> OutputFormat {
        match self {
            PhaseId::ConvertJpeg => OutputFormat::Jpeg,
            PhaseId::ConvertTiff => OutputFormat::Tiff8Bit,
            PhaseId::ConvertTiff16 => OutputFormat::Tiff16Bit,
            _ => unreachable!("non-convert phase"),
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    about = "Probe the Fujifilm tether-RAW protocol; requires a switched-on connected camera"
)]
struct Args {
    /// Path to the RAF file to upload and convert.
    #[arg(short, long)]
    raf: PathBuf,

    /// Output directory for the log and artifacts.
    #[arg(short, long, default_value = "probe-out")]
    out: PathBuf,

    /// Comma-separated subset of phases to run (default: all).
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,

    /// Comma-separated phases to skip.
    #[arg(long, value_delimiter = ',')]
    skip: Vec<String>,

    /// Path to a ConversionCaps.xml (from XRFC.DAT) whose PropertyGroup
    /// row for the connected camera is printed when known.
    #[arg(long)]
    caps: Option<PathBuf>,
}

fn parse_selection(args: &Args) -> Result<Vec<PhaseId>> {
    let mut phases: Vec<PhaseId> = PhaseId::ALL.to_vec();
    if !args.only.is_empty() {
        phases = PhaseId::ALL
            .iter()
            .filter(|p| args.only.iter().any(|n| n == p.name()))
            .copied()
            .collect();
    }
    phases.retain(|p| !args.skip.iter().any(|n| n == p.name()));
    for name in args.only.iter().chain(args.skip.iter()) {
        if !PhaseId::ALL.iter().any(|p| p.name() == name) {
            anyhow::bail!("unknown phase '{name}'");
        }
    }
    if phases.is_empty() {
        anyhow::bail!("phase selection is empty");
    }
    Ok(phases)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let selection = parse_selection(&args)?;
    let raf =
        std::fs::read(&args.raf).with_context(|| format!("reading {}", args.raf.display()))?;
    println!("RAF: {} ({} bytes)", args.raf.display(), raf.len());
    println!(
        "Phases: {:?}",
        selection.iter().map(|p| p.name()).collect::<Vec<_>>()
    );
    println!("NOTE: hardware run; connect the camera switched on.");

    let logger = log::ProbeLog::new(&args.out, Some(&args.raf))?;
    let mut probe = phases::Probe {
        log: logger,
        raf,
        as_shot: None,
        caps: args.caps.clone(),
    };
    let mut camera: Option<rawst_link::Camera> = None;
    let overall = Instant::now();
    let mut failed: Vec<(&str, anyhow::Error)> = Vec::new();

    for phase in selection.iter().copied() {
        let name = phase.name();
        probe.log.line("run", "phase_begin", name);
        let started = Instant::now();
        let outcome = run_phase(&mut probe, phase, &mut camera);
        probe
            .log
            .timed("run", "phase_done", started.elapsed().as_millis());
        match outcome {
            Ok(()) => {
                probe.log.line("run", "phase_result", "ok");
            }
            Err(e) => {
                probe.log.line("run", "phase_result", "failed");
                probe.log.error("run", "phase_error", &e);
                let transport = is_transport_failure(&e);
                failed.push((name, e));
                // A transport failure means the USB pipe is halted or
                // the PTP conversation desynced: the camera stopped
                // answering. Later phases each burn their full timeout
                // against a dead device, and a camera in that state
                // does not recover on retry, so stop the run instead.
                if transport {
                    probe
                        .log
                        .line("run", "phase_abort", "camera_stopped_answering");
                    break;
                }
            }
        }
        // Later phases all operate the camera; without one there is
        // nothing more to observe.
        if camera.is_none() && needs_camera(&phase) {
            let remaining = selection.iter().any(|p| p != &phase);
            if remaining {
                probe.log.line("run", "phase_abort", "no_camera");
            }
            break;
        }
    }

    probe
        .log
        .timed("run", "total", overall.elapsed().as_millis());
    if failed.is_empty() {
        println!("All phases completed. Artifacts in {}", args.out.display());
        Ok(())
    } else {
        for (name, e) in &failed {
            println!("phase {name} failed: {e:#}");
        }
        std::process::exit(1);
    }
}

fn needs_camera(phase: &PhaseId) -> bool {
    !matches!(phase, PhaseId::Usb)
}

/// True when the error chain contains a transport failure, i.e. the
/// camera stopped answering over USB.
fn is_transport_failure(e: &anyhow::Error) -> bool {
    let mut source: Option<&dyn std::error::Error> = Some(e.as_ref());
    while let Some(err) = source {
        if let Some(lib_err) = err.downcast_ref::<rawst_link::Error>() {
            if lib_err.is_transport() {
                return true;
            }
        }
        source = err.source();
    }
    false
}

fn run_phase(
    probe: &mut phases::Probe,
    phase: PhaseId,
    camera: &mut Option<rawst_link::Camera>,
) -> Result<()> {
    use PhaseId::*;
    match phase {
        Usb => probe.phase_usb(),
        Open => {
            let cam = probe.phase_open()?;
            *camera = Some(cam);
            Ok(())
        }
        SdkCount => probe.phase_sdk_count(camera.as_mut().unwrap()),
        Clean => probe.phase_clean(camera.as_mut().unwrap()),
        Upload => probe.phase_upload(camera.as_mut().unwrap()),
        Blob => probe.phase_blob(camera.as_mut().unwrap()),
        Preview => probe.phase_preview(camera.as_mut().unwrap()),
        ConvertJpeg | ConvertTiff | ConvertTiff16 => {
            let format = phase.output_format();
            probe.phase_convert(camera.as_mut().unwrap(), format)
        }
        Reopen => probe.phase_reopen(camera.as_mut().unwrap()),
        Sentinel => probe.phase_sentinel(camera.as_mut().unwrap()),
        ExposureGrid => probe.phase_exposure_grid(camera.as_mut().unwrap()),
    }
}
