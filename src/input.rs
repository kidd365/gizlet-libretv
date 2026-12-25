use rayui::keyboard::Key;
use rayui::platform::input::{Button, Controls};
use rayui::prelude::{Keyboard, KeyboardEvent, KeyboardMsg, TextInput};
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::PathBuf;

#[derive(Default)]
pub struct CategoryTriggers {
    controls: Option<Controls>,
    previous: Option<[bool; 2]>,
}

impl CategoryTriggers {
    pub fn poll(&mut self, now: f64, enabled: bool) -> Option<i8> {
        if !enabled {
            self.controls = None;
            self.previous = None;
            return None;
        }
        let controls = self.controls.get_or_insert_with(Controls::default);
        let raw = controls.read_raw(now);
        let buttons = [Button::L2, Button::R2];
        let down = buttons.map(|button| raw.pad.down(button) || raw.keys.down(button));
        let presses = buttons.map(|button| controls.presses().down(button));
        category_trigger_step(&mut self.previous, down, presses)
    }
}

fn category_trigger_step(
    previous: &mut Option<[bool; 2]>,
    down: [bool; 2],
    presses: [bool; 2],
) -> Option<i8> {
    let old = previous.replace(down)?;
    let left = presses[0] || (down[0] && !old[0]);
    let right = presses[1] || (down[1] && !old[1]);
    match (left, right) {
        (true, false) => Some(-1),
        (false, true) => Some(1),
        _ => None,
    }
}

pub struct Dictionary(HashMap<String, Vec<char>>);

impl Dictionary {
    pub fn load() -> io::Result<Self> {
        let mut file = std::env::var_os("GIZLET_APP_DIR")
            .and_then(|dir| std::fs::File::open(PathBuf::from(dir).join("pinyin.tsv")).ok());
        if file.is_none() {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(exe_dir) = exe.parent() {
                    file = std::fs::File::open(exe_dir.join("pinyin.tsv")).ok().or_else(|| {
                        exe_dir
                            .parent()
                            .and_then(|parent| std::fs::File::open(parent.join("pinyin.tsv")).ok())
                    });
                }
            }
        }
        let file = file
            .or_else(|| std::fs::File::open("assets/pinyin.tsv").ok())
            .or_else(|| std::fs::File::open("pinyin.tsv").ok())
            .ok_or(io::ErrorKind::NotFound)?;
        let mut bytes = Vec::with_capacity(64 * 1024);
        file.take(320 * 1024).read_to_end(&mut bytes)?;
        let text = match std::str::from_utf8(&bytes) {
            Ok(valid) => std::borrow::Cow::Borrowed(valid),
            Err(_) => String::from_utf8_lossy(&bytes),
        };
        let mut syllables = HashMap::with_capacity(512);
        for line in text.lines().take(600) {
            if let Some((key, characters)) = line.split_once('\t') {
                syllables.insert(key.to_owned(), characters.chars().take(150).collect());
            }
        }
        if syllables.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self(syllables))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    Pair,
    Server,
    Password,
    Search,
    Address,
    NetworkAddress,
    NetworkName(usize),
    Manifest,
    BaiduSearch,
    QuarkSearch,
}

impl Purpose {
    pub fn supports_pinyin(self) -> bool {
        matches!(
            self,
            Purpose::Search | Purpose::BaiduSearch | Purpose::QuarkSearch | Purpose::NetworkName(_)
        )
    }

    pub fn is_url(self) -> bool {
        matches!(self, Purpose::Server | Purpose::Address | Purpose::NetworkAddress | Purpose::Manifest | Purpose::Pair)
    }
}

pub struct Editor {
    pub purpose: Purpose,
    pub keys: Keyboard,
    pub chinese: bool,
    pub syllable: String,
    pub page: usize,
}

impl Editor {
    pub fn new(purpose: Purpose, text: String, chinese: bool) -> Self {
        let limit = match purpose {
            Purpose::Search | Purpose::BaiduSearch | Purpose::QuarkSearch | Purpose::NetworkName(_) => 80,
            Purpose::Address | Purpose::NetworkAddress => crate::network::URL_LIMIT,
            Purpose::Manifest => 512,
            _ => 240,
        };
        Self {
            purpose,
            keys: Keyboard::new("", text)
                .max_len(limit)
                .masked(purpose == Purpose::Password),
            chinese: chinese && purpose.supports_pinyin(),
            syllable: String::new(),
            page: 0,
        }
    }

    pub fn candidates<'a>(&self, dictionary: Option<&'a Dictionary>) -> &'a [char] {
        dictionary
            .filter(|_| self.chinese)
            .and_then(|dictionary| dictionary.0.get(&self.syllable))
            .map_or(&[], Vec::as_slice)
    }

    pub fn key(
        &mut self,
        message: KeyboardMsg,
        dictionary: Option<&Dictionary>,
    ) -> Option<KeyboardEvent> {
        match message {
            KeyboardMsg::Key(Key::Char(character))
            | KeyboardMsg::Text(TextInput::Char(character))
                if self.chinese && !self.keys.symbols && character.is_ascii_alphabetic() =>
            {
                if self.syllable.len() < 7 {
                    self.syllable.push(character.to_ascii_lowercase());
                    self.page = 0;
                }
                None
            }
            KeyboardMsg::Back
            | KeyboardMsg::Key(Key::Backspace)
            | KeyboardMsg::Text(TextInput::Backspace)
                if self.syllable.pop().is_some() =>
            {
                self.page = 0;
                None
            }
            KeyboardMsg::Text(TextInput::Submit) if !self.syllable.is_empty() => {
                if let Some(character) = self
                    .candidates(dictionary)
                    .get(self.page * crate::ui::CANDIDATES)
                    .copied()
                {
                    self.commit(character);
                }
                None
            }
            KeyboardMsg::Key(Key::Done) if !self.syllable.is_empty() => None,
            KeyboardMsg::Key(Key::Shift) if self.purpose.supports_pinyin() => {
                self.chinese = !self.chinese;
                self.syllable.clear();
                self.page = 0;
                None
            }
            other => self.keys.update(other),
        }
    }

    pub fn commit(&mut self, character: char) {
        self.keys.type_char(character);
        self.syllable.clear();
        self.page = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::category_trigger_step;

    #[test]
    fn category_triggers_ignore_entry_holds_and_detect_short_taps() {
        let mut previous = None;
        let idle = [false; 2];
        let left = [true, false];
        assert_eq!(category_trigger_step(&mut previous, left, idle), None);
        assert_eq!(category_trigger_step(&mut previous, left, idle), None);
        assert_eq!(category_trigger_step(&mut previous, idle, idle), None);
        assert_eq!(category_trigger_step(&mut previous, left, idle), Some(-1));
        assert_eq!(category_trigger_step(&mut previous, left, idle), None);
        assert_eq!(
            category_trigger_step(&mut previous, idle, [false, true]),
            Some(1)
        );
        assert_eq!(
            category_trigger_step(&mut previous, [true; 2], [true; 2]),
            None
        );
    }
}
