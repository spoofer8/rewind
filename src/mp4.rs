//! MP4 writer for H.264 without B-frames plus any number of AAC tracks.
//!
//! The file is written as fragments, so a crash mid-recording leaves a playable file. `finish`
//! appends a normal index and turns everything before it into one `mdat`, so finished files are
//! ordinary MP4s that seek instantly.

use std::io::{self, Seek, SeekFrom, Write};

pub const VIDEO_TIMESCALE: u32 = 90_000;
const FRAGMENT_SECONDS: u64 = 1;

pub enum Codec {
    H264 { width: u16, height: u16, sps: Vec<u8>, pps: Vec<u8> },
    Aac { rate: u32, channels: u16, config: Vec<u8> },
}

pub struct Track {
    pub codec: Codec,
    pub name: String,
    /// Media to skip at the start, in the track's timescale. Lines audio up with the first video frame.
    pub skip: u64,
}

impl Track {
    fn timescale(&self) -> u32 {
        match self.codec {
            Codec::H264 { .. } => VIDEO_TIMESCALE,
            Codec::Aac { rate, .. } => rate,
        }
    }
    fn is_video(&self) -> bool {
        matches!(self.codec, Codec::H264 { .. })
    }
}

#[derive(Clone, Copy)]
struct Sample {
    size: u32,
    duration: u32,
    key: bool,
}

#[derive(Default)]
struct State {
    samples: Vec<Sample>,
    chunks: Vec<(u64, u32)>, // file offset, sample count
    duration: u64,
    pending: Vec<u8>,
    pending_samples: usize,
    pending_duration: u64,
}

pub struct Writer<W: Write + Seek> {
    out: W,
    pos: u64,
    placeholder: u64,
    sequence: u32,
    tracks: Vec<Track>,
    states: Vec<State>,
}

impl<W: Write + Seek> Writer<W> {
    pub fn new(mut out: W, tracks: Vec<Track>) -> io::Result<Self> {
        let states: Vec<State> = tracks.iter().map(|_| State::default()).collect();
        let mut b = Vec::new();
        atom(&mut b, b"ftyp", |b| b.extend(b"isom\0\0\x02\0isomiso6avc1mp41"));
        let placeholder = b.len() as u64;
        atom(&mut b, b"free", |b| b.extend([0; 8]));
        moov(&mut b, &tracks, &states, true);
        out.write_all(&b)?;
        Ok(Self { out, pos: b.len() as u64, placeholder, sequence: 0, tracks, states })
    }

    /// Adds one sample. H.264 data must be length-prefixed (see [`length_prefixed`]).
    pub fn push(&mut self, track: usize, data: &[u8], duration: u32, key: bool) -> io::Result<()> {
        let starts_fragment = self.tracks[track].is_video()
            && key
            && self.states[track].pending_duration >= FRAGMENT_SECONDS * VIDEO_TIMESCALE as u64;
        if starts_fragment {
            self.flush_fragment()?;
        }
        let s = &mut self.states[track];
        s.samples.push(Sample { size: data.len() as u32, duration, key });
        s.pending.extend_from_slice(data);
        s.pending_samples += 1;
        s.pending_duration += duration as u64;
        Ok(())
    }

    fn flush_fragment(&mut self) -> io::Result<()> {
        if self.states.iter().all(|s| s.pending_samples == 0) {
            return Ok(());
        }
        self.sequence += 1;
        let mut b = Vec::new();
        let mut offset_fields = Vec::new();
        atom(&mut b, b"moof", |b| {
            atom(b, b"mfhd", |b| {
                u32s(b, &[0, self.sequence]);
            });
            for (i, s) in self.states.iter().enumerate().filter(|(_, s)| s.pending_samples > 0) {
                atom(b, b"traf", |b| {
                    atom(b, b"tfhd", |b| u32s(b, &[0x02_0000, i as u32 + 1]));
                    atom(b, b"tfdt", |b| {
                        u32s(b, &[0x0100_0000]);
                        b.extend(s.duration.to_be_bytes());
                    });
                    atom(b, b"trun", |b| {
                        u32s(b, &[0x701, s.pending_samples as u32]);
                        offset_fields.push((i, b.len()));
                        u32s(b, &[0]);
                        for x in &s.samples[s.samples.len() - s.pending_samples..] {
                            u32s(b, &[x.duration, x.size, if x.key { 0x0200_0000 } else { 0x0101_0000 }]);
                        }
                    });
                });
            }
        });
        let mut data_at = b.len() + 8;
        for (i, field) in offset_fields {
            b[field..field + 4].copy_from_slice(&(data_at as u32).to_be_bytes());
            let s = &mut self.states[i];
            s.chunks.push((self.pos + data_at as u64, s.pending_samples as u32));
            data_at += s.pending.len();
        }
        let mdat_size = (data_at - b.len()) as u32;
        u32s(&mut b, &[mdat_size]);
        b.extend(b"mdat");
        self.out.write_all(&b)?;
        for s in &mut self.states {
            self.out.write_all(&s.pending)?;
            s.pending.clear();
            s.pending_samples = 0;
            s.duration += std::mem::take(&mut s.pending_duration);
        }
        self.pos += data_at as u64;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.flush_fragment()?;
        let mut b = Vec::new();
        moov(&mut b, &self.tracks, &self.states, false);
        self.out.write_all(&b)?;
        self.out.flush()?;
        // Last, so the file stays valid as fragments until the full index is written.
        self.out.seek(SeekFrom::Start(self.placeholder))?;
        self.out.write_all(b"\0\0\0\x01mdat")?;
        self.out.write_all(&(self.pos - self.placeholder).to_be_bytes())?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// Splits Annex B data (start-code separated, as encoders emit it) into NAL units.
pub fn nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (n, &s) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
        while end > s + 3 && data[end - 1] == 0 {
            end -= 1;
        }
        if end > s + 3 {
            out.push(&data[s + 3..end]);
        }
    }
    out
}

/// Converts one Annex B frame to MP4's form, dropping parameter sets and delimiters.
pub fn length_prefixed(annex_b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(annex_b.len() + 8);
    for nal in nals(annex_b).into_iter().filter(|n| !matches!(n[0] & 31, 7..=9)) {
        out.extend((nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

fn atom(b: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let at = b.len();
    b.extend([0; 4]);
    b.extend(kind);
    body(b);
    let size = (b.len() - at) as u32;
    b[at..at + 4].copy_from_slice(&size.to_be_bytes());
}

fn u16s(b: &mut Vec<u8>, v: &[u16]) {
    v.iter().for_each(|x| b.extend(x.to_be_bytes()));
}
fn u32s(b: &mut Vec<u8>, v: &[u32]) {
    v.iter().for_each(|x| b.extend(x.to_be_bytes()));
}
fn u64s(b: &mut Vec<u8>, v: &[u64]) {
    v.iter().for_each(|x| b.extend(x.to_be_bytes()));
}
fn matrix(b: &mut Vec<u8>) {
    u32s(b, &[0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000]);
}

/// Length after the skipped part, in the movie timescale.
fn shown(t: &Track, s: &State) -> u64 {
    (s.duration.saturating_sub(t.skip) * VIDEO_TIMESCALE as u64).div_ceil(t.timescale() as u64)
}

fn moov(b: &mut Vec<u8>, tracks: &[Track], states: &[State], fragmented: bool) {
    let longest = tracks.iter().zip(states).map(|(t, s)| shown(t, s)).max().unwrap_or(0);
    let first_audio = tracks.iter().position(|t| !t.is_video());
    atom(b, b"moov", |b| {
        atom(b, b"mvhd", |b| {
            u32s(b, &[0x0100_0000]);
            u64s(b, &[0, 0]);
            u32s(b, &[VIDEO_TIMESCALE]);
            u64s(b, &[longest]);
            u32s(b, &[0x1_0000, 0x0100_0000, 0, 0]);
            matrix(b);
            u32s(b, &[0, 0, 0, 0, 0, 0, tracks.len() as u32 + 1]);
        });
        for (i, (t, s)) in tracks.iter().zip(states).enumerate() {
            // Players start with the enabled audio track, so only the first is enabled.
            let enabled = t.is_video() || Some(i) == first_audio;
            atom(b, b"trak", |b| trak(b, i as u32 + 1, t, s, enabled));
        }
        if fragmented {
            atom(b, b"mvex", |b| {
                for i in 0..tracks.len() as u32 {
                    atom(b, b"trex", |b| u32s(b, &[0, i + 1, 1, 0, 0, 0]));
                }
            });
        }
    });
}

fn trak(b: &mut Vec<u8>, id: u32, t: &Track, s: &State, enabled: bool) {
    atom(b, b"tkhd", |b| {
        u32s(b, &[0x0100_0002 | enabled as u32]);
        u64s(b, &[0, 0]);
        u32s(b, &[id, 0]);
        u64s(b, &[shown(t, s), 0]);
        u16s(b, &[0, !t.is_video() as u16, if t.is_video() { 0 } else { 0x100 }, 0]);
        matrix(b);
        match t.codec {
            Codec::H264 { width, height, .. } => u32s(b, &[(width as u32) << 16, (height as u32) << 16]),
            Codec::Aac { .. } => u32s(b, &[0, 0]),
        }
    });
    atom(b, b"edts", |b| {
        atom(b, b"elst", |b| {
            u32s(b, &[0x0100_0000, 1]);
            u64s(b, &[shown(t, s), t.skip]);
            u32s(b, &[0x1_0000]);
        })
    });
    atom(b, b"mdia", |b| {
        atom(b, b"mdhd", |b| {
            u32s(b, &[0x0100_0000]);
            u64s(b, &[0, 0]);
            u32s(b, &[t.timescale()]);
            u64s(b, &[s.duration]);
            u16s(b, &[0x55C4, 0]); // language: undetermined
        });
        atom(b, b"hdlr", |b| {
            u32s(b, &[0, 0]);
            b.extend(if t.is_video() { b"vide" } else { b"soun" });
            u32s(b, &[0, 0, 0]);
            b.extend(t.name.bytes().filter(|&c| c != 0));
            b.push(0);
        });
        atom(b, b"minf", |b| {
            if t.is_video() {
                atom(b, b"vmhd", |b| u32s(b, &[1, 0, 0]));
            } else {
                atom(b, b"smhd", |b| u32s(b, &[0, 0]));
            }
            atom(b, b"dinf", |b| {
                atom(b, b"dref", |b| {
                    u32s(b, &[0, 1]);
                    atom(b, b"url ", |b| u32s(b, &[1]));
                })
            });
            atom(b, b"stbl", |b| stbl(b, t, s));
        });
    });
}

fn stbl(b: &mut Vec<u8>, t: &Track, s: &State) {
    atom(b, b"stsd", |b| {
        u32s(b, &[0, 1]);
        match &t.codec {
            Codec::H264 { width, height, sps, pps } => atom(b, b"avc1", |b| {
                u16s(b, &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, *width, *height]);
                u32s(b, &[0x48_0000, 0x48_0000, 0]);
                u16s(b, &[1]);
                b.extend([0; 32]);
                u16s(b, &[24, 0xFFFF]);
                atom(b, b"avcC", |b| {
                    b.extend([1, sps[1], sps[2], sps[3], 0xFF, 0xE1]);
                    u16s(b, &[sps.len() as u16]);
                    b.extend(sps);
                    b.push(1);
                    u16s(b, &[pps.len() as u16]);
                    b.extend(pps);
                    if sps[1] >= 100 {
                        b.extend([0xFD, 0xF8, 0xF8, 0]); // 4:2:0, 8-bit
                    }
                });
                atom(b, b"colr", |b| {
                    b.extend(b"nclx");
                    u16s(b, &[1, 1, 1]); // BT.709
                    b.push(0); // limited range
                });
            }),
            Codec::Aac { rate, channels, config } => atom(b, b"mp4a", |b| {
                u16s(b, &[0, 0, 0, 1, 0, 0, 0, 0, *channels, 16, 0, 0]);
                u32s(b, &[rate << 16]);
                atom(b, b"esds", |b| {
                    let n = config.len() as u8;
                    u32s(b, &[0]);
                    b.extend([3, 23 + n, 0, 0, 0, 4, 15 + n, 0x40, 0x15]);
                    b.extend([0; 11]);
                    b.extend([5, n]);
                    b.extend(config);
                    b.extend([6, 1, 2]);
                });
            }),
        }
    });
    atom(b, b"stts", |b| {
        let runs: Vec<_> = s.samples.chunk_by(|a, b| a.duration == b.duration).collect();
        u32s(b, &[0, runs.len() as u32]);
        runs.iter().for_each(|r| u32s(b, &[r.len() as u32, r[0].duration]));
    });
    if t.is_video() {
        atom(b, b"stss", |b| {
            let keys: Vec<u32> = (1..).zip(&s.samples).filter(|(_, x)| x.key).map(|(n, _)| n).collect();
            u32s(b, &[0, keys.len() as u32]);
            u32s(b, &keys);
        });
    }
    atom(b, b"stsz", |b| {
        u32s(b, &[0, 0, s.samples.len() as u32]);
        s.samples.iter().for_each(|x| u32s(b, &[x.size]));
    });
    atom(b, b"stsc", |b| {
        u32s(b, &[0, s.chunks.len() as u32]);
        (1..).zip(&s.chunks).for_each(|(n, c)| u32s(b, &[n, c.1, 1]));
    });
    atom(b, b"co64", |b| {
        u32s(b, &[0, s.chunks.len() as u32]);
        s.chunks.iter().for_each(|c| u64s(b, &[c.0]));
    });
}
