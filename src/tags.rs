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

fn valid_label(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && name.chars().count() <= 32
        && !name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*', '[', ']'])
        && !name.chars().any(char::is_control)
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

    pub fn prefix(&self) -> String {
        let [r, g, b] = self.color;
        format!("Replay [{} #{r:02X}{g:02X}{b:02X}]", self.label)
    }
}

/// `kind` is what media::describe returns after removing the timestamp.
pub fn badge(kind: &str) -> Option<(&str, [u8; 3], &str)> {
    let (body, suffix) = kind.strip_prefix("Replay [")?.split_once(']')?;
    let (label, hex) = body.rsplit_once(" #")?;
    if !valid_label(label) || hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some((label, [r, g, b], suffix.trim()))
}

/// The kind as people read it: "Replay [Audio #60CEEC] cut" becomes "Audio replay cut".
pub fn plain(kind: &str) -> String {
    match badge(kind) {
        Some((label, _, "")) => format!("{label} replay"),
        Some((label, _, rest)) => format!("{label} replay {rest}"),
        None => kind.into(),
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
        let (_, kind) = crate::media::describe(&format!("{} cut", names[0])).unwrap();
        assert_eq!(badge(&kind), Some(("Audio", first.color, "cut")));
        assert_eq!(plain(&kind), "Audio replay cut");
        assert_eq!(plain("Replay cut"), "Replay cut");
        assert!(badge("Replay").is_none());
        c.tags[0].key = "alt + f10".into();
        assert!(c.shortcut_problem().is_some());
        c.tags[0].key = "F7".into();
        c.tags[0].color = first.color;
        c.tags.push(first);
        assert!(c.shortcut_problem().is_some());
        assert!(Tag::decode(r#"["../escape","F6",[1,2,3]]"#).is_none());
    }
}
