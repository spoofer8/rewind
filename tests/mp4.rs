//! Muxes real H.264 and AAC, then has ffmpeg judge the result. Needs ffmpeg and ffprobe on PATH.
use rewind::mp4::{Codec, Track, Writer, length_prefixed, nals};
use std::{fs, io::Cursor, path::Path, process::Command};

fn run(cmd: &str, args: &[&str]) -> String {
    let o = Command::new(cmd).args(args).output().expect("ffmpeg tools on PATH");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && err.trim().is_empty(), "{cmd} {args:?}: {err}");
    String::from_utf8(o.stdout).unwrap()
}

fn mux(dir: &Path) -> Vec<u8> {
    let (v, a) = (dir.join("v.h264"), dir.join("a.aac"));
    run("ffmpeg", &["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=640x360:r=60:d=5", "-c:v", "libx264",
        "-pix_fmt", "yuv420p", "-bf", "0", "-g", "60", "-x264-params", "slices=1:scenecut=0", v.to_str().unwrap()]);
    run("ffmpeg", &["-v", "error", "-y", "-f", "lavfi", "-i", "sine=r=48000:d=5", "-ac", "2", "-c:a", "aac", a.to_str().unwrap()]);
    let (video, audio) = (fs::read(v).unwrap(), fs::read(a).unwrap());

    let units = nals(&video);
    let find = |kind| units.iter().find(|n| n[0] & 31 == kind).unwrap().to_vec();
    let aac = |name: &str| Track {
        codec: Codec::Aac { rate: 48000, channels: 2, config: vec![0x11, 0x90] },
        name: name.into(),
        skip: 480,
    };
    let tracks = vec![
        Track { codec: Codec::H264 { width: 640, height: 360, sps: find(7), pps: find(8) }, name: "Video".into(), skip: 0 },
        aac("Mix"),
        aac("Voice chat"),
    ];
    let mut w = Writer::new(Cursor::new(Vec::new()), tracks).unwrap();
    let (mut adts, mut audio_time) = (&audio[..], 0);
    for (frame, nal) in units.iter().filter(|n| matches!(n[0] & 31, 1 | 5)).enumerate() {
        let annex_b = [&[0, 0, 0, 1], *nal].concat();
        w.push(0, &length_prefixed(&annex_b), 1500, nal[0] & 31 == 5).unwrap();
        while adts.len() > 7 && audio_time <= (frame + 1) * 800 {
            let len = (adts[3] as usize & 3) << 11 | (adts[4] as usize) << 3 | adts[5] as usize >> 5;
            w.push(1, &adts[7..len], 1024, true).unwrap();
            w.push(2, &adts[7..len], 1024, true).unwrap();
            adts = &adts[len..];
            audio_time += 1024;
        }
    }
    w.finish().unwrap().into_inner()
}

#[test]
fn finished_and_crashed_files_decode_cleanly() {
    let dir = std::env::temp_dir().join(format!("rewind-mp4-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let done = mux(&dir);

    let path = dir.join("done.mp4");
    fs::write(&path, &done).unwrap();
    let p = path.to_str().unwrap();
    let info = run("ffprobe", &["-v", "error", "-count_packets", "-show_entries",
        "stream=codec_name,nb_read_packets,avg_frame_rate:stream_tags=handler_name:format=duration", "-of", "compact", p]);
    assert!(info.contains("codec_name=h264|avg_frame_rate=60/1|nb_read_packets=300|tag:handler_name=Video"), "{info}");
    assert!(info.contains("handler_name=Mix") && info.contains("handler_name=Voice chat"), "{info}");
    let decode = |p: &str| run("ffmpeg", &["-v", "error", "-xerror", "-i", p, "-map", "0", "-f", "null", "-"]);
    decode(p);
    // Seeking lands on real frames.
    run("ffmpeg", &["-v", "error", "-xerror", "-ss", "3.5", "-i", p, "-frames:v", "1", "-f", "null", "-"]);

    // A crash leaves whole fragments, no final index, and the placeholder still `free`.
    let index = done.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    let last_fragment = done[..index].windows(4).rposition(|w| w == b"moof").unwrap() - 4;
    let mut crashed = done[..last_fragment].to_vec();
    let at = u32::from_be_bytes(crashed[..4].try_into().unwrap()) as usize;
    crashed[at..at + 16].copy_from_slice(b"\0\0\0\x10free\0\0\0\0\0\0\0\0");
    let path = dir.join("crashed.mp4");
    fs::write(&path, crashed).unwrap();
    let p = path.to_str().unwrap();
    decode(p);
    let frames = run("ffprobe", &["-v", "error", "-select_streams", "v", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", p]);
    assert_eq!(frames.trim(), "240");
    fs::remove_dir_all(dir).unwrap();
}
