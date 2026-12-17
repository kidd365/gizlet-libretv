use crate::{Active, App, Msg, Route};
use rayui::media::{self, Action, Command, Info, State};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Full,
    Listen,
    Picture,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Timer {
    #[default]
    Off,
    End,
    Minutes(u64, Instant),
}

impl Timer {
    pub fn step(self, now: Instant) -> Self {
        let minutes = match self {
            Self::Off => return Self::End,
            Self::End => 15,
            Self::Minutes(15, _) => 30,
            Self::Minutes(30, _) => 45,
            Self::Minutes(45, _) => 60,
            Self::Minutes(..) => return Self::Off,
        };
        Self::Minutes(minutes, now + Duration::from_secs(minutes * 60))
    }

    pub fn label(self, english: bool) -> String {
        match self {
            Self::Off => if english { "Off" } else { "关闭" }.to_owned(),
            Self::End => if english {
                "After episode"
            } else {
                "本集结束"
            }
            .to_owned(),
            Self::Minutes(_, until) => {
                let minutes = until
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .div_ceil(60);
                if english {
                    format!("{minutes} min")
                } else {
                    format!("{minutes} 分钟")
                }
            }
        }
    }

    pub fn expired(self, now: Instant, ended: bool) -> bool {
        match self {
            Self::Off => false,
            Self::End => ended,
            Self::Minutes(_, until) => now >= until,
        }
    }
}

#[derive(Default)]
struct Headphones {
    jack: Option<std::fs::File>,
    connected: bool,
    checked: Option<Instant>,
}

impl Headphones {
    fn query(device: &std::fs::File, request: libc::c_ulong) -> Option<bool> {
        let mut switches = [0u8; 4];
        let status = unsafe { libc::ioctl(device.as_raw_fd(), request, switches.as_mut_ptr()) };
        (status >= 0).then_some(switches[0] & 4 != 0)
    }

    fn unplugged(&mut self) -> bool {
        if !cfg!(feature = "gizlet-os") {
            return false;
        }
        let interval = if self.jack.is_some() { 60 } else { 4000 };
        if self
            .checked
            .is_some_and(|last| last.elapsed() < Duration::from_millis(interval))
        {
            return false;
        }
        self.checked = Some(Instant::now());
        if self.jack.is_none() {
            self.jack = std::fs::read_dir("/dev/input").ok().and_then(|entries| {
                entries
                    .flatten()
                    .filter(|item| item.file_name().to_string_lossy().starts_with("event"))
                    .filter_map(|item| std::fs::File::open(item.path()).ok())
                    .find(|device| Self::query(device, 0x80044525) == Some(true))
            });
        }
        let current = self
            .jack
            .as_ref()
            .and_then(|device| Self::query(device, 0x8004451b));
        if current.is_none() {
            self.jack = None;
        }
        let before = std::mem::replace(&mut self.connected, current.unwrap_or(false));
        before && !self.connected
    }
}

#[derive(Default)]
pub struct Session {
    headphones: Headphones,
    pub mode: Mode,
    pub picture_focus: bool,
    pub timer: Timer,
    pub private: bool,
    pub advancing: bool,
    pub dark: Option<UnixStream>,
    os: media::Session,
    updated: Option<(State, Instant)>,
    last_volume: Option<u64>,
}

impl Session {
    pub fn screen_off(&mut self) -> std::io::Result<()> {
        let mut socket = UnixStream::connect("/run/gizlet/power.sock")?;
        socket.write_all(b"screen off\n")?;
        socket.set_nonblocking(true)?;
        self.dark = Some(socket);
        Ok(())
    }

    pub fn wake(&mut self) {
        if let Some(mut socket) = self.dark.take() {
            let _ = socket.write_all(b"screen on\nrelease\n");
        }
    }

    pub fn reset(&mut self) {
        self.wake();
        self.timer = Timer::Off;
        self.mode = Mode::Full;
        self.picture_focus = false;
        self.advancing = false;
        self.end_item();
    }

    pub fn end_item(&mut self) {
        self.os.end();
        self.updated = None;
        self.last_volume = None;
    }

    fn report(&mut self, active: &mut Active) {
        if !media::available() {
            return;
        }
        let volume = (media::music_volume().clamp(0.0, 1.0) * 1000.0).round() as u64;
        if self.last_volume != Some(volume) && active.media.set_volume(volume) {
            self.last_volume = Some(volume);
        }
        let state = if active.media.error.is_some() || active.media.ended() {
            State::Stopped
        } else if active.media.paused {
            State::Paused
        } else {
            State::Playing
        };
        if self.updated.is_some_and(|(previous, at)| {
            previous == state && at.elapsed() < Duration::from_secs(1)
        }) {
            return;
        }
        self.updated = Some((state, Instant::now()));
        let title = if self.private {
            "CineBox".to_owned()
        } else {
            active.title()
        };
        self.os.set_info(&Info {
            title: &title,
            artist: (!self.private).then_some(active.label.as_str()),
            duration: active.media.duration().map(|time| time as f64 / 1000.0),
            ..Info::default()
        });
        let mut actions = Action::PLAY | Action::PAUSE | Action::STOP;
        if active.adjacent(1).is_some() {
            actions |= Action::NEXT;
        }
        if active.adjacent(-1).is_some() {
            actions |= Action::PREVIOUS;
        }
        if active.media.seekable() {
            actions |= Action::SEEK;
        }
        self.os.set_actions(actions);
        self.os.set_state(
            state,
            active.media.position().map(|time| time as f64 / 1000.0),
        );
    }
}

impl App {
    pub fn stop_session(&mut self) {
        if self.session_ui.advancing {
            for (index, task) in self.cloud_tasks.iter_mut().enumerate() {
                if task
                    .as_ref()
                    .is_some_and(|task| matches!(task.intent, crate::CloudIntent::Resolve { .. }))
                {
                    self.cloud_gen[index] += 1;
                    *task = None;
                    self.cloud_panes[index].resolving = None;
                }
            }
        }
        self.record();
        self.active = None;
        self.session_ui.reset();
        if self.route == Route::Playback {
            self.route = self.play_origin;
        }
    }

    pub fn switch_view(&mut self, mode: Mode) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        active.drawer_open = false;
        active.show_hud();
        self.session_ui.mode = mode;
        self.session_ui.picture_focus = false;
        if mode != Mode::Full && self.play_origin == Route::Playback {
            self.play_origin = Route::Home;
        }
        if mode == Mode::Full {
            if self.route != Route::Playback {
                self.play_origin = self.route;
                self.route = Route::Playback;
            }
        } else {
            self.route = self.play_origin;
        }
    }

    pub fn process_session(&mut self, cx: &mut rayui::prelude::Cx) -> bool {
        if let Some(socket) = self.session_ui.dark.as_mut() {
            let mut data = [0; 64];
            match socket.read(&mut data) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Ok(size) if size > 0 && !data[..size].starts_with(b"power") => {}
                _ => self.session_ui.wake(),
            }
        }
        if self.session_ui.timer.expired(
            Instant::now(),
            self.active
                .as_ref()
                .is_some_and(|active| active.media.ended()),
        ) {
            self.stop_session();
            self.show_toast(if self.english {
                "Sleep timer finished"
            } else {
                "已定时停止播放"
            });
            return true;
        }
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if active.cast.is_some() {
            self.session_ui.end_item();
            return false;
        }
        if self.session_ui.headphones.unplugged() && !active.media.paused {
            active.media.toggle();
            self.updated_session();
            return true;
        }
        self.session_ui.report(active);
        let Some(command) = self.session_ui.os.poll() else {
            return false;
        };
        let action = match command {
            Command::Play if active.media.paused => {
                active.media.toggle();
                self.updated_session();
                None
            }
            Command::Pause if !active.media.paused => {
                active.media.toggle();
                self.updated_session();
                None
            }
            Command::Stop => {
                self.stop_session();
                None
            }
            Command::Next => {
                self.play_next_video();
                None
            }
            Command::Previous => Some(Msg::PreviousVideo),
            Command::Seek(seconds) if seconds.is_finite() && seconds >= 0.0 => {
                active.media.seek_absolute((seconds * 1000.0) as u64);
                None
            }
            _ => None,
        };
        if let Some(action) = action {
            rayui::App::update(self, action, cx);
        }
        true
    }

    fn updated_session(&mut self) {
        self.session_ui.updated = None;
        self.record_async();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_has_priority_over_next() {
        let now = Instant::now();
        let end = Timer::Off.step(now);
        assert!(end.expired(now, true));
        assert!(!end.expired(now, false));
        let minutes = end.step(now);
        assert!(!minutes.expired(now, true));
        assert!(minutes.expired(now + Duration::from_secs(900), false));
        assert!(minutes.expired(now + Duration::from_secs(901), true));
    }
}
