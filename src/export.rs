//! Cuts a clip and mixes its audio tracks into one with ffmpeg.

use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::{fs, thread};

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub start: f64,
    pub end: f64,
    /// Volume of each audio track; 0 leaves it out.
    pub gains: Vec<f32>,
}

/// Tried in order: NVIDIA, AMD, then whatever Windows offers.
pub const ENCODERS: [&[&str]; 3] = [
    &["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "21", "-b:v", "0"],
    &["-c:v", "h264_amf", "-quality", "quality", "-rc", "cqp", "-qp_i", "21", "-qp_p", "21"],
    &["-c:v", "h264_mf", "-b:v", "40M"],
];

/// Writes `out`, which must not exist yet. Reports progress from 0 to 1.
pub fn run(
    ffmpeg: &Path,
    encoders: &[&[&str]],
    input: &Path,
    out: &Path,
    edit: &Edit,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<()> {
    if edit.end - edit.start < 0.01 {
        bail!("The end must be after the start");
    }
    if out.exists() {
        bail!("{} already exists", out.display());
    }
    let part = out.with_extension("part.mp4");
    let mut error = String::new();
    for encoder in encoders {
        let done = attempt(ffmpeg, encoder, input, &part, edit, cancel, &mut progress);
        match done {
            Ok(None) => return fs::rename(&part, out).context("Could not name the finished file"),
            Ok(Some(message)) => error = message, // most likely this GPU lacks the encoder
            Err(e) => {
                let _ = fs::remove_file(&part);
                return Err(e);
            }
        }
        let _ = fs::remove_file(&part);
        if cancel.load(Relaxed) {
            bail!("Cancelled");
        }
    }
    bail!("ffmpeg failed: {error}")
}

/// `Some` is ffmpeg's own error message.
fn attempt(
    ffmpeg: &Path,
    encoder: &[&str],
    input: &Path,
    out: &Path,
    edit: &Edit,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(f32),
) -> Result<Option<String>> {
    let mut command = Command::new(ffmpeg);
    command.args(args(input, out, edit, encoder)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_4000); // no console, below-normal priority
    let mut child = command.spawn().context("Could not start ffmpeg")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let errors = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).trim().to_owned()
    });
    for line in BufReader::new(child.stdout.take().context("no stdout")?).lines() {
        if cancel.load(Relaxed) {
            child.kill()?;
            break;
        }
        if let Some(us) = line?.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
            progress((us / 1e6 / (edit.end - edit.start)).clamp(0.0, 1.0) as f32);
        }
    }
    let status = child.wait()?;
    let message = errors.join().unwrap_or_default();
    Ok((!status.success()).then_some(message))
}

fn args(input: &Path, out: &Path, edit: &Edit, encoder: &[&str]) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-progress", "pipe:1", "-ss"].map(Into::into).into();
    a.extend([format!("{:.6}", edit.start).into(), "-t".into(), format!("{:.6}", edit.end - edit.start).into()]);
    a.extend(["-i".into(), input.into(), "-map".into(), "0:v:0".into()]);
    let heard: Vec<_> = edit.gains.iter().enumerate().filter(|(_, g)| **g > 0.0).collect();
    if !heard.is_empty() {
        let mut graph: String = heard.iter().map(|(i, g)| format!("[0:a:{i}]volume={g:.3}[a{i}];")).collect();
        heard.iter().for_each(|(i, _)| graph += &format!("[a{i}]"));
        graph += &format!("amix=inputs={}:normalize=0,alimiter=level=0:latency=1[a]", heard.len());
        a.extend(["-filter_complex", &graph, "-map", "[a]", "-c:a", "aac", "-b:a", "192k"].map(Into::into));
    }
    a.extend(encoder.iter().map(Into::into));
    a.extend(["-pix_fmt", "yuv420p", "-movflags", "+faststart", "-map_metadata", "-1"].map(Into::into));
    a.push(out.into());
    a
}
