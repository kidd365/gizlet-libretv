use crate::{media_abi as abi, playback::Playback};
use std::path::Path;

struct Cue {
    start: u64,
    end: u64,
    text: String,
}

fn timestamp(value: &str) -> Option<u64> {
    let mut parts = value.trim().split([':', '.', ',']);
    let hours = parts.next()?.parse::<u64>().ok()?;
    let minutes = parts.next()?.parse::<u64>().ok()?;
    let seconds = parts.next()?.parse::<u64>().ok()?;
    let fraction = parts.next()?.split_whitespace().next()?;
    if hours > 10_000 || minutes >= 60 || seconds >= 60 || !(1..=3).contains(&fraction.len()) {
        return None;
    }
    Some(
        ((hours * 60 + minutes) * 60 + seconds) * 1000
            + fraction.parse::<u64>().ok()? * 10u64.pow(3 - fraction.len() as u32),
    )
}

fn plain(text: &str) -> String {
    let mut close = None;
    text.chars()
        .filter(|ch| {
            if close.is_some() {
                if Some(*ch) == close {
                    close = None;
                }
                return false;
            }
            close = match *ch {
                '<' => Some('>'),
                '{' => Some('}'),
                _ => None,
            };
            close.is_none()
        })
        .take(400)
        .collect::<String>()
        .replace("\\N", "\n")
        .replace("\\n", "\n")
}

fn parse(text: &str, ass: bool) -> Vec<Cue> {
    let text = text.trim_start_matches('\u{feff}').replace('\r', "");
    let mut cues = Vec::new();
    let mut insert = |from: &str, to: &str, line: &str| {
        if let (Some(start), Some(end)) = (timestamp(from), timestamp(to)) {
            if end > start {
                cues.push(Cue {
                    start,
                    end,
                    text: plain(line.trim()),
                });
            }
        }
    };
    if ass {
        for line in text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("Dialogue:"))
        {
            let fields: Vec<_> = line.splitn(10, ',').collect();
            if fields.len() == 10 {
                insert(fields[1], fields[2], fields[9]);
            }
        }
    } else {
        for block in text.split("\n\n") {
            let mut lines = block.lines();
            let Some((from, to)) = lines.find_map(|line| line.split_once("-->")) else {
                continue;
            };
            insert(from, to, &lines.collect::<Vec<_>>().join("\n"));
        }
    }
    cues.sort_by_key(|cue| cue.start);
    cues
}

fn string(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|ch| *ch == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum OptionKey {
    Rate,
    Ratio,
    Sound,
    Subtitles,
    Font,
    Color,
    Position,
    Delay,
}

pub const KEYS: [OptionKey; 8] = [
    OptionKey::Rate,
    OptionKey::Ratio,
    OptionKey::Sound,
    OptionKey::Subtitles,
    OptionKey::Font,
    OptionKey::Color,
    OptionKey::Position,
    OptionKey::Delay,
];

const RATES: [u64; 5] = [75, 100, 125, 150, 200];
const COLORS: [u32; 4] = [0xffffff, 0xffdc60, 0x85f1ff, 0x8dffbd];

pub struct Options {
    pub ratio: usize,
    rate: usize,
    tracks: Vec<(&'static str, Vec<Cue>)>,
    subtitle: Option<usize>,
    font: usize,
    color: usize,
    position: usize,
    delay: i64,
}

fn cycle(value: usize, delta: i8, count: usize) -> usize {
    (value as i64 + delta as i64).rem_euclid(count as i64) as usize
}

impl Options {
    pub fn new(file: Option<&Path>) -> Self {
        let mut tracks = Vec::new();
        if let Some(path) = file {
            for (extension, label) in [("srt", "SRT"), ("ass", "ASS")] {
                for suffix in [extension, label] {
                    let sidecar = path.with_extension(suffix);
                    if !sidecar.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
                        continue;
                    }
                    if let Ok(text) = crate::store::read_text_limited(&sidecar, 4 * 1024 * 1024) {
                        let cues = parse(&text, extension == "ass");
                        if !cues.is_empty() {
                            tracks.push((label, cues));
                            break;
                        }
                    }
                }
            }
        }
        Self {
            ratio: 0,
            rate: 1,
            subtitle: (!tracks.is_empty()).then_some(1),
            tracks,
            font: 1,
            color: 0,
            position: 0,
            delay: 0,
        }
    }

    fn index(&self, info: &abi::Info) -> usize {
        self.subtitle.unwrap_or_else(|| {
            if info.text_index == 0 {
                0
            } else {
                self.tracks.len() + info.text_index as usize
            }
        })
    }

    pub fn change(&mut self, key: OptionKey, delta: i8, media: &mut Playback) -> bool {
        let info = media.info;
        match key {
            OptionKey::Rate => {
                let next = cycle(self.rate, delta, RATES.len());
                if !media.configure(abi::SPEED, RATES[next]) {
                    return false;
                }
                self.rate = next;
            }
            OptionKey::Ratio => self.ratio = cycle(self.ratio, delta, 5),
            OptionKey::Sound => {
                if info.audio_count < 2 {
                    return false;
                }
                let index = cycle(info.audio_index as usize, delta, info.audio_count as usize);
                return media.configure(abi::SELECT_AUDIO, index as u64);
            }
            OptionKey::Subtitles => {
                let next = cycle(
                    self.index(&info),
                    delta,
                    self.tracks.len() + 1 + info.text_count as usize,
                );
                let embedded = next.saturating_sub(self.tracks.len());
                if embedded != info.text_index as usize
                    && !media.configure(abi::SELECT_TEXT, embedded as u64)
                {
                    return false;
                }
                self.subtitle = Some(next);
            }
            OptionKey::Font => self.font = cycle(self.font, delta, 4),
            OptionKey::Color => self.color = cycle(self.color, delta, COLORS.len()),
            OptionKey::Position => self.position = cycle(self.position, delta, 3),
            OptionKey::Delay => {
                self.delay = (self.delay + delta as i64 * 100).clamp(-30_000, 30_000);
                media.configure(abi::TEXT_DELAY, self.delay as u64);
            }
        }
        true
    }

    pub fn label(&self, key: OptionKey, info: &abi::Info, english: bool) -> (String, String) {
        let names = if english {
            [
                "Speed",
                "Aspect",
                "Audio",
                "Subtitles",
                "Text size",
                "Color",
                "Position",
                "Delay",
            ]
        } else {
            [
                "播放倍速",
                "画面比例",
                "音轨",
                "字幕轨道",
                "字幕字号",
                "字幕颜色",
                "字幕位置",
                "字幕偏移",
            ]
        };
        let value = match key {
            OptionKey::Rate => format!("{}×", RATES[self.rate] as f32 / 100.0),
            OptionKey::Ratio => (if english {
                ["Fit", "Stretch", "Crop", "4:3", "16:9"]
            } else {
                ["原始比例", "铺满", "裁切", "4:3", "16:9"]
            })[self.ratio]
                .to_string(),
            OptionKey::Sound if info.audio_count == 0 => "—".into(),
            OptionKey::Sound => format!(
                "{}/{} {}",
                info.audio_index + 1,
                info.audio_count,
                string(&info.audio_label)
            ),
            OptionKey::Subtitles => {
                let index = self.index(info);
                if index == 0 {
                    if english { "Off" } else { "关闭" }.to_string()
                } else if let Some((label, _)) = self.tracks.get(index - 1) {
                    label.to_string()
                } else {
                    format!(
                        "{} {}",
                        if english { "Track" } else { "内嵌" },
                        index - self.tracks.len()
                    )
                }
            }
            OptionKey::Font => self.size().to_string(),
            OptionKey::Color => (if english {
                ["White", "Yellow", "Cyan", "Green"]
            } else {
                ["白色", "黄色", "青色", "绿色"]
            })[self.color]
                .to_string(),
            OptionKey::Position => (if english {
                ["Bottom", "Middle", "Top"]
            } else {
                ["下方", "中间", "上方"]
            })[self.position]
                .to_string(),
            OptionKey::Delay => format!("{:+} ms", self.delay),
        };
        (names[key as usize].to_owned(), value)
    }

    fn size(&self) -> f32 {
        [21.0, 27.0, 34.0, 42.0][self.font]
    }

    pub fn caption(&self, media: &Playback) -> Option<(String, f32, u32, f32)> {
        let index = self.index(&media.info).checked_sub(1)?;
        let now = media.position()?.saturating_add_signed(-self.delay);
        let text = if let Some((_, cues)) = self.tracks.get(index) {
            let at = cues
                .partition_point(|cue| cue.start <= now)
                .checked_sub(1)?;
            if now >= cues[at].end {
                return None;
            }
            cues[at].text.clone()
        } else {
            if now >= media.info.caption_end {
                return None;
            }
            plain(string(&media.info.caption))
        };
        (!text.is_empty()).then_some((
            text,
            self.size(),
            COLORS[self.color],
            [0.88, 0.5, 0.12][self.position],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_srt_ass_and_rejects_invalid_times() {
        let srt = parse(
            "1\r\n00:00:01,050 --> 00:00:03,500\r\n<i>hello</i>\r\n影盒\r\n",
            false,
        );
        assert_eq!(
            (srt[0].start, srt[0].end, srt[0].text.as_str()),
            (1050, 3500, "hello\n影盒")
        );
        let ass = parse(
            "Dialogue: 0,0:00:01.25,0:00:03.30,Style,,0,0,0,,{\\i1}One, two\\N三",
            true,
        );
        assert_eq!((ass[0].start, ass[0].text.as_str()), (1250, "One, two\n三"));
        assert_eq!(timestamp("00:99:59,000"), None);
        assert!(parse("not subtitle data", false).is_empty());
    }
}
