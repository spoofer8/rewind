//! Screen capture and hardware H.264 encoding. Frames stay on the GPU from capture to bitstream.
#![allow(non_upper_case_globals)] // Media Foundation's event names, used as match patterns

use anyhow::{Context, Result, bail};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, sync_channel};
use std::{mem::ManuallyDrop, ptr, thread, time::Duration};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, LUID, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

/// Length of one second on the clock shared by video and audio (100 ns units since boot).
pub const SECOND: i64 = 10_000_000;

/// Clips can only start at a keyframe, and jumping around in them is faster with many. More would cost sharpness.
const KEYS_PER_SECOND: i64 = 2;

pub(crate) mod focus;
pub const FOLLOW: &str = "follow-focus";

pub struct Settings {
    /// A [`Monitor::id`]. The primary monitor is used if it is not connected.
    pub monitor: String,
    pub fps: u32,
    pub bitrate: u32,
}

pub struct Format {
    pub width: u32,
    pub height: u32,
    pub encoder: String,
}

pub struct Packet {
    /// Annex B H.264.
    pub data: Vec<u8>,
    /// Position on the shared clock, counted in frames.
    pub frame: i64,
    pub key: bool,
}

pub struct Monitor {
    adapter: IDXGIAdapter1,
    handle: HMONITOR,
    pub id: String,
    pub name: String,
    pub primary: bool,
}

pub fn now() -> i64 {
    let (mut count, mut rate) = (0, 0);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut rate);
    }
    (count as i128 * SECOND as i128 / rate as i128) as i64
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let mut found = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            let gpu = wide(&adapter.GetDesc1()?.Description);
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                let d = output.GetDesc()?;
                let r = d.DesktopCoordinates;
                found.push(Monitor {
                    adapter: adapter.clone(),
                    handle: d.Monitor,
                    id: wide(&d.DeviceName),
                    name: format!("{}x{} on {gpu}", r.right - r.left, r.bottom - r.top),
                    primary: r.left == 0 && r.top == 0,
                });
            }
        }
    }
    Ok(found)
}

pub fn wide(s: &[u16]) -> String {
    String::from_utf16_lossy(s.split(|&c| c == 0).next().unwrap_or_default())
}

/// Records until `stop` is set. `on_start` gets the chosen format, then `on_packet` every frame.
pub fn run(
    settings: &Settings,
    stop: &AtomicBool,
    on_start: impl FnOnce(&Format),
    on_packet: impl FnMut(Packet) + Send,
) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
    }
    let mut all = monitors()?;
    let pick = all.iter().position(|m| m.id == settings.monitor).or_else(|| all.iter().position(|m| m.primary));
    let monitor = all.swap_remove(pick.context("No monitor is connected")?);
    let gpu = Gpu::new(&monitor)?;

    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor.handle)? };
    let follow = settings.monitor == FOLLOW;
    let mut active = monitor.handle;
    let mut size = item.Size()?;
    let (width, height) = output_size(size);
    let encoder = Encoder::new(&gpu, width, height, settings)?;
    on_start(&Format { width, height, encoder: encoder.name.clone() });

    let (arrived, frames) = sync_channel(1);
    let start = |item: &GraphicsCaptureItem, size| -> Result<_> {
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&gpu.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
        let signal = arrived.clone();
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = signal.try_send(());
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(item)?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetMinUpdateInterval(Duration::from_micros(500_000 / settings.fps as u64).try_into()?);
        session.StartCapture().context("Starting display capture")?;
        Ok((pool, session))
    };
    let (mut pool, mut session) = start(&item, size)?;
    if follow {
        focus::listen(Some(arrived.clone()));
        focus::DIRTY.store(true, Relaxed);
    }

    let (credit, credits) = sync_channel(64);
    let fps = settings.fps as i64;
    let result = thread::scope(|scope| {
        let output = scope.spawn(|| encoder.pump(credit, fps, on_packet));
        let result = (|| -> Result<()> {
            let mut converter = Converter::new(&gpu, size, width, height)?;
            let mut last: Option<Direct3D11CaptureFrame> = None;
            let mut deadline = std::time::Instant::now() + Duration::from_secs(1);
            let (mut last_slot, mut last_key) = (0, 0);
            let (mut checked, mut failed) = (std::time::Instant::now(), None);
            while !stop.load(Relaxed) && !output.is_finished() {
                if follow && focus::due(&mut checked) && let Some(next) = focus::current().filter(|m| *m != active) {
                    let switch = || -> Result<_> {
                        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(next)? };
                        let size = item.Size()?;
                        Ok((size, Converter::new(&gpu, size, width, height)?, start(&item, size)?))
                    };
                    match switch() {
                        Ok((new_size, new_converter, new)) => {
                            if let Some(frame) = last.take() { frame.Close()?; }
                            let _ = session.Close();
                            let _ = pool.Close();
                            (active, size, converter, (pool, session)) = (next, new_size, new_converter, new);
                            (last_key, failed) = (0, None);
                        }
                        // The old display goes on, and the next look tries again.
                        Err(e) => if failed.replace(next) != Some(next) {
                            crate::background::log(&format!("Display switch failed: {e:#}"));
                        },
                    }
                }
                // A still screen sends no frames, so repeat the last one each second to keep time moving.
                let time = match focus::receive(&frames, &pool, &mut last, &mut deadline)? {
                    Some(time) => time,
                    None => continue,
                };
                let Some(frame) = &last else { continue };
                let slot = (time as i128 * fps as i128 / SECOND as i128) as i64;
                if slot <= last_slot {
                    continue;
                }
                let now_size = frame.ContentSize()?;
                if now_size != size {
                    size = now_size;
                    last.take().unwrap().Close()?;
                    pool.Recreate(&gpu.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
                    converter = Converter::new(&gpu, size, width, height)?;
                    continue;
                }
                // By time, not frame count: a still screen has few frames, and the buffer can only be cut at keyframes.
                let key = slot - last_key >= fps / KEYS_PER_SECOND;
                if encoder.submit(&credits, slot * SECOND / fps, key, |out| converter.convert(frame, out))? {
                    last_slot = slot;
                    if key {
                        last_key = slot;
                    }
                }
            }
            Ok(())
        })();
        if follow { focus::listen(None); }
        let _ = session.Close();
        let _ = pool.Close();
        encoder.finish();
        drop(credits);
        let pumped = output.join().expect("encoder thread panicked");
        result.and(pumped)
    });
    result
}

/// H.264 needs even sizes and hardware encoders stop at 4096, so larger screens are scaled down.
fn output_size(s: SizeInt32) -> (u32, u32) {
    let scale = (4096.0 / s.Width.max(s.Height) as f64).min(1.0);
    let even = |v: i32| (v as f64 * scale) as u32 & !1;
    (even(s.Width), even(s.Height))
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
    luid: LUID,
}

impl Gpu {
    fn new(monitor: &Monitor) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                &monitor.adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.context("No Direct3D device")?;
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            Ok(Self {
                winrt: CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?,
                context: context.context("No Direct3D context")?,
                luid: monitor.adapter.GetDesc1()?.AdapterLuid,
                device,
            })
        }
    }
}

/// Scales and converts captured BGRA to the NV12 the encoder takes, on the GPU's video hardware.
struct Converter {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    list: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl Converter {
    fn new(gpu: &Gpu, from: SizeInt32, width: u32, height: u32) -> Result<Self> {
        let device: ID3D11VideoDevice = gpu.device.cast()?;
        let context: ID3D11VideoContext1 = gpu.context.cast()?;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: from.Width as u32,
            InputHeight: from.Height as u32,
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            ..Default::default()
        };
        let fit = (width as f64 / from.Width as f64).min(height as f64 / from.Height as f64);
        let (w, h) = ((from.Width as f64 * fit) as i32, (from.Height as f64 * fit) as i32);
        let (x, y) = ((width as i32 - w) / 2, (height as i32 - h) / 2);
        unsafe {
            let list = device.CreateVideoProcessorEnumerator(&desc)?;
            let processor = device.CreateVideoProcessor(&list, 0)?;
            context.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            context.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let target = RECT { left: x, top: y, right: x + w, bottom: y + h };
            context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&target));
            Ok(Self { device, context, list, processor })
        }
    }

    fn convert(&self, frame: &Direct3D11CaptureFrame, out: &IMFSample) -> Result<()> {
        unsafe {
            let from: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
            let buffer: IMFDXGIBuffer = out.GetBufferByIndex(0)?.cast()?;
            let mut to = None;
            buffer.GetResource(&ID3D11Texture2D::IID, &mut to as *mut _ as *mut _)?;
            let to: ID3D11Texture2D = to.context("No encoder texture")?;

            let (mut input, mut output) = (None, None);
            let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            self.device.CreateVideoProcessorInputView(&from, &self.list, &desc, Some(&mut input))?;
            let mut desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY, ..Default::default() };
            desc.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: buffer.GetSubresourceIndex()?, ArraySize: 1 };
            self.device.CreateVideoProcessorOutputView(&to, &self.list, &desc, Some(&mut output))?;

            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(input), ..Default::default() };
            let done = self.context.VideoProcessorBlt(&self.processor, &output.context("No output view")?, 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            Ok(done?)
        }
    }
}

struct Encoder {
    name: String,
    mft: IMFTransform,
    api: ICodecAPI,
    events: IMFMediaEventGenerator,
    samples: IMFVideoSampleAllocatorEx,
    frame_time: i64,
    _manager: IMFDXGIDeviceManager,
}

// Media Foundation hardware encoders are free-threaded: they must accept input and output calls from any thread.
unsafe impl Sync for Encoder {}

impl Encoder {
    fn new(gpu: &Gpu, width: u32, height: u32, s: &Settings) -> Result<Self> {
        unsafe {
            let (name, mft) = Self::find(gpu)?;
            let attributes = mft.GetAttributes()?;
            attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;

            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("No device manager")?;
            manager.ResetDevice(&gpu.device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            let api: ICodecAPI = mft.cast()?;
            let set = |key, value: u32| api.SetValue(&key, &VARIANT::from(value));
            set(CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32)?;
            set(CODECAPI_AVEncCommonMeanBitRate, s.bitrate)?;
            set(CODECAPI_AVEncCommonMaxBitRate, s.bitrate / 2 * 3)?;
            set(CODECAPI_AVEncMPVGOPSize, s.fps / KEYS_PER_SECOND as u32)?;
            // Not every driver has this setting; those that lack it do not use B-frames by default.
            let _ = set(CODECAPI_AVEncMPVDefaultBPictureCount, 0);

            let video_type = |format| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &format)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, (width as u64) << 32 | height as u64)?;
                t.SetUINT64(&MF_MT_FRAME_RATE, (s.fps as u64) << 32 | 1)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let output = video_type(MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, s.bitrate)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            mft.SetOutputType(0, &output, 0).context("The encoder refused this size or frame rate")?;
            let input = video_type(MFVideoFormat_NV12)?;
            mft.SetInputType(0, &input, 0)?;

            let mut samples = None;
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut samples as *mut _ as *mut _)?;
            let samples: IMFVideoSampleAllocatorEx = samples.context("No sample allocator")?;
            samples.SetDirectXManager(&manager)?;
            let mut options = None;
            MFCreateAttributes(&mut options, 2)?;
            let options = options.context("No attributes")?;
            options.SetUINT32(&MF_SA_D3D11_BINDFLAGS, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32)?;
            options.SetUINT32(&MF_SA_D3D11_USAGE, D3D11_USAGE_DEFAULT.0 as u32)?;
            samples.InitializeSampleAllocatorEx(4, 12, &options, &input)?;

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { name, events: mft.cast()?, mft, api, samples, frame_time: SECOND / s.fps as i64, _manager: manager })
        }
    }

    /// The H.264 encoder of the GPU that drives the monitor, whichever vendor made it.
    unsafe fn find(gpu: &Gpu) -> Result<(String, IMFTransform)> {
        unsafe {
            let mut filter = None;
            MFCreateAttributes(&mut filter, 1)?;
            let filter = filter.context("No attributes")?;
            let luid = std::slice::from_raw_parts(&gpu.luid as *const LUID as *const u8, size_of::<LUID>());
            filter.SetBlob(&MFT_ENUM_ADAPTER_LUID, luid)?;
            let wanted = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let (mut list, mut count) = (ptr::null_mut(), 0);
            MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(&wanted), &filter, &mut list, &mut count)?;
            let found: Vec<IMFActivate> = (0..count as usize).filter_map(|i| ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as *const _));
            for a in &found {
                if let Ok(mft) = a.ActivateObject::<IMFTransform>() {
                    let (mut text, mut len) = (windows::core::PWSTR::null(), 0);
                    a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len)?;
                    let name = text.to_string()?;
                    CoTaskMemFree(Some(text.0 as *const _));
                    return Ok((name, mft));
                }
            }
            bail!("This GPU has no hardware H.264 encoder")
        }
    }

    /// Returns false if the encoder is too busy, which drops the frame instead of stalling the game.
    fn submit(&self, credits: &Receiver<()>, time: i64, key: bool, fill: impl FnOnce(&IMFSample) -> Result<()>) -> Result<bool> {
        if credits.recv_timeout(Duration::from_millis(50)).is_err() {
            return Ok(false);
        }
        unsafe {
            let sample = self.samples.AllocateSample()?;
            fill(&sample)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(self.frame_time)?;
            if key {
                self.api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32))?;
            }
            self.mft.ProcessInput(0, &sample, 0)?;
        }
        Ok(true)
    }

    fn finish(&self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
    }

    fn pump(&self, credit: std::sync::mpsc::SyncSender<()>, fps: i64, mut on_packet: impl FnMut(Packet)) -> Result<()> {
        loop {
            let event = unsafe { self.events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))? };
            match MF_EVENT_TYPE(unsafe { event.GetType()? } as i32) {
                METransformNeedInput => drop(credit.try_send(())),
                METransformDrainComplete => return Ok(()),
                METransformHaveOutput => {
                    if let Some(sample) = self.output()? {
                        on_packet(packet(&sample, fps)?);
                    }
                }
                MEError => unsafe { event.GetStatus()? }.ok().context("The encoder failed")?,
                _ => {}
            }
        }
    }

    fn output(&self) -> Result<Option<IMFSample>> {
        let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
        let mut status = 0;
        unsafe {
            let done = self.mft.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            ManuallyDrop::drop(&mut out[0].pEvents);
            match done {
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.mft.SetOutputType(0, &self.mft.GetOutputAvailableType(0, 0)?, 0)?;
                    Ok(None)
                }
                done => Ok(done.map(|()| sample)?),
            }
        }
    }
}

fn packet(sample: &IMFSample, fps: i64) -> Result<Packet> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut len) = (ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let copy = std::slice::from_raw_parts(data, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(Packet {
            data: copy,
            frame: (sample.GetSampleTime()? * fps + SECOND / 2) / SECOND,
            key: sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1,
        })
    }
}
