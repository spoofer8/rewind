//! Uploads to a small stand-in for Fireshare.
use rewind::share::upload;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::{fs, net::TcpListener, thread};

/// Answers like Fireshare. The clip is listed on the second check after its upload.
fn server(seen: Arc<Mutex<Vec<(String, Vec<u8>)>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let mut checks_after_upload = None;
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
                checks_after_upload = Some(0);
                (201, "{}")
            } else {
                checks_after_upload = checks_after_upload.map(|n| n + 1);
                (200, if checks_after_upload >= Some(2) { r#"{"exists":true}"# } else { r#"{"exists":false}"# })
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
