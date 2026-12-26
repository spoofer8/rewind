//! What the clip window shows about a file: its name as a date, a thumbnail, and each track's waveform.

use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Waveform points per second.
pub const POINTS: usize = 100;
const RATE: usize = 8000;
pub const THUMB: [usize; 2] = [192, 108];

/// "2026-12-21" becomes "21 Dec 2026".
pub fn day_text(day: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = MONTHS.get(day.get(5..7)?.parse::<usize>().ok()?.checked_sub(1)?)?;
    Some(format!("{} {month} {}", day.get(8..10)?.trim_start_matches('0'), day.get(..4)?))
}

/// "Replay 2026-12-21 23-09-30 cut" becomes ("2026-12-21", "23:09", "Replay cut").
pub fn describe(name: &str) -> Option<(String, String, String)> {
    const SHAPE: &[u8] = b"0000-00-00 00-00-00";
    let dated = |s: &str| s.bytes().zip(SHAPE).all(|(c, f)| if *f == b'0' { c.is_ascii_digit() } else { c == *f });
    let at = (0..name.len()).find(|&i| name.get(i..i + SHAPE.len()).is_some_and(dated))?;
    let d = &name[at..at + SHAPE.len()];
    day_text(d)?;
    let rest = [name[..at].trim(), name[at + SHAPE.len()..].trim()].join(" ");
    Some((d[..10].to_owned(), format!("{}:{}", &d[11..13], &d[14..16]), rest.trim().to_owned()))
}

/// The name of an audio track, from its place and what the file says about it.
pub fn track_name(index: usize, handler: Option<&str>, title: Option<&str>) -> String {
    handler.filter(|n| *n != "SoundHandler").or(title).map_or(format!("Track {}", index + 1), Into::into)
}

/// In our clips the first track is the sum of the others. Elsewhere it usually is too, but that is a guess.
pub fn starts_with_mix(names: &[String]) -> bool {
    names.len() > 1 && names[0] == "Mix"
}

/// Which tracks are on before anyone changes them. `chosen` is what was last picked for each name.
pub fn heard(names: &[String], chosen: &BTreeMap<String, bool>) -> Vec<bool> {
    let mix = starts_with_mix(names);
    let on = |(i, name): (usize, &String)| if mix && i == 0 { false } else { chosen.get(name).copied().unwrap_or(mix || i == 0) };
    names.iter().enumerate().map(on).collect()
}

/// A clip's length in seconds and the names of its audio tracks.
pub fn probe(ffmpeg: &Path, input: &Path) -> Result<(f64, Vec<String>)> {
    let mut command = Command::new(ffmpeg);
    command.args(["-hide_banner", "-nostdin", "-i"]).arg(input);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_4000); // no console, below-normal priority
    // It always fails, because it is given nothing to write.
    let report = command.output().context("Could not start ffmpeg")?.stderr;
    read_report(&String::from_utf8_lossy(&report)).context("not a readable clip")
}

fn read_report(report: &str) -> Option<(f64, Vec<String>)> {
    let mut length = None;
    let mut tracks: Vec<(Option<&str>, Option<&str>)> = Vec::new();
    let mut audio = false;
    for line in report.lines().map(str::trim) {
        if let Some(time) = line.strip_prefix("Duration: ") {
            let parts: Option<Vec<f64>> = time.split(',').next()?.split(':').map(|n| n.parse().ok()).collect();
            length = parts.map(|p| p.iter().fold(0.0, |all, n| all * 60.0 + n));
        } else if line.starts_with("Stream #") {
            audio = line.contains(": Audio: ");
            if audio {
                tracks.push((None, None));
            }
        } else if let (true, Some(track), Some((key, value))) = (audio, tracks.last_mut(), line.split_once(':')) {
            match key.trim() {
                "handler_name" => track.0 = Some(value.trim()),
                "title" => track.1 = Some(value.trim()),
                _ => {}
            }
        }
    }
    let names = tracks.into_iter().enumerate().map(|(i, (handler, title))| track_name(i, handler, title)).collect();
    Some((length?, names))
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
    use super::{day_text, describe, heard, read_report};

    #[test]
    fn names_become_dates() {
        let is = |name, when: &str, rest: &str| {
            let (day, time, kind) = describe(name).unwrap();
            assert_eq!((format!("{}, {time}", day_text(&day).unwrap()), &*kind), (when.to_owned(), rest));
        };
        is("Replay 2026-12-21 23-09-30", "21 Dec 2026, 23:09", "Replay");
        is("Recording 2026-01-05 07-00-01 cut 2", "5 Jan 2026, 07:00", "Recording cut 2");
        is("2026-01-05 07-00-01", "5 Jan 2026, 07:00", "");
        for odd in ["", "ace é clutch", "Replay 2026-13-01 10-00-00", "Replay 2026-12-21"] {
            assert_eq!(describe(odd), None, "{odd}");
        }
        assert_eq!((day_text("0000-00-00"), day_text("é")), (None, None));
    }

    #[test]
    fn reports_name_the_tracks() {
        let report = "Input #0, mov, from 'Duration: x.mp4':\n  Metadata:\n    title : no\n  Duration: 00:01:02.50, start: 0.000000\n  \
            Stream #0:0[0x1](und): Video: h264\n    Metadata:\n      handler_name    : VideoHandler\n  \
            Stream #0:1[0x2](und): Audio: aac\n    Metadata:\n      handler_name    : Mix\n  Stream #0:2: Audio: aac\n    Metadata:\n      handler_name    : Voice: chat\n  \
            Stream #0:3: Audio: aac\n    Metadata:\n      handler_name    : SoundHandler\n  Stream #0:4: Audio: aac\n    Metadata:\n      title           : Mic\nAt least one output file must be specified";
        let (length, names) = read_report(report).unwrap();
        assert_eq!((length, names.join("|")), (62.5, "Mix|Voice: chat|Track 3|Mic".into()));
        assert!(read_report("x.mp4: Invalid data found").is_none() && read_report("Duration: N/A, bitrate: N/A").is_none());
    }

    #[test]
    fn muted_tracks_stay_muted() {
        let on = |names: &[&str], off: &str| heard(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>(), &[(off.to_owned(), false)].into());
        assert_eq!(on(&["Mix", "Game", "Microphone"], "Microphone"), [false, true, false]);
        assert_eq!(on(&["Mix", "Game", "Microphone"], "Mix"), [false, true, true]);
        assert_eq!(on(&["Track 1", "Track 2"], ""), [true, false]);
        assert_eq!(on(&["Mix"], ""), [true]);
        assert!(on(&[], "").is_empty());
    }
}
