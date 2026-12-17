use crate::media_abi::*;
use gst::prelude::*;

#[derive(Default)]
pub struct Streams {
    sink: Option<gst_app::AppSink>,
    video: Option<String>,
    audio: Vec<(String, String)>,
    text: Vec<String>,
}

fn copy_text(output: &mut [u8], value: &str) {
    output.fill(0);
    let mut count = value.len().min(output.len() - 1);
    while !value.is_char_boundary(count) {
        count -= 1;
    }
    output[..count].copy_from_slice(&value.as_bytes()[..count]);
}

impl Streams {
    pub fn new(player: &gst::Pipeline) -> Self {
        let sink = gst_app::AppSink::builder()
            .sync(true)
            .max_buffers(4)
            .drop(true)
            .async_(false)
            .wait_on_eos(false)
            .build();
        player.set_property("text-sink", &sink);
        Self {
            sink: Some(sink),
            ..Default::default()
        }
    }

    pub fn collect(&mut self, collection: &gst::StreamCollection, info: &mut Info) {
        self.audio.clear();
        self.text.clear();
        self.video = None;
        for stream in collection.iter() {
            let Some(id) = stream.stream_id().map(|id| id.to_string()) else {
                continue;
            };
            let kind = stream.stream_type();
            if kind.contains(gst::StreamType::VIDEO) {
                self.video.get_or_insert(id);
            } else if kind.contains(gst::StreamType::AUDIO) {
                let name = stream
                    .tags()
                    .and_then(|tags| {
                        tags.get::<gst::tags::Title>()
                            .map(|value| value.get().to_owned())
                            .or_else(|| {
                                tags.get::<gst::tags::LanguageCode>()
                                    .map(|value| value.get().to_owned())
                            })
                    })
                    .unwrap_or_default();
                self.audio.push((id, name));
            } else if kind.contains(gst::StreamType::TEXT) {
                self.text.push(id);
            }
        }
        info.audio_count = self.audio.len() as u32;
        info.text_count = self.text.len() as u32;
    }

    pub fn selected(&mut self, selected: &[gst::Stream], info: &mut Info) {
        info.text_index = 0;
        for stream in selected {
            let Some(id) = stream.stream_id() else {
                continue;
            };
            if stream.stream_type().contains(gst::StreamType::VIDEO) {
                self.video = Some(id.to_string());
            }
            if let Some(index) = self.audio.iter().position(|item| item.0 == id.as_str()) {
                info.audio_index = index as u32;
                copy_text(&mut info.audio_label, &self.audio[index].1);
            }
            if let Some(index) = self.text.iter().position(|item| item == id.as_str()) {
                info.text_index = index as u32 + 1;
            }
        }
    }

    pub fn select(
        &self,
        player: &gst::Pipeline,
        info: &mut Info,
        command: u32,
        index: usize,
    ) -> bool {
        let audio = if command == SELECT_AUDIO {
            index
        } else {
            info.audio_index as usize
        };
        let text = if command == SELECT_TEXT {
            index
        } else {
            info.text_index as usize
        };
        let mut ids = Vec::new();
        if let Some(video) = &self.video {
            ids.push(video.as_str());
        }
        if let Some((track, _)) = self.audio.get(audio) {
            ids.push(track.as_str());
        }
        if text > 0 {
            let Some(track) = self.text.get(text - 1) else {
                return false;
            };
            ids.push(track.as_str());
        }
        if ids.is_empty() || !player.send_event(gst::event::SelectStreams::new(&ids)) {
            return false;
        }
        info.caption.fill(0);
        true
    }

    pub fn delay(&self, milliseconds: i64) {
        if let Some(sink) = &self.sink {
            sink.set_property("ts-offset", milliseconds.clamp(-30_000, 30_000) * 1_000_000);
        }
    }

    pub fn poll(&self, info: &mut Info) {
        let Some(sink) = &self.sink else { return };
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
            let Some(buffer) = sample.buffer() else {
                continue;
            };
            let Ok(data) = buffer.map_readable() else {
                continue;
            };
            if let Ok(text) = std::str::from_utf8(&data) {
                copy_text(&mut info.caption, text);
                info.caption_end = buffer
                    .pts()
                    .map_or(info.position_ms, |time| time.mseconds())
                    .saturating_add(buffer.duration().map_or(3000, |time| time.mseconds()));
            }
        }
    }
}
