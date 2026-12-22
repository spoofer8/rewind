//! Captures apps and audio devices, sorts them into lanes, and mixes and encodes those on the shared clock.

use crate::aac::Aac;
use crate::video::{SECOND, now, wide};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::sync_channel;
use std::{mem::ManuallyDrop, ptr, slice, thread, time::Duration};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId};
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, PWSTR, Ref, implement};

pub const RATE: u32 = 48_000;
/// Samples per AAC packet.
pub const BLOCK: usize = 1024;
/// AAC-LC, 48 kHz, stereo.
pub const CONFIG: [u8; 2] = [0x11, 0x90];
pub const LANES: [&str; 5] = ["Mix", "Game", "Voice chat", "Microphone", "Other"];
const MIX: usize = 0;
const GAME: usize = 1;
const VOICE: usize = 2;
const MIC: usize = 3;
const OTHER: usize = 4;

const VOICE_APPS: [&str; 8] = ["discord", "discordptb", "discordcanary", "ts3client_win64", "teamspeak", "mumble", "vesktop", "guilded"];
const NOT_GAMES: [&str; 14] = [
    "chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc", "zen", "vlc", "mpv", "spotify", "explorer", "obs64", "rewind",
];
/// Plays every other app's sound again, so capturing it would double them all.
const MIXER: &str = "voicemeeter";
const GAME_FOLDERS: [&str; 5] = [r"\steamapps\common\", r"\epic games\", r"\xboxgames\", r"\riot games\", r"\ea games\"];

/// How far behind live the lanes are encoded, so late audio still lands in its place.
const DELAY: i64 = RATE as i64 / 5;
const RING: usize = RATE as usize * 2; // two seconds
/// How often everything is looked at again, even if no app or device seems to have changed.
const RECHECK: i64 = 5 * SECOND;
/// The setting for a lane that stays silent.
pub const OFF: &str = "off";

pub struct Packet {
    pub lane: usize,
    /// Position on the shared clock, counted in blocks. Every lane has every block.
    pub block: i64,
    pub data: std::sync::Arc<[u8]>,
}

fn sample_at(time: i64) -> i64 {
    time / 625 * 3 // 48 kHz over 10 MHz
}

/// `choices` says where each lane after the mix comes from, see [`crate::config::Config::audio`].
pub fn run(choices: &[String; 4], stop: &AtomicBool, mut on_packet: impl FnMut(Packet)) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
    }
    let mut block = sample_at(now()) / BLOCK as i64;
    let mut encoders = LANES.iter().map(|_| Aac::new(block)).collect::<Result<Vec<_>>>()?;
    let mut rings = vec![vec![[0f32; 2]; RING]; LANES.len()];
    let mut sources = Sources::new()?;
    let mut next_scan = 0;
    while !stop.load(Relaxed) {
        if now() >= next_scan {
            let problem = sources.refresh(choices).err().map(|e| format!("{e:#}")).unwrap_or_default();
            if problem != sources.problem && !problem.is_empty() {
                crate::background::log(&format!("Sound: {problem}"));
            }
            sources.problem = problem;
            next_scan = now() + SECOND;
        }
        let (done, before) = (block * BLOCK as i64, sources.all.len());
        sources.all.retain_mut(|s| {
            let lane = s.lane;
            s.read(|at, frame| {
                if at >= done && at < done + RING as i64 {
                    for l in [lane, MIX] {
                        let slot = &mut rings[l][at as usize % RING];
                        slot[0] += frame[0];
                        slot[1] += frame[1];
                    }
                }
            })
            .is_ok()
        });
        if sources.all.len() < before {
            sources.recheck = 0;
        }
        while (block + 1) * BLOCK as i64 + DELAY < sample_at(now()) {
            let start = block as usize * BLOCK;
            for (lane, ring) in rings.iter_mut().enumerate() {
                let mut pcm = [[0i16; 2]; BLOCK];
                for (i, out) in pcm.iter_mut().enumerate() {
                    let frame = std::mem::take(&mut ring[(start + i) % RING]);
                    *out = frame.map(|v| (v * 32767.0) as i16); // `as` saturates
                }
                encoders[lane].encode(&pcm, |block, data| on_packet(Packet { lane, block, data }))?;
            }
            block += 1;
        }
        thread::sleep(Duration::from_millis(40)); // well within DELAY
    }
    Ok(())
}

struct Sources {
    devices: IMMDeviceEnumerator,
    /// The active outputs' ids and the sessions on them. Opening these is slow, so they are kept.
    outputs: Vec<(String, IAudioSessionManager2)>,
    all: Vec<Source>,
    games: HashSet<u32>,
    /// What the last full look was based on: sessions by output, the app in front and the default microphone.
    seen: (BTreeSet<(usize, u32)>, Option<u32>, Option<String>),
    recheck: i64,
    problem: String,
}

impl Sources {
    fn new() -> Result<Self> {
        let devices = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        Ok(Self { devices, outputs: Vec::new(), all: Vec::new(), games: HashSet::new(), seen: Default::default(), recheck: 0, problem: String::new() })
    }

    /// Runs every second, so it only does the expensive part when something changed.
    fn refresh(&mut self, choices: &[String; 4]) -> Result<()> {
        let due = now() >= self.recheck;
        if due {
            self.outputs = outputs(&self.devices)?;
        }
        let mic = unsafe { self.devices.GetDefaultAudioEndpoint(eCapture, eCommunications) }.and_then(|d| id_of(&d)).ok();
        let seen = (sessions(&self.outputs), fullscreen_app(), mic);
        if !due && seen == self.seen {
            return match self.problem.as_str() {
                "" => Ok(()),
                same => bail!("{same}"),
            };
        }
        self.recheck = now() + RECHECK;
        let processes = processes()?;
        self.games.retain(|pid| processes.contains_key(pid));
        self.games.extend(seen.1);

        // A chosen output already has the sound of the apps that play on it.
        let on_chosen = |(i, _): &&(usize, u32)| choices.contains(&self.outputs[*i].0);
        let heard: HashSet<u32> = seen.0.iter().filter(on_chosen).map(|s| s.1).collect();
        let mut apps: HashSet<u32> = seen.0.iter().map(|s| s.1).filter(|pid| processes.contains_key(pid)).collect();
        // Capturing an app includes everything it launched, so a launcher would double its game's audio.
        for pid in apps.clone() {
            let mut at = pid;
            for _ in 0..32 {
                let Some((parent, _)) = processes.get(&at) else { break };
                at = *parent;
                if at != pid {
                    apps.remove(&at);
                }
            }
        }
        let mut wanted = Vec::new();
        for pid in apps {
            let name = &processes[&pid].1;
            let lane = lane_of(pid, name, &self.games);
            if choices[lane - 1].is_empty() && !heard.contains(&pid) && !name.starts_with(MIXER) {
                wanted.push((Origin::App(pid), lane));
            }
        }
        for (lane, choice) in (1..).zip(choices) {
            let id = if lane == MIC && choice.is_empty() { seen.2.as_ref() } else { Some(choice) };
            if let Some(id) = id.filter(|id| !id.is_empty() && *id != OFF) {
                wanted.push((Origin::Device(id.clone(), lane), lane));
            }
        }
        self.seen = seen;

        self.all.retain_mut(|s| match wanted.iter().position(|w| w.0 == s.origin) {
            Some(i) => {
                s.lane = wanted.swap_remove(i).1;
                true
            }
            None => false,
        });
        let mut done = Ok(());
        for (origin, lane) in wanted {
            let is_app = matches!(origin, Origin::App(_));
            match open(&self.devices, &origin).and_then(|(client, flags)| Source::start(client, origin, lane, flags)) {
                Ok(s) => self.all.push(s),
                Err(_) if is_app => {} // it just closed, or Windows protects it
                Err(e) => done = Err(e.context(format!("{} device", LANES[lane]))),
            }
        }
        done
    }
}

fn lane_of(pid: u32, exe: &str, games: &HashSet<u32>) -> usize {
    if VOICE_APPS.contains(&exe) {
        VOICE
    } else if NOT_GAMES.contains(&exe) {
        OTHER
    } else if games.contains(&pid) || path_of(pid).is_some_and(|p| GAME_FOLDERS.iter().any(|f| p.contains(f))) {
        GAME
    } else {
        OTHER
    }
}

/// Every process: id to (parent id, lowercase name without `.exe`).
fn processes() -> Result<HashMap<u32, (u32, String)>> {
    let mut all = HashMap::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut e).is_ok();
        while more {
            let name = wide(&e.szExeFile).to_lowercase();
            all.insert(e.th32ProcessID, (e.th32ParentProcessID, name.trim_end_matches(".exe").to_owned()));
            more = Process32NextW(snapshot, &mut e).is_ok();
        }
        CloseHandle(snapshot)?;
    }
    Ok(all)
}

fn path_of(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut text, mut len) = ([0u16; 1024], 1024);
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(text.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        found.ok().map(|()| wide(&text).to_lowercase())
    }
}

/// The app in front, if it covers its whole monitor.
fn fullscreen_app() -> Option<u32> {
    unsafe {
        let window = GetForegroundWindow();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info).ok().ok()?;
        let mut r = RECT::default();
        GetWindowRect(window, &mut r).ok()?;
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        (r == info.rcMonitor && pid != 0).then_some(pid)
    }
}

fn id_of(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as *const _));
        Ok(text)
    }
}

fn outputs(devices: &IMMDeviceEnumerator) -> Result<Vec<(String, IAudioSessionManager2)>> {
    unsafe {
        let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let open = |i| -> windows::core::Result<_> {
            let device = all.Item(i)?;
            Ok((id_of(&device)?, device.Activate(CLSCTX_ALL, None)?))
        };
        Ok((0..all.GetCount()?).filter_map(|i| open(i).ok()).collect())
    }
}

/// Apps with an audio session on each output, playing or not, so their first sound is not missed.
fn sessions(outputs: &[(String, IAudioSessionManager2)]) -> BTreeSet<(usize, u32)> {
    let mut found = BTreeSet::new();
    let ours = std::process::id();
    for (i, (_, manager)) in outputs.iter().enumerate() {
        let mut add = || -> windows::core::Result<()> {
            unsafe {
                let sessions = manager.GetSessionEnumerator()?;
                for j in 0..sessions.GetCount()? {
                    let Ok(session) = sessions.GetSession(j) else { continue };
                    if session.GetState()? != AudioSessionStateExpired {
                        // Process 0 is Windows' own sounds, which cannot be captured per app.
                        let pid = session.cast::<IAudioSessionControl2>()?.GetProcessId().unwrap_or(0);
                        found.extend((pid != 0 && pid != ours).then_some((i, pid)));
                    }
                }
            }
            Ok(())
        };
        let _ = add(); // an output that was just unplugged
    }
    found
}

pub struct Device {
    pub id: String,
    pub name: String,
    pub is_input: bool,
}

/// Every device that can be chosen for a lane.
pub fn devices() -> Result<Vec<Device>> {
    let mut found = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // the window's thread usually has done this
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        for flow in [eRender, eCapture] {
            let all = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..all.GetCount()? {
                let device = all.Item(i)?;
                let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                found.push(Device { id: id_of(&device)?, name, is_input: flow == eCapture });
            }
        }
    }
    Ok(found)
}

/// An app's or a device's sound, and the flags it has to be started with.
fn open(devices: &IMMDeviceEnumerator, origin: &Origin) -> Result<(IAudioClient, u32)> {
    match origin {
        Origin::App(pid) => Ok((open_app(*pid)?, AUDCLNT_STREAMFLAGS_LOOPBACK)),
        Origin::Device(id, _) => unsafe {
            let device = devices.GetDevice(&HSTRING::from(id))?;
            let is_output = device.cast::<IMMEndpoint>()?.GetDataFlow()? == eRender;
            Ok((device.Activate(CLSCTX_ALL, None)?, if is_output { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 }))
        },
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(std::sync::mpsc::SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

fn open_app(pid: u32) -> Result<IAudioClient> {
    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS { ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, ..Default::default() };
        params.Anonymous.ProcessLoopbackParams =
            AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE };
        // Never dropped: clearing it would free `params`, which lives on the stack.
        let mut variant = ManuallyDrop::new(PROPVARIANT::default());
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB { cbSize: size_of_val(&params) as u32, pBlobData: &mut params as *mut _ as *mut u8 };

        let (sender, finished) = sync_channel(1);
        let handler: IActivateAudioInterfaceCompletionHandler = Activated(sender).into();
        let operation = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*variant), &handler)?;
        finished.recv_timeout(Duration::from_secs(2)).context("audio activation timed out")?;
        let (mut result, mut client): (HRESULT, Option<IUnknown>) = (E_FAIL, None);
        operation.GetActivateResult(&mut result, &mut client)?;
        result.ok()?;
        Ok(client.context("no audio client")?.cast()?)
    }
}

#[derive(PartialEq)]
enum Origin {
    App(u32),
    /// A device's id, and the lane that wants it.
    Device(String, usize),
}

struct Source {
    origin: Origin,
    lane: usize,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    next: i64,
}

impl Source {
    fn start(client: IAudioClient, origin: Origin, lane: usize, flags: u32) -> Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: 3, // 32-bit float
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SECOND, 0, &format, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { origin, lane, client, capture, next: 0 })
        }
    }

    fn read(&mut self, mut each: impl FnMut(i64, [f32; 2])) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags, mut time) = (ptr::null_mut(), 0, 0, 0);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut time))?;
                let stamped = if time == 0 || flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                    sample_at(now()) - frames as i64
                } else {
                    sample_at(time as i64)
                };
                // Follow the sample count, which is smooth, until it is clearly out of step with the clock.
                if (stamped - self.next).abs() > RATE as i64 / 50 {
                    self.next = stamped;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                    for (i, f) in slice::from_raw_parts(data as *const [f32; 2], frames as usize).iter().enumerate() {
                        each(self.next + i as i64, *f);
                    }
                }
                self.next += frames as i64;
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}
