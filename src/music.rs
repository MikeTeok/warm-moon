//! Native music state detector and player controls.
//!
//! Warm Moon reads MPRIS state directly through `playerctl`'s event streams
//! (`--follow status` and `--follow metadata`) plus a light position sampler
//! while a player is active. Nothing is written to eww cache files and none of
//! eww's scripts or `zscroll` are used: the bar draws its own scrolling title
//! and artwork from the state sent over the channel.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

/// How often the position is resampled while a player is visible.
const POSITION_POLL: Duration = Duration::from_millis(500);
/// Delay before reconnecting a `playerctl --follow` stream that had been
/// following a real player.
const RECONNECT_DELAY: Duration = Duration::from_millis(750);
/// Idle poll interval when no player exists yet, so an idle desktop does not
/// spawn `playerctl` several times a second while still picking up a new
/// player within a couple of seconds.
const IDLE_POLL: Duration = Duration::from_millis(2000);
/// Initial pause before a long title starts scrolling in the bar/panel.
pub const MARQUEE_DELAY: f64 = 0.8;
/// Scroll speed in pixels per second for overflowing titles while playing.
pub const MARQUEE_SPEED: f64 = 28.0;
/// Blank space between the end and the wrapped start of scrolling text.
pub const MARQUEE_GAP: f64 = 40.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Stopped,
    Paused,
    Playing,
}

impl Status {
    /// The music bar stays on screen while paused so it can be resumed; a
    /// stopped or absent player hides it again, matching eww's detector.
    pub fn visible(self) -> bool {
        !matches!(self, Status::Stopped)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    pub artist: String,
    pub title: String,
    pub art_url: String,
    /// Track length in microseconds as MPRIS reports it; zero when unknown.
    pub length_us: i64,
}

impl Metadata {
    /// The text eww's music label scrolls: `artist - title`.
    pub fn label(&self) -> String {
        let artist = self.artist.trim();
        let title = self.title.trim();
        match (artist.is_empty(), title.is_empty()) {
            (true, true) => String::new(),
            (true, false) => title.to_string(),
            (false, true) => artist.to_string(),
            (false, false) => format!("{artist} - {title}"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Update {
    Status(Status),
    Metadata(Metadata),
    Position(f64),
}

/// Which parts of the shared playback state changed with an update. The bar
/// uses it to know when the artwork has to be reloaded and when the split pill
/// has to be re-shaped around the music title.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub changed: bool,
    pub status_changed: bool,
    pub label_changed: bool,
    pub art_changed: bool,
}

/// Live playback state owned by the bar and fed by the detector thread.
#[derive(Clone, Debug)]
pub struct Playback {
    pub status: Status,
    pub metadata: Metadata,
    /// Last sampled position in seconds, frozen while paused.
    position: f64,
    /// Instant the position sample or state change was recorded; playing time
    /// is interpolated from here so the progress bar moves between samples.
    position_at: Instant,
    /// When the title or status last changed, used to restart the marquee.
    pub changed_at: Instant,
}

impl Default for Playback {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            status: Status::Stopped,
            metadata: Metadata::default(),
            position: 0.0,
            position_at: now,
            changed_at: now,
        }
    }
}

impl Playback {
    pub fn apply(&mut self, update: Update, now: Instant) -> Applied {
        let mut applied = Applied::default();
        match update {
            Update::Status(status) => {
                if self.status == status {
                    return applied;
                }
                // Freeze the interpolated position before switching states so
                // pausing does not snap back to the last 500 ms sample.
                self.position = self.position(now);
                self.position_at = now;
                let was_stopped = self.status == Status::Stopped;
                self.status = status;
                self.changed_at = now;
                if status == Status::Stopped {
                    if !self.metadata.art_url.is_empty() {
                        applied.art_changed = true;
                    }
                    if !self.metadata.label().is_empty() {
                        applied.label_changed = true;
                    }
                    self.metadata = Metadata::default();
                    self.position = 0.0;
                }
                if was_stopped && status.visible() {
                    // A new player session starts at the beginning until the
                    // position sampler reports otherwise.
                    self.position = 0.0;
                }
                applied.changed = true;
                applied.status_changed = true;
            }
            Update::Metadata(mut metadata) => {
                // Firefox's MPRIS implementation can omit mpris:length from a
                // metadata refresh after SetPosition even though the track and
                // its length have not changed. Keep the last known length for
                // the same track so the progress bar still has a scale and
                // stays seekable instead of collapsing to duration zero.
                let old_label = self.metadata.label();
                if metadata.length_us == 0
                    && self.metadata.length_us > 0
                    && !old_label.is_empty()
                    && metadata.label() == old_label
                {
                    metadata.length_us = self.metadata.length_us;
                }
                if self.metadata == metadata {
                    return applied;
                }
                let old_art = self.metadata.art_url.clone();
                let new_label = metadata.label();
                let new_art = metadata.art_url.clone();
                applied.label_changed = old_label != new_label;
                applied.art_changed = old_art != new_art;
                if applied.label_changed {
                    // A new track starts from zero; the sampler confirms it.
                    self.position = 0.0;
                    self.position_at = now;
                } else if applied.art_changed {
                    self.position = self.position(now);
                    self.position_at = now;
                }
                self.metadata = metadata;
                if applied.label_changed || applied.art_changed {
                    self.changed_at = now;
                }
                applied.changed = true;
            }
            Update::Position(position) => {
                let position = position.max(0.0);
                // After SetPosition while playing, Firefox's MPRIS Position
                // property can stay stuck at 0 even though audio continues and
                // Pause reports the real time again. Ignoring zero samples that
                // would rewind a track already underway lets the local
                // interpolation keep the progress bar moving; the next real
                // sample or pause resynchronises normally.
                if self.status == Status::Playing
                    && position <= 0.05
                    && self.position(now) > 0.05
                {
                    return applied;
                }
                let duration = self.duration();
                let clamped = if duration > 0.0 {
                    position.min(duration)
                } else {
                    position
                };
                self.position = clamped;
                self.position_at = now;
                applied.changed = true;
            }
        }
        applied
    }

    /// Current playback position in seconds, interpolated while playing.
    pub fn position(&self, now: Instant) -> f64 {
        let mut position = self.position;
        if self.status == Status::Playing {
            position += now
                .saturating_duration_since(self.position_at)
                .as_secs_f64();
        }
        let duration = self.duration();
        if duration > 0.0 {
            position = position.min(duration);
        }
        position.max(0.0)
    }

    /// Track length in seconds from MPRIS microseconds; zero when unknown.
    pub fn duration(&self) -> f64 {
        (self.metadata.length_us.max(0) as f64) / 1_000_000.0
    }

    /// Progress in 0..=1 for the panel's scale.
    pub fn progress(&self, now: Instant) -> f64 {
        let duration = self.duration();
        if duration <= 0.0 {
            return 0.0;
        }
        (self.position(now) / duration).clamp(0.0, 1.0)
    }

    pub fn visible(&self) -> bool {
        self.status.visible()
    }

    pub fn playing(&self) -> bool {
        self.status == Status::Playing
    }

    /// Jumps the local position immediately after a seek so the scale follows
    /// the pointer before `playerctl` reports back.
    pub fn seek_preview(&mut self, seconds: f64, now: Instant) {
        let seconds = seconds.max(0.0);
        let duration = self.duration();
        self.position = if duration > 0.0 {
            seconds.min(duration)
        } else {
            seconds
        };
        self.position_at = now;
    }
}

/// Offset into the scrolling title after `elapsed` seconds since the title or
/// play state last changed. Short titles never scroll and long ones wait
/// `MARQUEE_DELAY` before gliding, wrapping with a blank gap.
pub fn marquee_offset(elapsed: f64, text_w: f64, viewport_w: f64, gap: f64) -> f64 {
    if text_w <= viewport_w || elapsed <= MARQUEE_DELAY {
        return 0.0;
    }
    let cycle = text_w + gap.max(1.0);
    if cycle <= 0.0 {
        return 0.0;
    }
    ((elapsed - MARQUEE_DELAY) * MARQUEE_SPEED).rem_euclid(cycle)
}

/// Starts Warm Moon's own detector threads and returns the update channel.
pub fn spawn_detector() -> mpsc::Receiver<Update> {
    let (sender, receiver) = mpsc::channel();
    let active = Arc::new(AtomicBool::new(false));

    // Playback status stream: opens the bar on Playing/Paused and closes it on
    // Stopped, like the eww detector's `playerctl --follow status` loop.
    {
        let sender = sender.clone();
        let active = active.clone();
        thread::spawn(move || loop {
            let mut command = Command::new("playerctl");
            command.args(["--follow", "status"]);
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            let mut saw_line = false;
            if let Ok(mut child) = command.spawn() {
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines() {
                        let Ok(line) = line else { break };
                        let status = match line.trim() {
                            "Playing" => Status::Playing,
                            "Paused" => Status::Paused,
                            "Stopped" => Status::Stopped,
                            _ => continue,
                        };
                        saw_line = true;
                        active.store(status.visible(), Ordering::Relaxed);
                        if sender.send(Update::Status(status)).is_err() {
                            let _ = child.kill();
                            return;
                        }
                    }
                }
                let _ = child.wait();
            }
            active.store(false, Ordering::Relaxed);
            // Only report Stopped when a stream had actually described a
            // player; otherwise an idle desktop would spawn `playerctl`
            // forever without any change to show.
            if saw_line && sender.send(Update::Status(Status::Stopped)).is_err() {
                return;
            }
            thread::sleep(if saw_line { RECONNECT_DELAY } else { IDLE_POLL });
        });
    }

    // Metadata stream: fires on track changes and updates artist, title, art
    // URL and MPRIS length without polling.
    {
        let sender = sender.clone();
        thread::spawn(move || loop {
            let mut saw_line = false;
            let mut command = Command::new("playerctl");
            command.args([
                "--follow",
                "metadata",
                "--format",
                "{{artist}}\u{1f}{{title}}\u{1f}{{mpris:artUrl}}\u{1f}{{mpris:length}}",
            ]);
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            if let Ok(mut child) = command.spawn() {
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines() {
                        let Ok(line) = line else { break };
                        saw_line = true;
                        let mut parts = line.splitn(4, '\u{1f}');
                        let artist = parts.next().unwrap_or("").trim().to_string();
                        let title = parts.next().unwrap_or("").trim().to_string();
                        let art_url = parts.next().unwrap_or("").trim().to_string();
                        let length_us = parts
                            .next()
                            .unwrap_or("")
                            .trim()
                            .parse::<i64>()
                            .unwrap_or(0);
                        let metadata = Metadata {
                            artist,
                            title,
                            art_url,
                            length_us: length_us.max(0),
                        };
                        if sender.send(Update::Metadata(metadata)).is_err() {
                            let _ = child.kill();
                            return;
                        }
                    }
                }
                let _ = child.wait();
            }
            thread::sleep(if saw_line { RECONNECT_DELAY } else { IDLE_POLL });
        });
    }

    // Position sampler: only runs `playerctl position` while a player is
    // active; the bar interpolates between samples for a smooth progress bar.
    {
        let sender = sender.clone();
        let active = active.clone();
        thread::spawn(move || loop {
            thread::sleep(POSITION_POLL);
            if !active.load(Ordering::Relaxed) {
                continue;
            }
            let mut command = Command::new("playerctl");
            command.arg("position");
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            let Ok(output) = command.output() else {
                continue;
            };
            if !output.status.success() {
                continue;
            }
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(position) = text
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
            {
                if sender.send(Update::Position(position)).is_err() {
                    return;
                }
            }
        });
    }

    receiver
}

fn control(args: &[&str]) {
    let mut command = Command::new("playerctl");
    command
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().ok();
}

pub fn previous() {
    control(&["previous"]);
}

pub fn play_pause() {
    control(&["play-pause"]);
}

pub fn stop() {
    control(&["stop"]);
}

pub fn next() {
    control(&["next"]);
}

pub fn seek(seconds: f64) {
    let position = format!("{:.3}", seconds.max(0.0));
    control(&["position", &position]);
}

/// Converts an MPRIS `mpris:artUrl` into a local cover-art path. Eww's
/// `music_control` script strips `file://` with `cut -c8-`; this does the same
/// plus minimal percent-decoding for paths with spaces.
pub fn art_path(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let raw = if let Some(rest) = url.strip_prefix("file://") {
        rest
    } else if url.starts_with('/') {
        url
    } else {
        return None;
    };
    let path = percent_decode(raw);
    (!path.is_empty()).then_some(path)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                output.push(((high << 4) | low) as u8);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(artist: &str, title: &str, url: &str, length_us: i64) -> Metadata {
        Metadata {
            artist: artist.into(),
            title: title.into(),
            art_url: url.into(),
            length_us,
        }
    }

    #[test]
    fn metadata_label_matches_eww_format() {
        assert_eq!(metadata("Artist", "Title", "", 0).label(), "Artist - Title");
        assert_eq!(metadata("", "Only title", "", 0).label(), "Only title");
        assert_eq!(metadata("Only artist", "", "", 0).label(), "Only artist");
        assert_eq!(Metadata::default().label(), "");
    }

    #[test]
    fn art_url_maps_to_local_path() {
        assert_eq!(
            art_path("file:///home/user/Music/cover%20art.png").as_deref(),
            Some("/home/user/Music/cover art.png")
        );
        assert_eq!(
            art_path("/tmp/cover.jpg").as_deref(),
            Some("/tmp/cover.jpg")
        );
        assert_eq!(art_path("https://example.com/cover.jpg"), None);
        assert_eq!(art_path(""), None);
    }

    #[test]
    fn position_interpolates_while_playing_and_freezes_when_paused() {
        let start = Instant::now();
        let mut pb = Playback::default();
        pb.apply(
            Update::Metadata(metadata("Artist", "Title", "", 60_000_000)),
            start,
        );
        pb.apply(Update::Status(Status::Playing), start);
        let later = start + Duration::from_secs(5);
        assert!((pb.position(later) - 5.0).abs() < 1e-6);
        assert!((pb.progress(later) - 5.0 / 60.0).abs() < 1e-6);

        pb.apply(Update::Status(Status::Paused), later);
        let much_later = later + Duration::from_secs(10);
        assert!((pb.position(much_later) - 5.0).abs() < 1e-6);

        pb.apply(Update::Position(12.0), much_later);
        assert!((pb.position(much_later) - 12.0).abs() < 1e-6);
    }

    #[test]
    fn position_is_clamped_to_the_track_length() {
        let start = Instant::now();
        let mut pb = Playback::default();
        pb.apply(Update::Metadata(metadata("A", "B", "", 10_000_000)), start);
        pb.apply(Update::Status(Status::Playing), start);
        assert_eq!(pb.duration(), 10.0);
        assert_eq!(pb.position(start + Duration::from_secs(30)), 10.0);
        pb.apply(Update::Position(99.0), start);
        assert_eq!(pb.position(start), 10.0);
    }

    #[test]
    fn stopping_clears_track_and_visibility() {
        let start = Instant::now();
        let mut pb = Playback::default();
        assert!(!pb.visible());
        pb.apply(
            Update::Metadata(metadata("A", "B", "file:///tmp/a.png", 1_000_000)),
            start,
        );
        let applied = pb.apply(Update::Status(Status::Playing), start);
        assert!(applied.status_changed && applied.changed);
        assert!(pb.visible());
        let applied = pb.apply(Update::Status(Status::Stopped), start);
        assert!(applied.art_changed && applied.label_changed);
        assert!(!pb.visible());
        assert_eq!(pb.metadata, Metadata::default());
        assert_eq!(pb.position(start), 0.0);
    }

    #[test]
    fn changing_title_resets_position_and_reports_art_change() {
        let start = Instant::now();
        let mut pb = Playback::default();
        pb.apply(
            Update::Metadata(metadata("A", "One", "file:///tmp/one.png", 10_000_000)),
            start,
        );
        pb.apply(Update::Status(Status::Playing), start);
        let mid = start + Duration::from_secs(4);
        let applied = pb.apply(
            Update::Metadata(metadata("A", "Two", "file:///tmp/two.png", 20_000_000)),
            mid,
        );
        assert!(applied.label_changed && applied.art_changed);
        assert_eq!(pb.position(mid), 0.0);
        assert_eq!(pb.duration(), 20.0);

        let applied = pb.apply(
            Update::Metadata(metadata("A", "Two", "file:///tmp/two.png", 20_000_000)),
            mid,
        );
        assert!(!applied.changed);
    }

    #[test]
    fn length_only_metadata_change_still_requests_a_redraw() {
        let start = Instant::now();
        let mut pb = Playback::default();
        pb.apply(Update::Metadata(metadata("A", "B", "", 10_000_000)), start);
        assert_eq!(pb.duration(), 10.0);
        let applied = pb.apply(Update::Metadata(metadata("A", "B", "", 20_000_000)), start);
        assert!(applied.changed);
        assert!(!applied.label_changed && !applied.art_changed);
        assert_eq!(pb.duration(), 20.0);
    }

    #[test]
    fn missing_length_metadata_keeps_duration_for_the_same_track() {
        let start = Instant::now();
        let mut pb = Playback::default();
        pb.apply(
            Update::Metadata(metadata("Artist", "Title", "", 180_000_000)),
            start,
        );
        pb.apply(Update::Status(Status::Playing), start);
        let applied = pb.apply(
            Update::Metadata(metadata("Artist", "Title", "", 0)),
            start + Duration::from_secs(2),
        );
        assert_eq!(pb.duration(), 180.0);
        assert_eq!(pb.progress(start + Duration::from_secs(2)), 2.0 / 180.0);
        assert!(!applied.changed, "the preserved metadata is unchanged");

        // A genuinely different track without a length still starts at zero.
        pb.apply(
            Update::Metadata(metadata("Artist", "Other", "", 0)),
            start + Duration::from_secs(3),
        );
        assert_eq!(pb.duration(), 0.0);
    }

    #[test]
    fn zero_position_samples_do_not_rewind_playing_after_seek() {
        let start = Instant::now();
        let mut pb = Playback::default();
        pb.apply(
            Update::Metadata(metadata("Artist", "Title", "", 180_000_000)),
            start,
        );
        pb.apply(Update::Status(Status::Playing), start);
        let seek_at = start + Duration::from_secs(60);
        pb.seek_preview(90.0, seek_at);

        // Firefox reports Position as 0 while playing after SetPosition.
        let sample_at = seek_at + Duration::from_millis(500);
        pb.apply(Update::Position(0.0), sample_at);
        assert!((pb.position(sample_at) - 90.5).abs() < 1e-6);
        assert!((pb.progress(sample_at) - 90.5 / 180.0).abs() < 1e-6);

        // Real non-zero samples still resync, and pausing reports the true time.
        let real_at = seek_at + Duration::from_secs(1);
        pb.apply(Update::Position(91.0), real_at);
        assert!((pb.position(real_at) - 91.0).abs() < 1e-6);
        pb.apply(Update::Status(Status::Paused), real_at);
        pb.apply(Update::Position(91.0), real_at + Duration::from_secs(2));
        assert!((pb.position(real_at + Duration::from_secs(2)) - 91.0).abs() < 1e-6);

        // A stream stuck at zero from the start also keeps advancing locally
        // rather than resetting every 500 ms sample and hiding the fill.
        let mut fresh = Playback::default();
        fresh.apply(
            Update::Metadata(metadata("Artist", "Title", "", 180_000_000)),
            start,
        );
        fresh.apply(Update::Status(Status::Playing), start);
        for step in 1..=10 {
            let sample = start + Duration::from_millis(500 * step);
            fresh.apply(Update::Position(0.0), sample);
        }
        let after = start + Duration::from_millis(5_500);
        assert!(fresh.position(after) > 5.0);
        assert!(fresh.progress(after) > 5.0 / 180.0);
    }

    #[test]
    fn marquee_waits_for_delay_and_wraps() {
        assert_eq!(marquee_offset(5.0, 50.0, 50.0, 40.0), 0.0);
        assert_eq!(marquee_offset(0.5, 200.0, 100.0, 40.0), 0.0);
        let at_delay = marquee_offset(MARQUEE_DELAY, 200.0, 100.0, 40.0);
        assert_eq!(at_delay, 0.0);
        let moved = marquee_offset(MARQUEE_DELAY + 1.0, 200.0, 100.0, 40.0);
        assert!((moved - MARQUEE_SPEED).abs() < 1e-6);
        let cycle = 200.0 + 40.0;
        let wrapped = marquee_offset(MARQUEE_DELAY + cycle / MARQUEE_SPEED, 200.0, 100.0, 40.0);
        assert!(wrapped < 1e-6 || (wrapped - cycle).abs() < 1e-6);
    }
}
