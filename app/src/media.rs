//! The panel as a media player in Home Assistant (an ESPHome media player entity): Home Assistant,
//! and Music Assistant through it, plays a URL on the panel. Home Assistant's media proxy turns any
//! source into a 48 kHz 16-bit stereo WAV stream (the format the panel announces), which the panel
//! plays as it arrives. Alarms with music use it too: the music starts quietly and gets louder, on this player's
//! stream or on Sendspin's, heard even with the player muted while it rings (`prepare_ramp`, `alarm_gain`).

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::esphome::DeviceState;
use crate::voice::{Player, Sound};

/// ESPHome media player states (api.proto MediaPlayerState).
pub const IDLE: i32 = 1;
pub const PLAYING: i32 = 2;
pub const PAUSED: i32 = 3;
pub const ANNOUNCING: i32 = 4;

struct Parts {
    device: Arc<Mutex<DeviceState>>,
    notify: Sender<()>,
    player: Arc<Player>,
    ha_url: String,
}

static PARTS: OnceLock<Parts> = OnceLock::new();

struct Media {
    url: String,
    /// The gain on top of the panel's volume (0..1), as Home Assistant sets it.
    volume: f32,
    muted: bool,
    /// The URL is an alarm's music (it came while the alarm's quiet start held): it follows the ramp, then plays at
    /// the panel's own volume.
    alarm: bool,
    /// Audio has arrived for the current URL.
    flowing: bool,
}

static MEDIA: Mutex<Media> = Mutex::new(Media { url: String::new(), volume: 1.0, muted: false, alarm: false, flowing: false });
/// Each play gets a number; a stream whose number is old stops.
static GEN: AtomicU64 = AtomicU64::new(0);

pub fn init(device: Arc<Mutex<DeviceState>>, notify: Sender<()>, player: Arc<Player>, ha_url: String) {
    let _ = PARTS.set(Parts { device, notify, player, ha_url });
    publish(IDLE);
}

fn publish(state: i32) {
    let Some(p) = PARTS.get() else { return };
    let (volume, muted) = {
        let m = MEDIA.lock().unwrap();
        (m.volume, m.muted)
    };
    {
        let mut d = p.device.lock().unwrap();
        d.media_state = state;
        d.media_volume = volume;
        d.media_muted = muted;
    }
    let _ = p.notify.send(());
}

/// The gain now (the ramp of an alarm included).
fn gain() -> f32 {
    let (muted, alarm, volume) = {
        let m = MEDIA.lock().unwrap();
        (m.muted, m.alarm, m.volume)
    };
    // an alarm's music while its ring lasts: from its quiet start up to the panel's own volume, whatever gain the
    // player was left at, and heard even with the player muted (the mute itself stays as it is)
    if alarm {
        if let Some(g) = alarm_gain(true) {
            return g;
        }
    }
    if muted {
        0.0
    } else if alarm {
        1.0
    } else {
        volume.clamp(0.0, 1.0)
    }
}

/// An alarm's quiet start: from `from` of the panel's volume up to all of it in `secs`, linearly, counted from the
/// first audio of its music.
#[derive(Debug, Clone, Copy)]
struct Ramp {
    from: f32,
    secs: f32,
    asked: Instant,
    started: Option<Instant>,
}

/// An ask whose ring ended unseen, or whose music never came, lapses after a ring's longest minute and the rise.
const RAMP_LIMIT: Duration = Duration::from_secs(90);

impl Ramp {
    fn new(from: f32, secs: f32, asked: Instant) -> Self {
        Self { from: from.clamp(0.0, 1.0), secs: secs.max(0.1), asked, started: None }
    }

    /// The gain at `now`: `from` until the music's first audio (`audio`) starts the rise, all of the volume at its end.
    fn gain(&mut self, now: Instant, audio: bool) -> f32 {
        let started = match self.started {
            Some(t) => t,
            None if audio => *self.started.insert(now),
            None => return self.from,
        };
        (self.from + (1.0 - self.from) * (now.saturating_duration_since(started).as_secs_f32() / self.secs)).min(1.0)
    }

    fn lapsed(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.asked) > RAMP_LIMIT
    }
}

static RAMP: Mutex<Option<Ramp>> = Mutex::new(None);

/// The ramp's lock; the speaker thread reads it every 10 ms, so a panic elsewhere never poisons it for good.
fn ramp() -> MutexGuard<'static, Option<Ramp>> {
    RAMP.lock().unwrap_or_else(|e| e.into_inner())
}

/// An alarm asked Music Assistant for its music: it starts quietly and gets louder (`from` of the volume to all of
/// it in `secs`), whichever way it comes.
pub fn prepare_ramp(from: f32, secs: f32) {
    *ramp() = Some(Ramp::new(from, secs, Instant::now()));
}

/// The alarm's ring is over: its quiet start ends with it (music after it plays at the player's own volume and mute).
pub fn end_ramp() {
    *ramp() = None;
}

/// An alarm's music while its ring lasts: the gain of its quiet start for audio heard now, applied to each audio block
/// of both ways music comes, through the player's mute; `audio`: the block carries music (the first one starts the
/// rise). None without a ringing alarm's music: other music plays as it would.
pub fn alarm_gain(audio: bool) -> Option<f32> {
    let mut r = ramp();
    let now = Instant::now();
    if r.as_ref().is_some_and(|x| x.lapsed(now)) {
        *r = None;
    }
    r.as_mut().map(|x| x.gain(now, audio))
}

/// An alarm's quiet start holds (its music asked for, its ring not over).
fn ramp_holds() -> bool {
    ramp().as_ref().is_some_and(|x| !x.lapsed(Instant::now()))
}

/// Tests that use the alarm's quiet start (one state for the whole app) take turns.
#[cfg(test)]
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Whether audio is playing now (an alarm's music started).
pub fn flowing() -> bool {
    MEDIA.lock().unwrap().flowing
}

/// A command from Home Assistant (MediaPlayerCommandRequest).
pub fn command(cmd: Option<i32>, volume: Option<f32>, url: Option<String>, announcement: bool) {
    if let Some(v) = volume {
        MEDIA.lock().unwrap().volume = v.clamp(0.0, 1.0);
    }
    if let Some(url) = url.filter(|u| !u.is_empty()) {
        // music while an alarm's quiet start holds is the alarm's: it starts quietly
        play(&url, announcement, !announcement && ramp_holds());
        return;
    }
    match cmd {
        // play (again after a pause: the stream starts over), pause, stop, mute, unmute, toggle
        Some(0) => {
            let url = MEDIA.lock().unwrap().url.clone();
            if !url.is_empty() {
                play(&url, false, false);
            }
        }
        Some(1) => halt(PAUSED),
        Some(2) => halt(IDLE),
        Some(3) => MEDIA.lock().unwrap().muted = true,
        Some(4) => MEDIA.lock().unwrap().muted = false,
        Some(5) => {
            let playing = PARTS.get().is_some_and(|p| p.device.lock().unwrap().media_state == PLAYING);
            if playing {
                halt(PAUSED);
            } else {
                command(Some(0), None, None, false);
            }
        }
        _ => {}
    }
    let state = PARTS.get().map_or(IDLE, |p| p.device.lock().unwrap().media_state);
    publish(state);
}

/// Stops what plays (the state it leaves: idle or paused).
pub fn halt(state: i32) {
    GEN.fetch_add(1, Ordering::SeqCst);
    if let Some(p) = PARTS.get() {
        p.player.stop();
    }
    MEDIA.lock().unwrap().flowing = false;
    publish(state);
}

/// Plays a URL as a stream; `alarm`: an alarm's music (its quiet start, then the panel's own volume).
pub fn play(url: &str, announcement: bool, alarm: bool) {
    let Some(p) = PARTS.get() else { return };
    let url = if url.starts_with("http") { url.to_string() } else { format!("{}{url}", p.ha_url) };
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut m = MEDIA.lock().unwrap();
        m.url = url.clone();
        m.alarm = alarm;
        m.flowing = false;
    }
    p.player.stop();
    publish(if announcement { ANNOUNCING } else { PLAYING });
    let player = p.player.clone();
    std::thread::spawn(move || {
        let result = stream(&url, gen, &player);
        if GEN.load(Ordering::SeqCst) == gen {
            MEDIA.lock().unwrap().flowing = false;
            if let Err(e) = &result {
                eprintln!("nspanel-app: media: {}", crate::dev::private(&e));
            }
            publish(IDLE);
        }
    });
}

/// Reads the WAV stream and hands it to the player in 50 ms pieces (48 kHz mono, the gain applied).
fn stream(url: &str, gen: u64, player: &Player) -> Result<(), String> {
    let resp = ureq::AgentBuilder::new()
        .redirects(2)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
        .get(url)
        .call()
        .map_err(|e| e.to_string())?;
    let mut r = resp.into_reader();
    let (rate, channels) = wav_header(&mut r)?;
    let (tx, rx) = mpsc::sync_channel::<Vec<i16>>(40);
    player.play(Sound::Stream(rx));
    let frame = 2 * channels as usize;
    let mut buf = vec![0u8; frame * (rate as usize / 20)];
    let mut fill = 0;
    loop {
        if GEN.load(Ordering::SeqCst) != gen {
            return Ok(());
        }
        let n = r.read(&mut buf[fill..]).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        fill += n;
        let whole = fill / frame * frame;
        if whole == 0 {
            continue;
        }
        let g = gain();
        let mono = crate::voice::resample_to_48k(rate, channels, &buf[..whole]);
        let piece: Vec<i16> = mono.iter().map(|s| (*s as f32 * g) as i16).collect();
        buf.copy_within(whole..fill, 0);
        fill -= whole;
        MEDIA.lock().unwrap().flowing = true;
        if tx.send(piece).is_err() {
            return Ok(()); // the player dropped it (a stop)
        }
    }
    // let the last pieces play out
    drop(tx);
    while player.busy.load(Ordering::SeqCst) && GEN.load(Ordering::SeqCst) == gen {
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The WAV header of a stream (its data size may be unknown): rate and channels of 16-bit PCM.
fn wav_header(r: &mut impl Read) -> Result<(u32, u16), String> {
    let mut head = [0u8; 12];
    r.read_exact(&mut head).map_err(|e| e.to_string())?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err("not a WAV stream".into());
    }
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    loop {
        let mut ch = [0u8; 8];
        r.read_exact(&mut ch).map_err(|e| e.to_string())?;
        let len = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        match &ch[0..4] {
            b"fmt " => {
                // 16 to 40 bytes in any WAV: the length comes from the stream, so a longer one is refused before
                // anything is allocated for it
                if !(16..=64).contains(&len) {
                    return Err(format!("WAV format chunk of {len} bytes"));
                }
                let mut f = vec![0u8; len as usize];
                r.read_exact(&mut f).map_err(|e| e.to_string())?;
                channels = u16::from_le_bytes([f[2], f[3]]);
                rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
                bits = u16::from_le_bytes([f[14], f[15]]);
            }
            b"data" => break,
            _ => {
                // other chunks before the data (a LIST of tags) are small; skipped whole with their pad byte,
                // without keeping them
                let skip = len as u64 + (len & 1) as u64;
                if skip > 1 << 20 {
                    return Err(format!("WAV chunk of {len} bytes before the data"));
                }
                let skipped = std::io::copy(&mut (&mut *r).take(skip), &mut std::io::sink()).map_err(|e| e.to_string())?;
                if skipped < skip {
                    return Err("WAV stream ended in its header".into());
                }
            }
        }
    }
    if bits != 16 || !(8000..=48000).contains(&rate) || !(1..=2).contains(&channels) {
        return Err(format!("unsupported WAV stream ({rate} Hz, {channels} ch, {bits} bit)"));
    }
    Ok((rate, channels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: &[u8; 4], body: &[u8], len: u32) -> Vec<u8> {
        let mut c = id.to_vec();
        c.extend_from_slice(&len.to_le_bytes());
        c.extend_from_slice(body);
        c
    }

    fn fmt(rate: u32, channels: u16) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&channels.to_le_bytes());
        f.extend_from_slice(&rate.to_le_bytes());
        f.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        f.extend_from_slice(&(channels * 2).to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f
    }

    fn wav(chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut w = b"RIFF\xff\xff\xff\xffWAVE".to_vec();
        for c in chunks {
            w.extend_from_slice(c);
        }
        w
    }

    #[test]
    fn a_stream_header_with_tags_before_the_data() {
        let f = fmt(48000, 2);
        let head = wav(&[chunk(b"LIST", b"INFOabc\0", 7), chunk(b"fmt ", &f, 16), chunk(b"data", &[], u32::MAX)]);
        assert_eq!(wav_header(&mut &head[..]), Ok((48000, 2)));
    }

    #[test]
    fn lengths_from_the_stream_allocate_nothing_large() {
        let f = fmt(48000, 2);
        // a format chunk "4 GiB long" is refused at once
        let head = wav(&[chunk(b"fmt ", &f, u32::MAX)]);
        assert!(wav_header(&mut &head[..]).unwrap_err().contains("format chunk"));
        let head = wav(&[chunk(b"fmt ", &f[..8], 8)]);
        assert!(wav_header(&mut &head[..]).is_err());
        let head = wav(&[chunk(b"LIST", &[], u32::MAX), chunk(b"fmt ", &f, 16)]);
        assert!(wav_header(&mut &head[..]).unwrap_err().contains("before the data"));
        // a chunk longer than the stream
        let head = wav(&[chunk(b"LIST", b"INFO", 100)]);
        assert!(wav_header(&mut &head[..]).is_err());
    }

    #[test]
    fn an_alarm_ramp_waits_for_the_first_audio_then_rises_linearly_to_the_whole_volume() {
        let t0 = Instant::now();
        let mut r = Ramp::new(0.15, 30.0, t0);
        // quiet until the music's first audio, however late it comes
        assert_eq!(r.gain(t0 + Duration::from_secs(5), false), 0.15);
        let start = t0 + Duration::from_secs(10);
        assert_eq!(r.gain(start, true), 0.15);
        assert!((r.gain(start + Duration::from_secs(15), false) - 0.575).abs() < 1e-4);
        assert!((r.gain(start + Duration::from_secs(15), true) - 0.575).abs() < 1e-4);
        // never above the volume
        assert_eq!(r.gain(start + Duration::from_secs(30), true), 1.0);
        assert_eq!(r.gain(start + Duration::from_secs(600), true), 1.0);
        assert!(!r.lapsed(t0 + Duration::from_secs(90)));
        assert!(r.lapsed(t0 + Duration::from_secs(91)));
    }

    #[test]
    fn an_alarm_ramp_ends_with_the_ring_and_never_waits_without_a_limit() {
        let _turn = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        end_ramp();
        assert!(!ramp_holds());
        assert_eq!(alarm_gain(true), None);
        prepare_ramp(0.15, 30.0);
        assert!(ramp_holds());
        assert_eq!(alarm_gain(false), Some(0.15));
        let first = alarm_gain(true).unwrap();
        assert!((0.15..0.16).contains(&first), "{first}");
        end_ramp();
        assert!(!ramp_holds());
        assert_eq!(alarm_gain(true), None);
        // an ask nobody ended lapses by itself
        *ramp() = Some(Ramp::new(0.15, 30.0, Instant::now().checked_sub(Duration::from_secs(91)).expect("uptime")));
        assert!(!ramp_holds());
        assert_eq!(alarm_gain(false), None);
        assert!(ramp().is_none());
    }

    #[test]
    fn an_alarms_music_is_heard_through_the_players_mute_while_it_rings_and_the_mute_stays() {
        let _turn = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let set = |muted: bool, alarm: bool| {
            let mut m = MEDIA.lock().unwrap();
            m.muted = muted;
            m.alarm = alarm;
            m.volume = 0.4;
        };
        let muted = || MEDIA.lock().unwrap().muted;
        // the alarm's music on a muted player: heard from its quiet start while the alarm rings
        set(true, true);
        prepare_ramp(0.15, 30.0);
        let g = gain();
        assert!((0.15..0.16).contains(&g), "{g}");
        assert!(muted());
        // the ring is over: muted as before
        end_ramp();
        assert_eq!(gain(), 0.0);
        assert!(muted());
        // other music stays muted during a ring
        set(true, false);
        prepare_ramp(0.15, 30.0);
        assert_eq!(gain(), 0.0);
        end_ramp();
        // not muted: its own volume
        set(false, false);
        assert_eq!(gain(), 0.4);
        MEDIA.lock().unwrap().volume = 1.0;
    }
}
