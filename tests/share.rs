//! Uploads to a small stand-in for Fireshare. Needs ffmpeg on PATH.
use rewind::share::{Batch, upload};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering::Relaxed}};
use std::{fs, net::TcpListener, thread};

/// Answers like Fireshare. A clip is listed on the second check after its upload.
fn server(seen: Arc<Mutex<Vec<(String, Vec<u8>)>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (mut uploaded, mut checks) = (false, HashMap::new());
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let (mut head, mut length) = (String::new(), 0);
            while !head.ends_with("\r\n\r\n") {
                let from = head.len();
                if stream.read_line(&mut head).unwrap() == 0 {
                    break;
                }
                if let Some(v) = head[from..].to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            if stream.read_exact(&mut body).is_err() {
                continue; // a cancelled upload
            }
            let (status, answer) = if !head.contains("Bearer good") {
                (401, "{}")
            } else if head.starts_with("POST") {
                uploaded = true;
                (201, "{}")
            } else {
                let id = head.split("video_id=").nth(1).unwrap()[..32].to_owned();
                if std::mem::take(&mut uploaded) {
                    checks.insert(id.clone(), 0);
                }
                let listed = checks.get_mut(&id).is_some_and(|n| { *n += 1; *n >= 2 });
                (200, if listed { r#"{"exists":true}"# } else { r#"{"exists":false}"# })
            };
            seen.lock().unwrap().push((head, body));
            write!(stream.get_mut(), "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).unwrap();
        }
    });
    base
}

#[test]
fn uploads_once_and_returns_the_link() {
    let file = std::env::temp_dir().join(format!("rewind-share-test-{}.mp4", std::process::id()));
    fs::write(&file, vec![7u8; 300_000]).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = server(seen.clone());
    let (go, mut last) = (AtomicBool::new(false), 0.0);

    let denied = upload(&base, "bad", &file, "x", &go, |_| {}).unwrap_err().to_string();
    assert!(denied.contains("token"), "{denied}");
    assert!(upload(&base, "good", &file, "x", &AtomicBool::new(true), |_| {}).is_err());

    seen.lock().unwrap().clear();
    let link = upload(&base, "good", &file, "my \"clip\"", &go, |p| last = p).unwrap();
    let id = link.strip_prefix(&format!("{base}/watch/")).unwrap().to_owned();
    assert!(id.len() == 32 && last == 1.0, "{link} {last}");
    {
        let seen = seen.lock().unwrap();
        let posts: Vec<_> = seen.iter().filter(|(h, _)| h.starts_with("POST /api/upload/token ")).collect();
        assert_eq!(posts.len(), 1);
        let body = &posts[0].1;
        assert!(body.windows(1000).any(|w| w == [7; 1000]));
        assert!(String::from_utf8_lossy(body).contains("filename=\"my clip.mp4\""));
    }
    // Sharing the same clip again finds the first upload.
    let before = seen.lock().unwrap().len();
    assert_eq!(upload(&base, "good", &file, "again", &go, |_| {}).unwrap(), link);
    assert_eq!(seen.lock().unwrap().len(), before + 1);
    fs::remove_file(file).unwrap();
}

/// Loudness of one frequency in the file, in dB.
fn level(file: &Path, hz: u32) -> f32 {
    let filter = format!("bandpass=f={hz}:width_type=h:w=40,volumedetect");
    let out = Command::new("ffmpeg").arg("-i").arg(file).args(["-af", &filter, "-vn", "-f", "null", "-"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    text.split("mean_volume: ").nth(1).unwrap_or_else(|| panic!("{text}")).split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn shares_several_clips_one_by_one() {
    let dir = std::env::temp_dir().join(format!("rewind-batch-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let clip = |name: &str, color: &str| -> PathBuf {
        let path = dir.join(name);
        let mut c = Command::new("ffmpeg");
        c.args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("color={color}:s=320x180:r=30:d=2")]);
        for hz in [2000, 400, 1000] {
            c.args(["-f", "lavfi", "-i", &format!("sine=f={hz}:d=2")]);
        }
        c.args(["-map", "0", "-map", "1", "-map", "2", "-map", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"]);
        for (i, track) in ["Mix", "Voice chat", "Microphone"].iter().enumerate() {
            c.args([format!("-metadata:s:a:{i}"), format!("handler_name={track}")]);
        }
        assert!(c.arg(&path).status().unwrap().success());
        path
    };
    let (first, broken, last) = (clip("Replay [Audio #60CEEC] 2026-12-24 09-10-11.mp4", "red"), dir.join("broken.mp4"), clip("ace.mp4", "blue"));
    fs::write(&broken, "not a video").unwrap();
    let clips = || [&first, &broken, &last].map(|p| (p.clone(), None)).to_vec();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = server(seen.clone());
    let (out, muted) = (dir.join("out.mp4"), [("Microphone".to_owned(), false)].into());
    let encoders: [&[&str]; 1] = [&["-c:v", "libx264"]];
    let batch = |token| Batch { base: &base, token, ffmpeg: Path::new("ffmpeg"), encoders: &encoders, tracks: &muted, out: &out };
    let stages = Mutex::new(Vec::new());
    let report = |stage: String, _: f32| {
        let mut stages = stages.lock().unwrap();
        if stages.last() != Some(&stage) {
            stages.push(stage);
        }
    };

    let shared = batch("good").share(clips(), &AtomicBool::new(false), &report);
    let paths: Vec<_> = shared.links.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(paths, [first.clone(), last.clone()], "{:?}", shared.problems);
    assert_ne!(shared.links[0].1, shared.links[1].1);
    assert!(shared.problems.len() == 1 && shared.problems[0].starts_with("broken: "), "{:?}", shared.problems);
    assert_eq!(*stages.lock().unwrap(), ["1/3 exporting", "1/3 uploading", "2/3 exporting", "3/3 exporting", "3/3 uploading"]);
    assert!(!out.exists());

    // The muted microphone is not in what was uploaded, and neither is the full mix that contains it.
    let posts: Vec<_> = seen.lock().unwrap().iter().filter(|(h, _)| h.starts_with("POST")).map(|(_, b)| b.clone()).collect();
    assert_eq!(posts.len(), 2);
    assert!(String::from_utf8_lossy(&posts[0]).contains("filename=\"Audio replay 2026-12-24 09-10-11.mp4\""));
    let start = b"video/mp4\r\n\r\n";
    let from = posts[0].windows(start.len()).position(|w| w == start).unwrap() + start.len();
    let uploaded = dir.join("uploaded.mp4");
    fs::write(&uploaded, &posts[0][from..]).unwrap();
    let (voice, mic, mix) = (level(&uploaded, 400), level(&uploaded, 1000), level(&uploaded, 2000));
    assert!(voice - mic > 30.0 && voice - mix > 30.0, "{voice} {mic} {mix}");

    // Neither a wrong token nor a cancelled job uploads anything, and both stop at once.
    seen.lock().unwrap().clear();
    let denied = batch("bad").share(clips(), &AtomicBool::new(false), &report);
    assert!(denied.links.is_empty() && denied.problems.len() == 1 && denied.problems[0].contains("token"), "{:?}", denied.problems);
    assert_eq!(seen.lock().unwrap().len(), 1);
    let stopped = batch("good").share(clips(), &AtomicBool::new(true), &report);
    assert!(stopped.links.is_empty() && stopped.problems == ["Cancelled"], "{:?}", stopped.problems);
    assert!(!seen.lock().unwrap().iter().any(|(h, _)| h.starts_with("POST")));

    // Cancelled once the clip is on the server: that is said, and the next clip is not sent.
    let (cancel, empty) = (AtomicBool::new(false), server(seen.clone()));
    let late = Batch { base: &empty, ..batch("good") }.share(vec![(first, None), (last, None)], &cancel, &|stage, p| {
        cancel.fetch_or(stage.ends_with("uploading") && p >= 1.0, Relaxed);
    });
    assert!(late.links.is_empty() && late.problems.len() == 1 && late.problems[0].ends_with("already been uploaded"), "{:?}", late.problems);
    assert_eq!(seen.lock().unwrap().iter().filter(|(h, _)| h.starts_with("POST")).count(), 1);
    fs::remove_dir_all(dir).unwrap();
}
