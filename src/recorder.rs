//! Keeps the last stretch of encoded video and audio in memory and writes clips from it.
//!
//! A replay and a normal recording are the same thing: a clip with a start and, sooner or later, an end.

use crate::audio::{self, BLOCK, LANES, RATE};
use crate::mp4::{Codec, Track, VIDEO_TIMESCALE, Writer, length_prefixed, nals};
use crate::video::{self, SECOND, Settings, now};
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

/// Packets of silence and lead-in the AAC encoder puts before the first real sample.
const AAC_DELAY_BLOCKS: i64 = 1;

#[derive(Clone)]
enum Packet {
    Video(Arc<video::Packet>),
    Audio(Arc<audio::Packet>),
}

#[derive(Clone)]
struct Header {
    width: u16,
    height: u16,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

struct Clip {
    feed: Sender<Packet>,
    end: Arc<Mutex<Option<i64>>>,
}

#[derive(Default)]
struct Buffer {
    size: (u16, u16),
    header: Option<Header>,
    video: VecDeque<Arc<video::Packet>>,
    audio: VecDeque<Arc<audio::Packet>>,
    clips: Vec<Clip>,
}

pub struct Recorder {
    fps: i64,
    seconds: i64,
    stop: AtomicBool,
    buffer: Mutex<Buffer>,
}

/// A recording in progress.
pub struct Recording {
    end: Arc<Mutex<Option<i64>>>,
    writer: JoinHandle<Result<PathBuf>>,
}

impl Recorder {
    pub fn new(fps: u32, seconds: u32) -> Self {
        Self { fps: fps as i64, seconds: seconds as i64, stop: AtomicBool::new(false), buffer: Mutex::default() }
    }

    /// Captures until [`Recorder::stop`] or an error. Clips still being written are closed properly either way.
    /// `sound` says where each audio track comes from, see [`crate::config::Config::audio`].
    pub fn run(&self, settings: &Settings, sound: &[String; 4]) -> Result<()> {
        self.stop.store(false, Relaxed);
        let result = thread::scope(|scope| {
            let audio = scope.spawn(|| {
                // Video matters most, so it carries on if sound fails.
                audio::run(sound, &self.stop, |p| self.add_audio(p)).inspect_err(|e| crate::background::log(&format!("Sound stopped: {e:#}")))
            });
            let result = video::run(
                settings,
                &self.stop,
                |f| self.buffer.lock().unwrap().size = (f.width as u16, f.height as u16),
                |p| self.add_video(p),
            );
            self.stop.store(true, Relaxed);
            let _ = audio.join();
            result
        });
        *self.buffer.lock().unwrap() = Buffer::default();
        result
    }

    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
    }

    /// Bytes held in memory.
    pub fn held(&self) -> usize {
        let b = self.buffer.lock().unwrap();
        b.video.iter().map(|p| p.data.len()).sum::<usize>() + b.audio.iter().map(|p| p.data.len()).sum::<usize>()
    }

    /// Writes everything in the buffer up to this moment.
    pub fn save_replay(&self, path: PathBuf) -> Result<Recording> {
        let from = self.frame_now() - self.seconds * self.fps;
        self.start(path, from, Some(self.frame_now()))
    }

    /// Records from the last keyframe, so it starts up to half a second before the key press.
    pub fn start_recording(&self, path: PathBuf) -> Result<Recording> {
        self.start(path, self.frame_now(), None)
    }

    fn frame_now(&self) -> i64 {
        (now() as i128 * self.fps as i128 / SECOND as i128) as i64
    }

    fn start(&self, path: PathBuf, from: i64, end: Option<i64>) -> Result<Recording> {
        let mut b = self.buffer.lock().unwrap();
        let header = b.header.clone().context("Nothing has been captured yet")?;
        let first = b.video.iter().rposition(|p| p.key && p.frame <= from).unwrap_or(0);
        let (feed, packets) = channel();
        for p in b.video.iter().skip(first) {
            feed.send(Packet::Video(p.clone()))?;
        }
        for p in &b.audio {
            feed.send(Packet::Audio(p.clone()))?;
        }
        let end = Arc::new(Mutex::new(end));
        b.clips.push(Clip { feed, end: end.clone() });
        drop(b);
        let (fps, clip_end) = (self.fps, end.clone());
        let writer = thread::spawn(move || {
            write(&path, header, fps, packets, &clip_end).with_context(|| format!("Could not write {}", path.display()))?;
            Ok(path)
        });
        Ok(Recording { end, writer })
    }

    pub fn finish(&self, recording: Recording) -> Result<PathBuf> {
        recording.end.lock().unwrap().get_or_insert(self.frame_now());
        recording.writer.join().expect("clip writer panicked")
    }

    fn add_video(&self, p: video::Packet) {
        let mut b = self.buffer.lock().unwrap();
        if b.header.is_none() {
            let units = nals(&p.data);
            let find = |kind| units.iter().find(|n| n[0] & 31 == kind).map(|n| n.to_vec());
            let (Some(sps), Some(pps)) = (find(7), find(8)) else { return };
            b.header = Some(Header { width: b.size.0, height: b.size.1, sps, pps });
        }
        // Keep whole keyframe groups: drop the first only when the second already reaches back far enough.
        let oldest = p.frame - self.seconds * self.fps;
        while let Some(second) = b.video.iter().skip(1).position(|p| p.key)
            && b.video[second + 1].frame <= oldest
        {
            b.video.drain(..=second);
        }
        let start = b.video.front().map_or(p.frame, |p| p.frame) * RATE as i64 / self.fps;
        while b.audio.front().is_some_and(|a| (a.block + 2) * (BLOCK as i64) < start) {
            b.audio.pop_front();
        }
        let p = Arc::new(p);
        b.video.push_back(p.clone());
        // Sound arrives later than video, so a clip closes once both are well past its end.
        b.clips.retain(|c| {
            let done = c.end.lock().unwrap().is_some_and(|end| p.frame > end + self.fps);
            !done && c.feed.send(Packet::Video(p.clone())).is_ok()
        });
    }

    fn add_audio(&self, p: audio::Packet) {
        let mut b = self.buffer.lock().unwrap();
        let p = Arc::new(p);
        b.audio.push_back(p.clone());
        b.clips.retain(|c| c.feed.send(Packet::Audio(p.clone())).is_ok());
    }
}

fn write(path: &PathBuf, header: Header, fps: i64, packets: Receiver<Packet>, end: &Mutex<Option<i64>>) -> Result<()> {
    let mut packets = packets.into_iter();
    let Some(Packet::Video(first)) = packets.next() else { anyhow::bail!("Nothing to write") };
    let start = first.frame * RATE as i64 / fps; // in audio samples
    let first_block = start / BLOCK as i64;

    let codec = Codec::H264 { width: header.width, height: header.height, sps: header.sps, pps: header.pps };
    let mut tracks = vec![Track { codec, name: "Video".into(), skip: 0 }];
    tracks.extend(LANES.map(|name| Track {
        codec: Codec::Aac { rate: RATE, channels: 2, config: audio::CONFIG.to_vec() },
        name: name.into(),
        skip: (start - first_block * BLOCK as i64 + AAC_DELAY_BLOCKS * BLOCK as i64) as u64,
    }));
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut out = Writer::new(BufWriter::with_capacity(1 << 20, File::create_new(path)?), tracks)?;
    let tick = VIDEO_TIMESCALE / fps as u32;
    let mut held = first; // a frame's length is only known when the next one arrives
    for p in packets {
        let end = end.lock().unwrap().unwrap_or(i64::MAX);
        match p {
            Packet::Video(p) if p.frame < end => {
                out.push(0, &length_prefixed(&held.data), (p.frame - held.frame) as u32 * tick, held.key)?;
                held = p;
            }
            Packet::Audio(p) if p.block >= first_block && (p.block - AAC_DELAY_BLOCKS) * (BLOCK as i64) < end.saturating_mul(RATE as i64 / fps) => {
                out.push(1 + p.lane, &p.data, BLOCK as u32, true)?;
            }
            _ => {}
        }
    }
    let last = end.lock().unwrap().map_or(1, |end| (end - held.frame).max(1));
    out.push(0, &length_prefixed(&held.data), last as u32 * tick, held.key)?;
    out.finish()?;
    Ok(())
}
