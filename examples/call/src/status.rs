//! What the views show: the state of the client as one record, handed to
//! `.vs` whole each time it changes.

use std::time::Duration;

use viso::native::NativeData;

/// The client's connection to the signaling server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, NativeData)]
#[native(path = "call::Link")]
pub enum Link {
    /// Not signed in.
    #[default]
    SignedOut,
    /// Signing in: the socket opening, the name asked for.
    Connecting,
    /// Signed in: calls can be made and come in.
    Online,
    /// Signed in, the connection lost: it is opened again by itself.
    Offline,
}

/// Where the call stands, if there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, NativeData)]
#[native(path = "call::Phase")]
pub enum Phase {
    /// No call.
    #[default]
    Idle,
    /// Placed, ringing on the other side.
    Calling,
    /// Coming in, ringing here.
    Ringing,
    /// Answered; the two sides look for a path to each other.
    Connecting,
    /// Under way.
    Live,
}

/// How the call's path fares, for its indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, NativeData)]
#[native(path = "call::Quality")]
pub enum Quality {
    #[default]
    Good,
    Poor,
    Bad,
}

impl From<viso_rtc::Quality> for Quality {
    fn from(quality: viso_rtc::Quality) -> Quality {
        match quality {
            viso_rtc::Quality::Good => Quality::Good,
            viso_rtc::Quality::Poor => Quality::Poor,
            viso_rtc::Quality::Bad => Quality::Bad,
        }
    }
}

/// Everything the views show, as of `version`: a client's connection, who
/// is online, and its call.
#[derive(Debug, Clone, PartialEq, Default, NativeData)]
#[native(path = "call::Status")]
pub struct Status {
    /// Counts the changes: a view waiting for the next asks past it.
    pub version: i64,
    pub link: Link,
    /// The name signed in with, and the server.
    pub me: String,
    pub server: String,
    /// The others online, in order.
    pub people: Vec<String>,
    pub phase: Phase,
    /// Who the call is with.
    pub peer: String,
    /// Whether it came in.
    pub incoming: bool,
    /// Whether it carries pictures.
    pub video: bool,
    /// Whether this side's microphone is muted.
    pub muted: bool,
    /// Whether this side's camera is sent.
    pub camera: bool,
    /// Whether the sound plays on the loudspeaker, and whether the
    /// device has a choice of where (a phone: earpiece or speaker).
    pub speaker: bool,
    pub routes: bool,
    /// Whether the other side's pictures show under `live:remote`.
    pub remote_video: bool,
    /// Whether test media go in place of the microphone and camera.
    pub synthetic: bool,
    /// How long the call has been under way, in seconds.
    pub seconds: i64,
    pub quality: Quality,
    /// What the call's stats say of its path, for people: round trip,
    /// bitrates, codecs and the kind of path.
    pub detail: String,
    /// The bits a second the call sends and receives, in thousands.
    pub sent_kbps: i64,
    pub received_kbps: i64,
    /// The last thing to tell the user, and how many have been told: a
    /// view shows each new one for a moment.
    pub notice: String,
    pub notices: i64,
}

impl Status {
    /// Tells the user `text`.
    pub(crate) fn tell(&mut self, text: impl Into<String>) {
        self.notice = text.into();
        self.notices += 1;
    }

    /// Back to no call, the connection and the people as they are.
    pub(crate) fn end_call(&mut self) {
        *self = Status {
            version: self.version,
            link: self.link,
            me: std::mem::take(&mut self.me),
            server: std::mem::take(&mut self.server),
            people: std::mem::take(&mut self.people),
            synthetic: self.synthetic,
            notice: std::mem::take(&mut self.notice),
            notices: self.notices,
            ..Status::default()
        };
    }
}

/// How long a call lasted, as people read it: `0:07`, `12:30`, `1:02:03`.
pub fn clock(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A codec's media type as people name it: `video/h264` is H.264.
fn codec_name(media_type: &str) -> &str {
    match media_type {
        "audio/opus" => "Opus",
        "video/h264" => "H.264",
        "video/h265" => "H.265",
        "video/av1" => "AV1",
        other => other.rsplit('/').next().unwrap_or(other),
    }
}

/// What `stats` say of a call, in a line: `38 ms · ↑ 1.2 Mbit/s ↓ 980
/// kbit/s · Opus, H.264 · direct`.
pub(crate) fn detail(stats: &viso_rtc::Stats) -> String {
    let mut parts = Vec::with_capacity(4);
    match stats.rtt {
        Some(rtt) if rtt < Duration::from_millis(1) => parts.push("<1 ms".to_owned()),
        Some(rtt) => parts.push(format!("{} ms", rtt.as_millis())),
        None => {}
    }
    parts.push(format!(
        "↑ {} ↓ {}",
        bitrate(stats.send_bitrate),
        bitrate(stats.receive_bitrate)
    ));
    let loss = stats
        .received_loss
        .unwrap_or(0.0)
        .max(stats.sent_loss.unwrap_or(0.0));
    if loss >= 0.01 {
        parts.push(format!("{:.0}% lost", loss * 100.0));
    }
    let mut codecs: Vec<&str> = stats.codecs.iter().map(|c| codec_name(c)).collect();
    codecs.dedup();
    if !codecs.is_empty() {
        parts.push(codecs.join(", "));
    }
    if let Some(path) = stats.path {
        parts.push(
            if path.is_relayed() {
                "relayed"
            } else {
                "direct"
            }
            .to_owned(),
        );
    }
    parts.join(" · ")
}

/// Bits a second as people read them.
fn bitrate(bits: u64) -> String {
    if bits >= 1_000_000 {
        format!("{:.1} Mbit/s", bits as f64 / 1e6)
    } else {
        format!("{} kbit/s", bits / 1000)
    }
}

/// Whole seconds since `start`.
pub(crate) fn seconds(since: Duration) -> i64 {
    i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_reads_as_a_clock() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(7), "0:07");
        assert_eq!(clock(750), "12:30");
        assert_eq!(clock(3723), "1:02:03");
        assert_eq!(clock(-5), "0:00");
    }

    #[test]
    fn stats_read_as_a_line() {
        let mut stats = viso_rtc::Stats::default();
        stats.rtt = Some(Duration::from_millis(38));
        stats.send_bitrate = 1_250_000;
        stats.receive_bitrate = 980_000;
        stats.codecs = vec![
            "audio/opus".into(),
            "video/h264".into(),
            "video/h264".into(),
        ];
        assert_eq!(
            detail(&stats),
            "38 ms · ↑ 1.2 Mbit/s ↓ 980 kbit/s · Opus, H.264"
        );
    }
}
