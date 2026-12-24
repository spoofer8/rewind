//! Settings, kept as `key = value` lines so they can be edited by hand.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub folder: PathBuf,
    /// Windows' name for the monitor to record; empty is the primary one.
    pub monitor: String,
    pub seconds: u32,
    pub fps: u32,
    pub mbps: u32,
    /// Where the game, voice chat, microphone and other tracks come from: empty is automatic, `off` is silence, anything else
    /// is Windows' id of an audio device.
    pub audio: [String; 4],
    pub save_key: String,
    pub record_key: String,
    pub open_key: String,
    pub tags: Vec<crate::tags::Tag>,
    pub autostart: bool,
    pub fireshare: String,
    /// How much shows through the clip window, in percent.
    pub translucency: u32,
    /// No path means the built-in hitmarker.
    pub replay_sound: Option<PathBuf>,
}

const AUDIO: [&str; 4] = ["game_audio", "voice_audio", "mic_audio", "other_audio"];

pub fn is_wave_path(path: &Path) -> bool {
    path.is_absolute() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
}

impl Default for Config {
    fn default() -> Self {
        let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).unwrap_or_default();
        Self {
            folder: Path::new(&home).join("Videos").join("Rewind"),
            monitor: String::new(),
            seconds: 60,
            fps: 60,
            mbps: 60,
            audio: Default::default(),
            save_key: "Alt+F10".into(),
            record_key: "Alt+F9".into(),
            open_key: "Alt+Z".into(),
            tags: Vec::new(),
            autostart: true,
            fireshare: String::new(),
            translucency: 25,
            replay_sound: None,
        }
    }
}

/// Where settings, the log and clip edits live.
pub fn dir() -> PathBuf {
    env::var_os("REWIND_DIR").map_or_else(|| Path::new(&env::var_os("APPDATA").unwrap_or_default()).join("rewind"), PathBuf::from)
}

impl Config {
    pub fn load() -> Self {
        fs::read_to_string(dir().join("config.ini")).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        fs::create_dir_all(dir())?;
        replace(&dir().join("config.ini"), self.to_text().as_bytes())
    }

    /// Unknown keys and unusable values are ignored, so a bad edit never stops the recorder.
    fn parse(text: &str) -> Self {
        let mut c = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let v = value.trim();
            let number = |old: u32, min, max| v.parse().map_or(old, |n: u32| n.clamp(min, max));
            let key = key.trim();
            if let Some(i) = AUDIO.iter().position(|a| *a == key) {
                c.audio[i] = v.into();
            }
            match key {
                "tag" if c.tags.len() < crate::tags::LIMIT => c.tags.extend(crate::tags::Tag::decode(v)),
                "folder" if Path::new(v).is_absolute() => c.folder = v.into(),
                "monitor" => c.monitor = v.into(),
                "seconds" => c.seconds = number(c.seconds, 5, 1200),
                "fps" => c.fps = number(c.fps, 24, 120),
                "mbps" => c.mbps = number(c.mbps, 5, 200),
                "save_key" if hotkey(v).is_some() => c.save_key = v.into(),
                "record_key" if hotkey(v).is_some() => c.record_key = v.into(),
                "open_key" if hotkey(v).is_some() => c.open_key = v.into(),
                "autostart" => c.autostart = v == "true",
                "fireshare" if v.starts_with("https://") => c.fireshare = v.trim_end_matches('/').into(),
                "replay_sound" if is_wave_path(Path::new(v)) => c.replay_sound = Some(v.into()),
                "translucency" => c.translucency = number(c.translucency, 0, 90),
                _ => {}
            }
        }
        c
    }

    fn to_text(&self) -> String {
        let Self { folder, monitor, seconds, fps, mbps, audio, save_key, record_key, open_key, autostart, fireshare, translucency, replay_sound, tags } = self;
        let tags: String = tags.iter().map(|t| format!("tag = {}\n", t.encode())).collect();
        let sound = replay_sound.as_deref().unwrap_or(Path::new("")).display();
        let audio: String = AUDIO.iter().zip(audio).map(|(key, device)| format!("{key} = {device}\n")).collect();
        format!(
            "folder = {}\nmonitor = {monitor}\nseconds = {seconds}\nfps = {fps}\nmbps = {mbps}\nsave_key = {save_key}\n\
             record_key = {record_key}\nopen_key = {open_key}\nautostart = {autostart}\nfireshare = {fireshare}\n\
             translucency = {translucency}\nreplay_sound = {sound}\n{audio}{tags}",
            folder.display()
        )
    }

    /// Whether the recorder can carry on with these settings instead of starting again, which clears the replay.
    pub fn same_capture(&self, other: &Self) -> bool {
        let parts = |c: &Self| (c.monitor.clone(), c.seconds, c.fps, c.mbps, c.audio.clone());
        parts(self) == parts(other)
    }
}

/// Writes a file so that a crash leaves either the old or the new contents.
pub fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    fs::write(&new, data)?;
    fs::rename(new, path)
}

/// Names for Windows' key codes, besides letters, digits and F keys. Any other key is `Key` and its code.
const KEYS: [(&str, u32); 36] = [
    ("Backspace", 0x08),
    ("Tab", 0x09),
    ("Enter", 0x0D),
    ("Pause", 0x13),
    ("Space", 0x20),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("End", 0x23),
    ("Home", 0x24),
    ("Left", 0x25),
    ("Up", 0x26),
    ("Right", 0x27),
    ("Down", 0x28),
    ("PrintScreen", 0x2C),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("Num0", 0x60),
    ("Num1", 0x61),
    ("Num2", 0x62),
    ("Num3", 0x63),
    ("Num4", 0x64),
    ("Num5", 0x65),
    ("Num6", 0x66),
    ("Num7", 0x67),
    ("Num8", 0x68),
    ("Num9", 0x69),
    ("NumTimes", 0x6A),
    ("NumPlus", 0x6B),
    ("NumMinus", 0x6D),
    ("NumDot", 0x6E),
    ("NumSlash", 0x6F),
    ("ScrollLock", 0x91),
    ("MediaNext", 0xB0),
    ("MediaPrevious", 0xB1),
    ("MediaStop", 0xB2),
    ("MediaPlay", 0xB3),
];

pub const MODIFIERS: [(&str, u32); 4] = [("Ctrl", 2), ("Alt", 1), ("Shift", 4), ("Win", 8)];

/// Keys that type or move the cursor would stop working in every program without Alt, Ctrl or Win.
fn usable(modifiers: u32, code: u32) -> bool {
    modifiers & !4 != 0 || matches!(code, 0x13 | 0x2C | 0x2D | 0x70..=0x87 | 0x91 | 0xA6..=0xB7)
}

/// The opposite of [`hotkey`]. `None` if the combination cannot be used.
pub fn hotkey_name(modifiers: u32, code: u32) -> Option<String> {
    let mut name: String = MODIFIERS.iter().filter(|(_, flag)| modifiers & flag != 0).map(|(name, _)| format!("{name}+")).collect();
    name += &match code {
        0x30..=0x39 | 0x41..=0x5A => char::from(code as u8).to_string(),
        0x70..=0x87 => format!("F{}", code - 0x6F),
        _ => KEYS.iter().find(|k| k.1 == code).map_or(format!("Key{code}"), |k| k.0.into()),
    };
    usable(modifiers, code).then_some(name)
}

/// Reads "Ctrl+Shift+F9" into Windows' modifier flags and key code.
pub fn hotkey(text: &str) -> Option<(u32, u32)> {
    let mut keys: Vec<String> = text.split('+').map(|k| k.trim().to_uppercase()).collect();
    let key = keys.pop()?;
    let mut modifiers = 0;
    for k in &keys {
        modifiers |= MODIFIERS.iter().find(|m| m.0.eq_ignore_ascii_case(k))?.1;
    }
    let number = |text: &str, max: u32| text.parse().ok().filter(|n| (1..=max).contains(n));
    let code = match key.as_bytes() {
        [c @ (b'A'..=b'Z' | b'0'..=b'9')] => *c as u32,
        _ => (KEYS.iter().find(|k| k.0.eq_ignore_ascii_case(&key)).map(|k| k.1))
            .or_else(|| Some(0x6F + number(key.strip_prefix('F')?, 24)?))
            .or_else(|| number(key.strip_prefix("KEY")?, 254))?,
    };
    usable(modifiers, code).then_some((modifiers, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_bad_edits() {
        let folder = if cfg!(windows) { r"D:\CLIPS" } else { "/clips" };
        let c = Config { folder: folder.into(), monitor: r"\\.\DISPLAY2".into(), seconds: 90, autostart: false, ..Default::default() };
        let c = Config { audio: ["off".into(), "{0.0.0.00000000}.{ab-c}".into(), "".into(), "".into()], translucency: 0, ..c };
        assert!(Config::default().fireshare.is_empty());
        assert_eq!(Config::parse(&c.to_text()), c);
        assert_eq!(Config::parse("fireshare = https://example.invalid/").fireshare, "https://example.invalid");
        assert!(c.same_capture(&Config { save_key: "F8".into(), translucency: 9, ..c.clone() }));
        assert!(!c.same_capture(&Config { audio: Default::default(), ..c.clone() }));
        let bad = Config::parse("seconds = 0\nmbps = lots\nfolder = clips\nfireshare = http://x\nsave_key = A\nnonsense\n");
        assert_eq!(bad, Config { seconds: 5, ..Default::default() });
    }

    #[test]
    fn replay_alert_is_optional_and_never_restarts_capture() {
        let old = Config::parse("replay_sound = relative.wav");
        assert!(old.replay_sound.is_none());
        let path = if cfg!(windows) { r"D:\sounds\clip = saved.WAV" } else { "/sounds/clip = saved.WAV" };
        let custom = Config { replay_sound: Some(path.into()), ..old.clone() };
        assert_eq!(Config::parse(&custom.to_text()).replay_sound, custom.replay_sound);
        assert!(old.same_capture(&custom));
        assert!(!is_wave_path(&Path::new(path).with_extension("exe")));
    }

    #[test]
    fn tagged_settings_round_trip() {
        let c = Config::parse(r#"tag = ["音 = Audio","Alt+F8",[12,23,34]]"#);
        assert_eq!(c.tags.len(), 1);
        assert_eq!(Config::parse(&c.to_text()), c);
        assert!(Config::parse("").tags.is_empty());
    }

    #[test]
    fn hotkeys() {
        assert_eq!(hotkey("Alt+F10"), Some((1, 0x79)));
        assert_eq!(hotkey("ctrl + shift + z"), Some((6, 0x5A)));
        assert_eq!(hotkey("F8"), Some((0, 0x77)));
        assert_eq!(hotkey("Alt+numplus"), Some((1, 0x6B)));
        for bad in ["", "Z", "Shift+Z", "Alt+", "Alt+F25", "Hyper+F1", "Space", "Num1", "Alt+Key0", "Alt+Key999"] {
            assert_eq!(hotkey(bad), None, "{bad}");
        }
        // Whatever can be recorded can be read back.
        for (modifiers, code) in (0..16).flat_map(|m| (1..255).map(move |c| (m, c))) {
            if let Some(name) = hotkey_name(modifiers, code) {
                assert_eq!(hotkey(&name), Some((modifiers, code)), "{name}");
            }
        }
    }
}
