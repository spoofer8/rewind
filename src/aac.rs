//! AAC encoding through Media Foundation.

use crate::audio::{BLOCK, RATE};
use crate::video::SECOND;
use anyhow::Result;
use std::{mem::ManuallyDrop, ptr, slice, sync::Arc};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::GUID;

/// Silent blocks in a row after which the encoder holds nothing but silence.
const SETTLED: u32 = 8;

pub struct Aac {
    mft: IMFTransform,
    out: IMFSample,
    fed: i64,
    next: i64,
    quiet: u32,
    /// The packet that silence turns into.
    silence: Arc<[u8]>,
}

impl Aac {
    /// `block` is the number of the first block that will be encoded.
    pub fn new(block: i64) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_ALL)?;
            let audio_type = |format, extra: &[(GUID, u32)]| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, &format)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                for (key, value) in extra {
                    t.SetUINT32(key, *value)?;
                }
                Ok(t)
            };
            mft.SetInputType(0, &audio_type(MFAudioFormat_PCM, &[(MF_MT_AUDIO_BLOCK_ALIGNMENT, 4), (MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)])?, 0)?;
            mft.SetOutputType(0, &audio_type(MFAudioFormat_AAC, &[(MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)])?, 0)?;
            let out = MFCreateSample()?;
            out.AddBuffer(&MFCreateMemoryBuffer(mft.GetOutputStreamInfo(0)?.cbSize.max(8192))?)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(Self { mft, out, fed: 0, next: block, quiet: 0, silence: Arc::default() })
        }
    }

    pub fn encode(&mut self, pcm: &[[i16; 2]; BLOCK], mut on_packet: impl FnMut(i64, Arc<[u8]>)) -> Result<()> {
        self.quiet = if pcm.iter().any(|f| *f != [0; 2]) { 0 } else { self.quiet + 1 };
        // Most tracks are silent most of the time, and more silence would only give the same packet again.
        if self.quiet > SETTLED {
            on_packet(self.next, self.silence.clone());
            self.next += 1;
            return Ok(());
        }
        unsafe {
            let size = size_of_val(pcm) as u32;
            let buffer = MFCreateMemoryBuffer(size)?;
            let mut data = ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, data, size as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(size)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(self.fed * BLOCK as i64 * SECOND / RATE as i64)?;
            sample.SetSampleDuration(BLOCK as i64 * SECOND / RATE as i64)?;
            self.mft.ProcessInput(0, &sample, 0)?;
            self.fed += 1;
            loop {
                let mut out = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(Some(self.out.clone())), ..Default::default() }];
                let done = self.mft.ProcessOutput(0, &mut out, &mut 0);
                ManuallyDrop::drop(&mut out[0].pSample);
                ManuallyDrop::drop(&mut out[0].pEvents);
                match done {
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    done => done?,
                }
                let buffer = self.out.GetBufferByIndex(0)?;
                let (mut data, mut len) = (ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let packet = Arc::from(slice::from_raw_parts(data, len as usize));
                buffer.Unlock()?;
                buffer.SetCurrentLength(0)?;
                if self.quiet == SETTLED {
                    self.silence.clone_from(&packet);
                }
                on_packet(self.next, packet);
                self.next += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    #[test]
    fn silence_is_reused_without_losing_a_block() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).unwrap();
            MFStartup(MF_VERSION, MFSTARTUP_LITE).unwrap();
        }
        let (mut aac, mut packets) = (Aac::new(100).unwrap(), Vec::new());
        let tone: [[i16; 2]; BLOCK] = std::array::from_fn(|i| [((i as f32 * 0.1).sin() * 9000.0) as i16; 2]);
        for n in 0..90 {
            let pcm = if (30..60).contains(&n) { &[[0; 2]; BLOCK] } else { &tone };
            aac.encode(pcm, |block, data| packets.push((block, data))).unwrap();
        }
        assert!(packets.iter().map(|p| p.0).eq(100..100 + packets.len() as i64));
        assert!(packets.len() >= 87 && aac.fed == 90 - 22, "{} packets from {} blocks", packets.len(), aac.fed);
        assert!(Arc::ptr_eq(&packets[45].1, &packets[55].1) && packets[20].1 != packets[45].1 && packets[80].1 != packets[45].1);
    }
}
