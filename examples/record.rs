//! Buffers the screen, then saves a replay and a short recording: `record <buffer seconds> <out folder> [monitor] [game] [voice] [mic] [other]`
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use rewind::{recorder::Recorder, video};
    use std::{path::PathBuf, thread::{scope, sleep}, time::*};
    let args: Vec<String> = std::env::args().collect();
    let seconds: u32 = args[1].parse()?;
    let folder = PathBuf::from(&args[2]);
    let monitor = args.get(3).map_or(Ok(String::new()), |m| Ok::<_, anyhow::Error>(video::monitors()?.swap_remove(m.parse()?).id))?;
    let settings = video::Settings { monitor, fps: 60, bitrate: 60_000_000 };
    let sound = std::array::from_fn(|i| args.get(4 + i).cloned().unwrap_or_default());
    let recorder = Recorder::new(settings.fps, seconds);
    scope(|s| {
        s.spawn(|| {
            // Run past the buffer length to prove that old video is dropped.
            sleep(Duration::from_secs(seconds as u64 + 6));
            println!("holding {:.1} MB", recorder.held() as f64 / 1e6);
            let started = Instant::now();
            let recording = recorder.start_recording(folder.join("recording.mp4"));
            let replay = recorder.save_replay(folder.join("replay.mp4")).and_then(|r| recorder.finish(r));
            println!("replay: {replay:?} in {:?}", started.elapsed());
            sleep(Duration::from_secs(4));
            println!("recording: {:?}", recording.and_then(|r| recorder.finish(r)));
            recorder.stop();
        });
        recorder.run(&settings, &sound)
    })
}
