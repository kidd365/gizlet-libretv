use rayui::keyboard::Key;
use rayui::prelude::{Keyboard, KeyboardEvent, KeyboardMsg, TextInput};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;

pub struct Dictionary(HashMap<String, Vec<char>>);

impl Dictionary {
    pub fn load() -> io::Result<Self> {
        let mut candidates = Vec::new();
        if let Some(app_dir) = std::env::var_os("GIZLET_APP_DIR") {
            candidates.push(PathBuf::from(app_dir).join("pinyin.tsv"));
        }
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(ToOwned::to_owned))
        {
            candidates.push(exe_dir.join("pinyin.tsv"));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("pinyin.tsv"));
            }
        }
        candidates.push(PathBuf::from("assets/pinyin.tsv"));
        candidates.push(PathBuf::from("pinyin.tsv"));
        let path = candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or(io::ErrorKind::NotFound)?;
        let file = std::fs::File::open(path)?;
        let mut syllables = HashMap::new();
        let reader = BufReader::new(file.take(320 * 1024));
        for line in reader.lines().take(600) {
            let line = line?;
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Server,
    Password,
    Search,
    Address,
    Manifest,
    BaiduSearch,
    QuarkSearch,
}

impl Purpose {
    pub fn supports_pinyin(self) -> bool {
        matches!(
            self,
            Purpose::Search | Purpose::BaiduSearch | Purpose::QuarkSearch
        )
    }

    pub fn is_url(self) -> bool {
        matches!(self, Purpose::Server | Purpose::Address | Purpose::Manifest)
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
            Purpose::Search | Purpose::BaiduSearch | Purpose::QuarkSearch => 80,
            Purpose::Address | Purpose::Manifest => 512,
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
