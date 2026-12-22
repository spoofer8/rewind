//! Exports a real three-track clip. Needs ffmpeg and ffprobe on PATH.
use rewind::export::{Edit, run};
use std::{fs, path::Path, process::Command, sync::atomic::AtomicBool};

fn tool(cmd: &str, args: &[&str]) -> String {
    let o = Command::new(cmd).args(args).output().expect("ffmpeg tools on PATH");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned()
}

/// Loudness of one frequency in the file, in dB.
fn level(file: &str, hz: u32) -> f32 {
    let filter = format!("bandpass=f={hz}:width_type=h:w=40,volumedetect");
    let text = tool("ffmpeg", &["-i", file, "-af", &filter, "-vn", "-f", "null", "-"]);
    text.split("mean_volume: ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn trims_and_mixes() {
    let dir = std::env::temp_dir().join(format!("rewind-export-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (input, out) = (dir.join("in.mp4"), dir.join("out.mp4"));
    tool("ffmpeg", &["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=320x180:r=60:d=4", "-f", "lavfi", "-i", "sine=f=400:d=4",
        "-f", "lavfi", "-i", "sine=f=1000:d=4", "-f", "lavfi", "-i", "sine=f=3000:d=4", "-map", "0", "-map", "1", "-map", "2", "-map", "3",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", input.to_str().unwrap()]);

    let edit = Edit { start: 1.0, end: 2.5, gains: vec![1.0, 0.0, 0.25] };
    let encoders: [&[&str]; 2] = [&["-c:v", "no_such_encoder"], &["-c:v", "libx264"]];
    let (cancel, mut last) = (AtomicBool::new(false), 0.0);
    let go = |edit: &Edit, out: &Path, cancel: &AtomicBool, last: &mut f32| run(Path::new("ffmpeg"), &encoders, &input, out, edit, cancel, |p| *last = p);
    go(&edit, &out, &cancel, &mut last).unwrap();
    assert!(last > 0.9, "progress reached {last}");

    let o = out.to_str().unwrap();
    let info = tool("ffprobe", &["-v", "error", "-count_packets", "-show_entries", "stream=codec_name,nb_read_packets", "-of", "csv=p=0", o]);
    let lines: Vec<_> = info.lines().collect();
    assert!(lines.len() == 2 && lines[0] == "h264,90" && lines[1].starts_with("aac"), "{info}");
    let (full, muted, quarter) = (level(o, 400), level(o, 1000), level(o, 3000));
    assert!((full - quarter - 12.0).abs() < 1.5, "{full} {quarter}");
    assert!(full - muted > 30.0, "{full} {muted}");

    // Existing files are never overwritten, and a cancelled export leaves nothing behind.
    assert!(go(&edit, &out, &cancel, &mut last).is_err());
    let stopped = dir.join("stopped.mp4");
    assert!(go(&edit, &stopped, &AtomicBool::new(true), &mut last).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    let silent = dir.join("silent.mp4");
    go(&Edit { gains: vec![0.0; 3], ..edit }, &silent, &cancel, &mut last).unwrap();
    fs::remove_dir_all(dir).unwrap();
}
