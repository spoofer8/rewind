//! Reads waveforms and a thumbnail from a real clip. Needs ffmpeg on PATH.
use rewind::media::{POINTS, THUMB, thumbnail, waveforms};
use std::{fs, path::Path, process::Command};

#[test]
fn waveforms_and_thumbnail() {
    let clip = std::env::temp_dir().join(format!("rewind-media-{}.mp4", std::process::id()));
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=red:s=640x360:r=30:d=4", "-f", "lavfi", "-i", "sine=f=400:d=4"])
        .args(["-f", "lavfi", "-i", "sine=f=400:d=4,volume=0:enable='lt(t,2)'", "-map", "0", "-map", "1", "-map", "2", "-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(made.success());
    let ffmpeg = Path::new("ffmpeg");

    let mut all = Vec::new();
    waveforms(ffmpeg, &clip, 2, |p| {
        all.push([p[0], p[1]]);
        true
    })
    .unwrap();
    assert!(all.len().abs_diff(4 * POINTS) <= 5, "{} points", all.len());
    assert!(all[POINTS][0] > 0.05 && all[POINTS][1] < 0.01, "{:?}", all[POINTS]);
    assert!(all[3 * POINTS][1] > 0.05, "{:?}", all[3 * POINTS]);

    let mut seen = 0;
    waveforms(ffmpeg, &clip, 1, |_| {
        seen += 1;
        seen < 10
    })
    .unwrap();
    assert_eq!(seen, 10);

    let pixels = thumbnail(ffmpeg, &clip).unwrap();
    assert_eq!(pixels.len(), THUMB[0] * THUMB[1] * 4);
    assert!(pixels[0] > 200 && pixels[1] < 60 && pixels[3] == 255, "{:?}", &pixels[..4]);
    assert!(thumbnail(ffmpeg, Path::new("missing.mp4")).is_err());
    fs::remove_file(clip).unwrap();
}
