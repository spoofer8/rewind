//! A replay carries its label and colour in its name, independent of later shortcut edits.
use crate::config::{Config, hotkey};
use std::collections::HashSet;

pub const LIMIT: usize = 64;
#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub label: String,
    pub key: String,
    pub color: [u8; 3],
}

/// The label and colour in a clip's name.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub label: String,
    pub color: [u8; 3],
}

/// Characters Windows does not allow in a file's name.
fn unusable(name: &str) -> bool {
    name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) || name.chars().any(char::is_control)
}

fn valid_label(name: &str) -> bool {
    !name.is_empty() && name == name.trim() && name.chars().count() <= 32 && !name.contains(['[', ']']) && !unusable(name)
}

/// Why a clip cannot have this name.
pub fn name_problem(name: &str) -> Option<&'static str> {
    match name {
        "" => Some("Type a name"),
        _ if unusable(name) => Some("A name cannot have any of these: \\ / : * ? \" < > |"),
        // The recorder's own unfinished files, which the list hides.
        _ if name.ends_with(".part") => Some("A name cannot end with .part"),
        _ => None,
    }
}

impl Tag {
    pub fn new(existing: &[Self]) -> Self {
        let colors = [
            [96, 206, 236],
            [255, 190, 90],
            [232, 134, 200],
            [126, 231, 135],
            [170, 151, 255],
            [255, 122, 110],
        ];
        let color = colors
            .into_iter()
            .chain((0..=LIMIT).map(|i| [170, (i * 79) as u8, (i * 151) as u8]))
            .find(|rgb| !existing.iter().any(|t| t.color == *rgb))
            .unwrap();
        Self {
            label: String::new(),
            key: String::new(),
            color,
        }
    }

    pub fn encode(&self) -> String {
        serde_json::json!([self.label, self.key, self.color]).to_string()
    }

    pub fn decode(s: &str) -> Option<Self> {
        let (label, key, color): (String, String, [u8; 3]) = serde_json::from_str(s).ok()?;
        if !valid_label(&label) || key.len() > 64 || key.chars().any(char::is_control) {
            return None;
        }
        hotkey(&key)?;
        Some(Self { label, key, color })
    }

    pub fn badge(&self) -> Badge {
        Badge { label: self.label.clone(), color: self.color }
    }

    pub fn prefix(&self) -> String {
        join("Replay", Some(&self.badge()))
    }
}

/// Takes the badge out of a clip's name: "Replay [Audio #60CEEC] cut" becomes "Replay cut" and the badge.
pub fn split(name: &str) -> (String, Option<Badge>) {
    let badge = |(at, _): (usize, &str)| {
        let (body, after) = name[at + 1..].split_once(']')?;
        let (label, hex) = body.rsplit_once(" #")?;
        if !valid_label(label) || hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
        let rest = [name[..at].trim(), after.trim()].join(" ");
        Some((rest.trim().to_owned(), Some(Badge { label: label.into(), color: [r, g, b] })))
    };
    name.match_indices('[').find_map(badge).unwrap_or_else(|| (name.into(), None))
}

/// The opposite of [`split`].
pub fn join(name: &str, badge: Option<&Badge>) -> String {
    let Some(Badge { label, color: [r, g, b] }) = badge else { return name.into() };
    let badge = format!("[{label} #{r:02X}{g:02X}{b:02X}]");
    match name.strip_prefix("Replay") {
        Some(rest) if rest.is_empty() || rest.starts_with(' ') => format!("Replay {badge}{rest}"),
        _ => format!("{name} {badge}"),
    }
}

/// A name without the colour code, for sharing. Only a replay without its own name needs the label.
pub fn plain(name: &str) -> String {
    match split(name) {
        (name, Some(badge)) if name.starts_with("Replay") => format!("{} r{}", badge.label, &name[1..]),
        (name, _) => name,
    }
}

/// A clip's file name as the window shows it.
pub struct Name {
    /// The day it is from, like "2026-12-24", if it says so.
    pub day: Option<String>,
    /// The time of day, or the name if it has no date.
    pub title: String,
    /// What is around the date, like "Replay cut".
    pub kind: String,
    pub badge: Option<Badge>,
}

impl Name {
    pub fn read(name: &str) -> Self {
        let (name, badge) = split(name);
        match crate::media::describe(&name) {
            Some((day, title, kind)) => Self { day: Some(day), title, kind, badge },
            None => Self { day: None, title: name, kind: String::new(), badge },
        }
    }

    /// Everything in one line. A label comes first, so the window can colour it.
    pub fn heading(&self) -> String {
        let label = self.badge.as_ref().map_or("", |b| &b.label);
        let day = self.day.as_deref().and_then(crate::media::day_text);
        let title = day.map_or_else(|| self.title.clone(), |day| format!("{day}, {}", self.title));
        match (label, &*self.kind) {
            ("", "") => title,
            ("", kind) => format!("{kind}, {title}"),
            (label, "") => format!("{label} {title}"),
            (label, kind) => format!("{label} {}, {title}", kind.to_lowercase()),
        }
    }
}

impl Config {
    /// Every shortcut: save, record and open, then one for each tag.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        [&self.save_key, &self.record_key, &self.open_key].into_iter().chain(self.tags.iter().map(|t| &t.key))
    }

    /// The same shortcut by its place in [`Self::keys`].
    pub fn key_mut(&mut self, index: usize) -> Option<&mut String> {
        let fixed = [&mut self.save_key, &mut self.record_key, &mut self.open_key];
        fixed.into_iter().chain(self.tags.iter_mut().map(|t| &mut t.key)).nth(index)
    }

    /// Whether this name's shortcut is also another one's.
    pub fn used_twice(&self, key: &str) -> bool {
        hotkey(key).is_some_and(|pair| self.keys().filter(|k| hotkey(k) == Some(pair)).count() > 1)
    }

    pub fn shortcut_problem(&self) -> Option<&'static str> {
        let mut keys = HashSet::new();
        for key in self.keys() {
            let Some(pair) = hotkey(key) else {
                return Some("record a shortcut for each tag");
            };
            if !keys.insert(pair) {
                return Some("each shortcut must be different");
            }
        }
        let mut labels = HashSet::new();
        let mut colors = HashSet::new();
        for tag in &self.tags {
            if !valid_label(&tag.label) {
                return Some("use a label without [ ], filename symbols or outer spaces");
            }
            if !labels.insert(tag.label.to_lowercase()) {
                return Some("each tag needs a different name");
            }
            if !colors.insert(tag.color) {
                return Some("each tag needs a different colour");
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clips_keep_their_badge_without_the_binding() {
        let mut c = Config::default();
        for (label, key) in [("Audio", "Ctrl+F7"), ("Informative", "Alt+F8")] {
            let mut t = Tag::new(&c.tags);
            t.label = label.into();
            t.key = key.into();
            c.tags.push(t);
        }
        assert!(c.same_capture(&Config::default()));
        for (index, key) in c.clone().keys().enumerate() {
            assert_eq!(c.key_mut(index), Some(&mut key.clone()));
        }
        assert_eq!(c.key_mut(5), None);
        assert!(!c.used_twice("Alt+F8"));
        assert!(c.shortcut_problem().is_none());
        let names = c
            .tags
            .iter()
            .map(|t| format!("{} 2026-12-23 22-01-01", t.prefix()))
            .collect::<Vec<_>>();
        assert_ne!(names[0], names[1]);
        let first = c.tags.remove(0);
        let name = Name::read(&format!("{} cut", names[0]));
        assert_eq!(name.badge, Some(first.badge()));
        assert_eq!((name.day.as_deref(), &*name.title, &*name.kind), (Some("2026-12-23"), "22:01", "Replay cut"));
        assert_eq!(name.heading(), "Audio replay cut, 23 Dec 2026, 22:01");
        c.tags[0].key = "alt + f10".into();
        assert!(c.shortcut_problem().is_some());
        c.tags[0].key = "F7".into();
        c.tags[0].color = first.color;
        c.tags.push(first);
        assert!(c.shortcut_problem().is_some());
        assert!(Tag::decode(r#"["../escape","F6",[1,2,3]]"#).is_none());
    }

    #[test]
    fn renamed_clips_keep_their_tag() {
        let audio = Badge { label: "Audio".into(), color: [96, 206, 236] };
        for name in ["Replay", "Replay 2026-12-23 22-01-01 cut", "Recording 2026-12-23 22-01-01", "Replays of a win", "[clan] ace é"] {
            let tagged = join(name, Some(&audio));
            assert_eq!(split(&tagged), (name.to_owned(), Some(audio.clone())));
            assert_eq!(join(name, None), name);
            assert_eq!(split(name), (name.to_owned(), None));
        }
        assert_eq!(join("Replay 2026-12-23 22-01-01", Some(&audio)), "Replay [Audio #60CEEC] 2026-12-23 22-01-01");
        assert_eq!(Name::read("ace [Audio #60CEEC]").heading(), "Audio ace");
        assert_eq!(Name::read("ace").heading(), "ace");
        assert_eq!(plain("ace [Audio #60CEEC]"), "ace");
        assert_eq!(plain("Replay [Audio #60CEEC] cut"), "Audio replay cut");
        assert_eq!(plain("Replay cut"), "Replay cut");
        for bad in ["", "a/b", r"..\\a", "a:b", "what?", "tab\t", "x.part"] {
            assert!(name_problem(bad).is_some(), "{bad}");
        }
        assert!(name_problem("1v5 ace. [clan] é").is_none());
    }
}
