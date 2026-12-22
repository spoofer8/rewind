//! What the clip window shows about a file: its name as a date, a thumbnail, and each track's waveform.

use anyhow::{Context, Result};
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Waveform points per second.
pub const POINTS: usize = 100;
const RATE: usize = 8000;
pub const THUMB: [usize; 2] = [192, 108];

/// "Replay 2026-12-21 23-09-30 cut" becomes ("21 Dec 2026, 23:09", "Replay cut").
pub fn describe(name: &str) -> Option<(String, String)> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const SHAPE: &[u8] = b"0000-00-00 00-00-00";
    let dated = |s: &str| s.bytes().zip(SHAPE).all(|(c, f)| if *f == b'0' { c.is_ascii_digit() } else { c == *f });
    let at = (0..name.len()).find(|&i| name.get(i..i + SHAPE.len()).is_some_and(dated))?;
    let d = &name[at..at + SHAPE.len()];
    let month = MONTHS.get(d[5..7].parse::<usize>().ok()?.checked_sub(1)?)?;
    let day = d[8..10].trim_start_matches('0');
    let rest = [name[..at].trim(), name[at + SHAPE.len()..].trim()].join(" ");
    Some((format!("{day} {month} {}, {}:{}", &d[..4], &d[11..13], &d[14..16]), rest.trim().to_owned()))
}

fn start(ffmpeg: &Path, args: &[&str], input: &Path, output: &[&str]) -> Result<Child> {
    let mut command = Command::new(ffmpeg);
    command.args(["-v", "error", "-nostdin"]).args(args).arg("-i").arg(input).args(output).arg("-");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_4000); // no console, below-normal priority
    command.spawn().context("Could not start ffmpeg")
}

/// The first frame as RGBA, cropped to [`THUMB`].
pub fn thumbnail(ffmpeg: &Path, input: &Path) -> Result<Vec<u8>> {
    let [w, h] = THUMB;
    let filter = format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}");
    let output = ["-an", "-frames:v", "1", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", "rgba"];
    let pixels = start(ffmpeg, &["-threads", "1"], input, &output)?.wait_with_output()?.stdout;
    anyhow::ensure!(pixels.len() == w * h * 4, "No picture in {}", input.display());
    Ok(pixels)
}

/// Sends the peak of every track, [`POINTS`] times per second of clip, until `each` returns false.
pub fn waveforms(ffmpeg: &Path, input: &Path, tracks: usize, mut each: impl FnMut(&[f32]) -> bool) -> Result<()> {
    if tracks == 0 {
        return Ok(());
    }
    let mut graph: String = (0..tracks).map(|i| format!("[0:a:{i}]aresample={RATE},aformat=sample_fmts=s16:channel_layouts=mono[a{i}];")).collect();
    (0..tracks).for_each(|i| graph += &format!("[a{i}]"));
    graph += &if tracks == 1 { "anull[a]".into() } else { format!("amerge=inputs={tracks}[a]") };
    let mut child = start(ffmpeg, &["-vn"], input, &["-filter_complex", &graph, "-map", "[a]", "-f", "s16le"])?;
    let mut sound = BufReader::new(child.stdout.take().context("no stdout")?);
    let mut block = vec![0; RATE / POINTS * tracks * 2];
    let mut wanted = true;
    while wanted && sound.read_exact(&mut block).is_ok() {
        let mut peaks = vec![0f32; tracks];
        for (i, s) in block.chunks_exact(2).enumerate() {
            let level = i16::from_le_bytes([s[0], s[1]]).unsigned_abs() as f32 / 32768.0;
            peaks[i % tracks] = peaks[i % tracks].max(level);
        }
        wanted = each(&peaks);
    }
    let _ = child.kill(); // already gone unless we stopped early
    child.wait()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::describe;

    #[test]
    fn names_become_dates() {
        let is = |name, when: &str, rest: &str| assert_eq!(describe(name), Some((when.into(), rest.into())));
        is("Replay 2026-12-21 23-09-30", "21 Dec 2026, 23:09", "Replay");
        is("Recording 2026-01-05 07-00-01 cut 2", "5 Jan 2026, 07:00", "Recording cut 2");
        is("2026-01-05 07-00-01", "5 Jan 2026, 07:00", "");
        for odd in ["", "ace é clutch", "Replay 2026-13-01 10-00-00", "Replay 2026-12-21"] {
            assert_eq!(describe(odd), None, "{odd}");
        }
    }
}
