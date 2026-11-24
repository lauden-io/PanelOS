//! Start-up hand-over from the boot splash (nspanel-splash).
//!
//! 1. The app asks for the display (SIGUSR1) once it has something current to
//!    show. The splash gives up DRM master and creates DONE ("<ms until it may
//!    end its waiting> <fade-back ms>"); its buffer stays on the screen and it
//!    plays on while the app opens the display, starts the GPU and builds the
//!    UI (opening the display changes nothing on the screen).
//! 2. Right before its first frame the app sends SIGUSR2: the splash ends on
//!    its finished picture (after its waiting light ran at least once) and
//!    creates STILL. The app reads the screen, and
//!    when it shows that picture (assets/start.rgba holds the same pixels in
//!    layers, from tools/splash/storyboard.py) the first frame is it to the
//!    pixel; `StartHandover` (ui/loading.slint) then opens it onto the pages.
//!    Another picture on the screen (an older splash) is shown as it is and
//!    fades. Without a splash (the app restarted) the start-up picture is the
//!    finished picture from the layers.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::display::{self, Display};
use crate::AppWindow;

const PIDFILE: &str = "/var/run/nspanel-splash.pid";
const DONE: &str = "/var/run/nspanel-splash.done";
const STILL: &str = "/var/run/nspanel-splash.still";

/// Longest wait for the splash to give up the display.
const DONE_TIMEOUT: Duration = Duration::from_secs(40);
/// Longest wait for its finished picture beyond the time it announced.
const STILL_SLACK: Duration = Duration::from_millis(1000);
/// Longest wait for its finished picture in any case.
const STILL_MAX: Duration = Duration::from_secs(15);

/// The finished picture in layers: the mark without its last dot, the last dot, the name.
const LAYERS: &[u8] = include_bytes!("../assets/start.rgba");

/// The splash after it gave up the display.
#[derive(Clone, Copy)]
pub struct Splash {
    pid: i32,
    done_at: Instant,
    /// Until its finished picture stands, from `done_at` (None: an older splash, whose picture
    /// stays as it is).
    left: Option<Duration>,
}

/// What the app's first frame shows.
pub struct StartPicture {
    /// The splash's picture stood (STILL) at this time.
    pub still_at: Option<Instant>,
    /// The time spent waiting for it.
    pub waited: Duration,
}

/// Asks the boot splash to hand the display over and waits until it has
/// (at most 40 s). None without a splash.
pub fn take_display() -> Option<Splash> {
    let pid: i32 = std::fs::read_to_string(PIDFILE).ok()?.trim().parse().ok()?;
    // SAFETY: plain kill(2).
    if unsafe { libc::kill(pid, libc::SIGUSR1) } != 0 {
        return None;
    }
    let started = Instant::now();
    while !Path::new(DONE).exists() && started.elapsed() < DONE_TIMEOUT {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = std::fs::read_to_string(DONE).unwrap_or_default();
    let ms: Vec<u64> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let left = ms.first().map(|&until| Duration::from_millis(until + ms.get(1).copied().unwrap_or(0)));
    eprintln!("nspanel-app: display taken over from the boot splash after {} ms", started.elapsed().as_millis());
    Some(Splash { pid, done_at: Instant::now(), left })
}

impl Splash {
    /// The app's first frame is ready: the splash ends on its finished picture.
    /// Waits until it stands; None when it did not come in time (or an older splash).
    fn finish(&self) -> Option<Instant> {
        let left = self.left?;
        // SAFETY: plain kill(2).
        unsafe { libc::kill(self.pid, libc::SIGUSR2) };
        let until = self.done_at + (left + STILL_SLACK).min(STILL_MAX);
        let until = until.max(Instant::now() + STILL_SLACK);
        while !Path::new(STILL).exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let still = Path::new(STILL).exists();
        eprintln!(
            "nspanel-app: splash picture {} {} ms after the hand-over",
            if still { "still" } else { "not still" },
            self.done_at.elapsed().as_millis()
        );
        still.then(Instant::now)
    }

    /// The splash may go: the app's start-up picture has gone.
    pub fn release(&self) {
        // SAFETY: plain kill(2).
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
        let _ = std::fs::remove_file(PIDFILE);
    }
}

/// One layer of the finished picture: x, y, width, height, premultiplied RGBA.
struct Layer<'a> {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgba: &'a [u8],
}

/// The layers of assets/start.rgba (u16 count, then per layer u16 x, y, w, h + RGBA).
fn layers(raw: &[u8]) -> Vec<Layer<'_>> {
    let rd = |i: usize| raw.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32);
    let mut out = Vec::new();
    let Some(n) = rd(0) else { return out };
    let mut at = 2;
    for _ in 0..n {
        let (Some(x), Some(y), Some(w), Some(h)) = (rd(at), rd(at + 2), rd(at + 4), rd(at + 6)) else { break };
        let len = (w * h * 4) as usize;
        let Some(rgba) = raw.get(at + 8..at + 8 + len) else { break };
        out.push(Layer { x, y, w, h, rgba });
        at += 8 + len;
    }
    out
}

/// The finished picture as the layers give it on black: RGB rows top down.
fn composed(layers: &[Layer], width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut rgb = vec![0u8; w * h * 3];
    for l in layers {
        for row in 0..l.h as usize {
            for col in 0..l.w as usize {
                let (x, y) = (l.x as usize + col, l.y as usize + row);
                if x >= w || y >= h {
                    continue;
                }
                let src = &l.rgba[(row * l.w as usize + col) * 4..][..3];
                let dst = &mut rgb[(y * w + x) * 3..][..3];
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = (*d).max(*s);
                }
            }
        }
    }
    rgb
}

/// How many pixels of two RGB pictures differ.
fn differing(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(3).zip(b.chunks_exact(3)).filter(|(p, q)| p != q).count() + a.len().abs_diff(b.len()) / 3
}

fn image(l: &Layer) -> slint::Image {
    let pic = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(l.rgba, l.w, l.h);
    slint::Image::from_rgba8_premultiplied(pic)
}

/// Longest time the start-up picture waits for the updater to say whether the panel shows what it fetches.
const UPDATER_WAIT: Duration = Duration::from_secs(3);
/// Frames drawn after the last page's before the picture opens (the opening then runs on a renderer past its first
/// draws of everything).
const SETTLE_FRAMES: u64 = 3;
/// Longest time the pages are drawn under the picture (from its first step; the wait for the splash not counted): a
/// page that takes longer does not keep the panel on the logo.
const WARM_MOST: Duration = Duration::from_secs(5);
/// The picture still held this long after its first step: the waiting light runs on the name (it never looks frozen).
const LIGHT_AFTER: Duration = Duration::from_secs(1);
/// The light fades out this long before the picture opens.
const LIGHT_OUT: Duration = Duration::from_millis(200);

/// The start-up picture after the first frame (the app's intro timer, every 20 ms): every page is drawn once under it
/// (the next page only once a frame showed the one before: the first frames on the GPU are slow, so a clock would
/// leave pages undrawn), a few frames more, then it opens onto them, not before 300 ms after the first frame and
/// 600 ms after the splash's picture stood. Held longer than 1 s, the splash's waiting light runs on the name, and it
/// fades out (200 ms) before the picture opens. While the panel shows what it fetches (`fetch_screen.rs`, an update's
/// first start without its bundles) the picture stays under that screen, and the app's frames count as on the screen
/// from then on (the update's health check waits for that).
pub struct Intro {
    warm_from: Instant,
    first: Option<Instant>,
    warm_next: i32,
    /// The frame count when the last page was put under the picture.
    warm_frame: Option<u64>,
    hold_until: Option<Instant>,
    kept: bool,
    /// The waiting light was switched off at the opening: the picture opens once it has faded.
    light_out_until: Option<Instant>,
}

/// What a step of the start-up picture did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntroStep {
    /// Nothing to tell.
    None,
    /// It opens onto the pages now.
    Opens,
    /// It stays under the fetch screen; the app's frames are on the screen now (once).
    Kept,
}

impl Intro {
    pub fn new(now: Instant) -> Intro {
        Intro { warm_from: now, first: None, warm_next: 0, warm_frame: None, hold_until: None, kept: false, light_out_until: None }
    }

    /// The first frame's start-up picture: the time spent waiting for the splash, and when its picture stood.
    pub fn started(&mut self, start: &StartPicture) {
        self.warm_from += start.waited;
        self.hold_until = start.still_at.map(|t| t + Duration::from_millis(600));
    }

    /// One step at `now`, with `frames` UI frames drawn so far; `fetching`: the fetch screen is up; `updater_ready`:
    /// the updater has read its notes.
    pub fn step(&mut self, ui: &AppWindow, now: Instant, frames: u64, fetching: bool, updater_ready: bool) -> IntroStep {
        use slint::{ComponentHandle, Model};
        let first = *self.first.get_or_insert(now);
        // held longer: the waiting light on the name (only while it is held; not under the fetch screen, which has its own)
        let held_long = !fetching && self.light_out_until.is_none() && now.saturating_duration_since(first) >= LIGHT_AFTER;
        let light = |ui: &AppWindow| {
            if held_long && ui.get_intro() && !ui.get_start_waiting() {
                ui.set_start_waiting(true);
            }
        };
        let n = ui.get_pages().row_count() as i32;
        let k = self.warm_next;
        let warming = now.saturating_duration_since(self.warm_from.max(first)) < WARM_MOST;
        // a frame has shown the page put under the picture last
        let shown = self.warm_frame.is_none_or(|f| frames > f);
        if k < n && warming {
            if shown {
                ui.set_warm_page(if k == ui.get_page() { -1 } else { k });
                self.warm_next = k + 1;
                self.warm_frame = Some(frames);
            }
            // a frame also when nothing under the picture changed (a still page: the shown one, or none moving)
            ui.window().request_redraw();
            light(ui);
            return IntroStep::None;
        }
        if !ui.get_intro() {
            return IntroStep::None;
        }
        ui.set_warm_page(-1);
        let settled = self.warm_frame.is_none_or(|f| frames >= f + SETTLE_FRAMES);
        if warming && !settled {
            ui.window().request_redraw();
        }
        let held = self.hold_until.is_none_or(|t| now >= t);
        if now.saturating_duration_since(first) < Duration::from_millis(300) || !held || (warming && !settled) {
            light(ui);
            return IntroStep::None;
        }
        if fetching {
            if self.kept {
                return IntroStep::None;
            }
            self.kept = true;
            ui.set_start_waiting(false);
            crate::update::FIRST_FRAME.store(true, std::sync::atomic::Ordering::SeqCst);
            eprintln!("nspanel-app: start-up picture stays under the fetch screen ({k} of {n} pages drawn under it)");
            return IntroStep::Kept;
        }
        if !updater_ready && now.saturating_duration_since(first) < UPDATER_WAIT {
            light(ui);
            return IntroStep::None;
        }
        // the waiting light fades out first
        if ui.get_start_waiting() {
            ui.set_start_waiting(false);
            self.light_out_until = Some(now + LIGHT_OUT);
            return IntroStep::None;
        }
        if self.light_out_until.is_some_and(|t| now < t) {
            return IntroStep::None;
        }
        eprintln!(
            "nspanel-app: start-up picture opens ({k} of {n} pages drawn under it, {} ms after its first step)",
            now.saturating_duration_since(first).as_millis()
        );
        ui.set_intro(false);
        IntroStep::Opens
    }
}

/// The finished logo's layers into the start-up picture (they are part of the app, not of the UI bundle).
pub fn set_layers(ui: &AppWindow) -> bool {
    let parts = layers(LAYERS);
    let [mark, dot, name] = &parts[..] else {
        eprintln!("nspanel-app: start-up picture layers missing ({} found)", parts.len());
        return false;
    };
    ui.set_start_mark(image(mark));
    ui.set_start_dot(image(dot));
    ui.set_start_name(image(name));
    ui.set_start_mark_x(mark.x as f32);
    ui.set_start_mark_y(mark.y as f32);
    ui.set_start_dot_x(dot.x as f32);
    ui.set_start_dot_y(dot.y as f32);
    ui.set_start_name_x(name.x as f32);
    ui.set_start_name_y(name.y as f32);
    true
}

/// Right before the first frame: the splash ends on its finished picture, and
/// the start-up picture is set from what the screen shows then.
pub fn start_picture(ui: &AppWindow, display: &Display, splash: Option<&Splash>) -> StartPicture {
    let started = Instant::now();
    let still_at = splash.and_then(Splash::finish);
    let waited = started.elapsed();
    set_layers(ui);
    let parts = layers(LAYERS);
    let read_from = Instant::now();
    let screen = match display.picture_on_screen() {
        Ok(screen) => screen,
        Err(e) => {
            eprintln!("nspanel-app: the picture on the screen cannot be read: {e}");
            None
        }
    };
    let lit = screen.as_ref().and_then(|(w, h, rgb)| display::lit_part(*w, *h, rgb).map(|part| (*w, *h, rgb, part)));
    match lit {
        Some((w, h, rgb, (x, y, pw, ph, rgba))) => {
            let differ = differing(rgb, &composed(&parts, w, h));
            eprintln!(
                "nspanel-app: start-up picture read from the screen in {} ms: {}",
                read_from.elapsed().as_millis(),
                if differ == 0 { "the finished logo, to the pixel".to_string() } else { format!("{differ} pixels differ from the finished logo") }
            );
            if differ != 0 {
                // another picture (an older splash): shown as it is, then it fades
                let pic = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, pw, ph);
                ui.set_start_picture(slint::Image::from_rgba8(pic));
                ui.set_start_picture_x(x as f32);
                ui.set_start_picture_y(y as f32);
                ui.set_start_style(1);
            }
        }
        None => eprintln!("nspanel-app: no picture on the screen: the start-up picture is the finished logo"),
    }
    StartPicture { still_at, waited }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layers_give_the_finished_logo() {
        let l = layers(LAYERS);
        assert_eq!(l.len(), 3, "mark, last dot, name");
        for layer in &l {
            assert_eq!(layer.rgba.len(), (layer.w * layer.h * 4) as usize);
            assert!(layer.x + layer.w <= 480 && layer.y + layer.h <= 480);
            // premultiplied: no colour above its alpha
            assert!(layer.rgba.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        }
        let rgb = composed(&l, 480, 480);
        assert_eq!(differing(&rgb, &rgb), 0);
        // the last dot is where the opening starts (ui/loading.slint StartHandover: 272, 219)
        assert_eq!((l[1].x + l[1].w / 2, l[1].y + l[1].h / 2), (272, 219));
        assert!(display::lit_part(480, 480, &rgb).is_some());
    }

    #[test]
    fn a_broken_layer_file_gives_no_layers() {
        assert!(layers(&[]).is_empty());
        assert!(layers(&[3, 0, 1, 0]).is_empty());
    }
}
