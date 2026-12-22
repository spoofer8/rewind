//! Times playback without a window or sound: `play <libmpv-2.dll> <clip> <hwdec>...`
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use rewind::player::Player;
    use std::{path::Path, thread::sleep, time::*};
    let args: Vec<String> = std::env::args().collect();
    for hwdec in &args[3..] {
        let options = [("vo", "null"), ("ao", "null"), ("hwdec", hwdec.as_str()), ("pause", "yes"), ("keep-open", "yes")];
        let p = Player::new(Path::new(&args[1]), &options)?;
        let wait = |done: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !done() && t.elapsed() < Duration::from_secs(5) {
                sleep(Duration::from_millis(1));
                p.update();
            }
            t.elapsed().as_millis()
        };
        p.load(Path::new(&args[2]))?;
        let open = wait(&|| p.number("time-pos").is_some());
        p.set("lavfi-complex", "[aid1]volume=1[a];[aid2]volume=0.5[b];[a][b]amix=inputs=2:normalize=0[ao]")?;
        let seek = |to: f64, exact| {
            p.seek(to, exact);
            wait(&|| !p.is_seeking())
        };
        let exact = [10.0, 21.7, 5.25, 28.1].map(|t| seek(t, true));
        let keyframe = [11.0, 20.7, 6.25, 27.1].map(|t| seek(t, false));
        seek(1.0, true);
        let from = p.position();
        p.set("pause", "no")?;
        let t = Instant::now();
        wait(&|| t.elapsed() > Duration::from_secs(3));
        let played = p.position() - from;
        println!("{hwdec}: uses {:?}, open {open} ms, exact {exact:?} ms, keyframe {keyframe:?} ms, played {played:.2} s of 3", p.get("hwdec-current"));
    }
    Ok(())
}
