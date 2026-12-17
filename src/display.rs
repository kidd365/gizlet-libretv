use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Scale {
    Compact,
    Large,
    ExtraLarge,
    #[default]
    #[serde(other)]
    Standard,
}

impl Scale {
    fn index(self) -> usize {
        match self {
            Self::Compact => 0,
            Self::Standard => 1,
            Self::Large => 2,
            Self::ExtraLarge => 3,
        }
    }

    pub fn factor(self) -> f32 {
        [0.90, 1.0, 1.15, 1.30][self.index()]
    }

    pub fn columns(self) -> usize {
        [4, 4, 3, 2][self.index()]
    }

    pub fn cloud_columns(self) -> usize {
        [3, 3, 2, 2][self.index()]
    }

    pub fn results(self) -> usize {
        self.columns() * 3
    }

    pub fn episodes(self) -> usize {
        self.columns() * 4
    }

    fn name(self, english: bool) -> &'static str {
        if english {
            ["Compact", "Standard", "Large", "Extra large"][self.index()]
        } else {
            ["紧凑", "标准", "大号", "特大"][self.index()]
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub scale: Scale,
    pub controls: Option<Scale>,
    pub hide_seconds: u8,
    pub skip_seconds: u8,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            scale: Scale::Standard,
            controls: None,
            hide_seconds: 4,
            skip_seconds: 10,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Field {
    Interface,
    Controls,
    Hide,
    Skip,
}

pub const FIELDS: [Field; 4] = [Field::Interface, Field::Controls, Field::Hide, Field::Skip];
const TIMEOUTS: [u8; 6] = [2, 4, 6, 8, 10, 0];

impl Field {
    pub fn title(self, english: bool) -> &'static str {
        if english {
            [
                "Interface size",
                "Player size",
                "Auto hide",
                "Seek interval",
            ][self as usize]
        } else {
            [
                "界面字号",
                "播放控制栏大小",
                "控制栏自动隐藏",
                "快进快退步长",
            ][self as usize]
        }
    }
}

impl Display {
    pub fn validate(&mut self) {
        if !TIMEOUTS.contains(&self.hide_seconds) {
            self.hide_seconds = Self::default().hide_seconds;
        }
        if !(1..=60).contains(&self.skip_seconds) {
            self.skip_seconds = Self::default().skip_seconds;
        }
    }

    pub fn hud(self) -> Scale {
        self.controls.unwrap_or(self.scale)
    }

    pub fn timeout(self) -> Option<Duration> {
        (self.hide_seconds != 0).then(|| Duration::from_secs(self.hide_seconds.into()))
    }

    pub fn step(&mut self, field: Field, delta: i8) {
        let scales = [
            Scale::Compact,
            Scale::Standard,
            Scale::Large,
            Scale::ExtraLarge,
        ];
        let cycle = |index: usize, length: usize| {
            (index as i32 + i32::from(delta)).rem_euclid(length as i32) as usize
        };
        match field {
            Field::Interface => self.scale = scales[cycle(self.scale.index(), scales.len())],
            Field::Controls => {
                let index = cycle(self.controls.map_or(0, |scale| scale.index() + 1), 5);
                self.controls = index.checked_sub(1).map(|index| scales[index]);
            }
            Field::Hide => {
                let index = TIMEOUTS
                    .iter()
                    .position(|value| *value == self.hide_seconds)
                    .unwrap_or(1);
                self.hide_seconds = TIMEOUTS[cycle(index, TIMEOUTS.len())];
            }
            Field::Skip => {
                self.skip_seconds = self.skip_seconds.saturating_add_signed(delta).clamp(1, 60)
            }
        }
    }

    pub fn label(self, field: Field, english: bool) -> String {
        let seconds = |value: u8| {
            if english {
                format!("{value} s")
            } else {
                format!("{value} 秒")
            }
        };
        match field {
            Field::Interface => self.scale.name(english).into(),
            Field::Controls => self
                .controls
                .map_or(
                    if english {
                        "Match interface"
                    } else {
                        "跟随界面"
                    },
                    |scale| scale.name(english),
                )
                .into(),
            Field::Hide if self.hide_seconds == 0 => {
                if english { "Always on" } else { "常显" }.into()
            }
            Field::Hide => seconds(self.hide_seconds),
            Field::Skip => seconds(self.skip_seconds),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatible_preferences_and_paging() {
        let mut display: Display =
            serde_json::from_str(r#"{"hide_seconds":5,"skip_seconds":0}"#).unwrap();
        display.validate();
        assert_eq!(display, Display::default());
        for (columns, cloud) in [(4, 3), (3, 2), (2, 2), (4, 3)] {
            assert_eq!(display.scale.columns(), columns);
            assert_eq!(display.scale.cloud_columns(), cloud);
            assert_eq!(display.scale.results(), columns * 3);
            assert_eq!(display.scale.episodes(), columns * 4);
            assert_eq!(display.scale, display.hud());
            display.step(Field::Interface, 1);
        }
        display.step(Field::Controls, -1);
        display.step(Field::Hide, -2);
        display.step(Field::Skip, 120);
        assert_eq!(display.hud(), Scale::ExtraLarge);
        assert_eq!(display.skip_seconds, 60);
        assert_eq!(display.timeout(), None);
        let saved = serde_json::to_vec(&display).unwrap();
        assert_eq!(serde_json::from_slice::<Display>(&saved).unwrap(), display);
    }
}
