//! The restart card: an update waits for its restart and the panel asks with its own card (`ui/restart_card.slint`).
//!
//! The updater (`update.rs`) says which card the update wants (`update::card`): the 15 s countdown ("Off" after an
//! install started in Home Assistant, "In a time window") or the question ("At a time I pick", whose normal button
//! opens a day and time picker). This module shows it at its moment, picks its texts and hands the answer back
//! (`update::answer`):
//! - no card over something more important: a ringing alarm or timer, a critical alert, a doorbell or camera ring, a
//!   voice conversation, the setup, pairing and connection screens, the home page's edit mode or lock, a notification
//!   window (the card comes after it closes);
//! - the countdown card at a quiet moment (no ring, no voice, nothing playing, nobody touching the panel for two
//!   minutes; it wakes the screen); the question when the panel is in use (not over the screensaver or a dark screen),
//!   until it is answered;
//! - its texts: a set at random each time a card opens, none again until every set has shown; the title, the accent
//!   button and the normal button of a set belong together; the version set only when both versions are known and the
//!   new one is the newer;
//! - the restart (the accent button, the countdown at its end, a picked time, Home Assistant's Restart now): the card
//!   closes, the whole screen fades to black and stays so until the panel's start-up picture.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::update::{self, Answer, Card, CardWant};
use crate::AppWindow;

/// The picker's days: today and 13 more.
const LAST_DAY: i32 = 13;
/// The default time picked: the next 03:00.
const DEFAULT_MINUTES: i32 = 3 * 60;
/// The card's close before the fade (30.2).
const CLOSE: Duration = Duration::from_millis(160);

#[derive(Default)]
struct Shown {
    /// The card on the screen.
    open: Option<CardWant>,
    /// 0 the question, 1 the day and time.
    step: i32,
    /// The picker: days from today, minutes of the day.
    day: i32,
    minutes: i32,
    /// The text sets shown since every set last showed.
    used: Vec<usize>,
    /// Answered: not shown again until the updater has taken the answer (a few seconds at most).
    answered: Option<Instant>,
    /// The screen fades to black for the restart (since).
    fade: Option<Instant>,
}

thread_local!(static SHOWN: RefCell<Shown> = RefCell::new(Shown::default()));

/// Twice a second (main.rs `tick`).
pub fn tick(ui: &AppWindow) {
    let want = update::card();
    let restarting = update::restarting();
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        if restarting {
            // the updater restarts the panel (Home Assistant's Restart now, a picked time): straight to black
            if s.open.is_some() {
                close(ui, &mut s);
            }
            if s.fade.is_none() {
                fade(ui, &mut s, Duration::ZERO);
            }
            return;
        }
        // a restart that did not start (the updater says why in the report): the screen comes back
        if s.fade.is_some_and(|t| t.elapsed() > Duration::from_secs(6)) {
            s.fade = None;
            ui.set_restart_fade(false);
        }
        if let Some(t) = s.answered {
            if want.is_some() && t.elapsed() < Duration::from_secs(5) {
                return;
            }
            s.answered = None;
        }
        let Some(want) = want else {
            if s.open.is_some() {
                close(ui, &mut s);
            }
            return;
        };
        if s.open.is_some() {
            // something more important came, or the question went under the screensaver: it comes back later
            if blocked(ui) || (want.card == Card::Ask && !in_use(ui)) || s.open.as_ref().map(|o| o.card) != Some(want.card) {
                close(ui, &mut s);
            }
            return;
        }
        let moment = match want.card {
            Card::Countdown => crate::quiet_now(ui),
            Card::Ask => in_use(ui),
        };
        if moment && !blocked(ui) {
            open(ui, &mut s, want);
        }
    });
}

/// Something more important is on the screen.
fn blocked(ui: &AppWindow) -> bool {
    crate::with_state(|s| s.ringing.is_some() || s.critical.is_some())
        || ui.get_timers_ringing()
        || ui.get_info_critical()
        || ui.get_cam_ring()
        || ui.get_voice_on()
        || crate::voice::busy()
        || !ui.get_paired()
        || ui.get_connecting()
        || ui.get_offline_cause() > 0
        || ui.get_setup()
        || ui.get_setup_pick_open()
        || ui.get_wifi_setup()
        || ui.get_wifi_password_open()
        || ui.get_hidden_open()
        || ui.get_home_editing()
        || ui.get_home_lock()
        || ui.get_pop_on()
        || ui.get_touch_test()
        || ui.get_prox_cal_on()
        || ui.get_intro_visible()
}

/// The panel is in use: its screen is on, not the screensaver.
fn in_use(ui: &AppWindow) -> bool {
    !ui.get_screensaver_on() && !crate::with_state(|s| s.screensaver || s.screen_off)
}

fn open(ui: &AppWindow, s: &mut Shown, want: CardWant) {
    let (title, now, later) = texts(&want, &mut s.used);
    ui.set_restart_title(title.into());
    ui.set_restart_now(now.into());
    ui.set_restart_later(later.into());
    ui.set_restart_fact(fact(&want).into());
    ui.set_restart_countdown(want.card == Card::Countdown);
    s.step = 0;
    ui.set_restart_step(0);
    let (day, minutes) = default_pick(crate::pages::now());
    s.day = day;
    s.minutes = minutes;
    show_pick(ui, s);
    if want.card == Card::Countdown {
        // it wakes the screen
        crate::wake(ui);
    }
    ui.set_restart_on(true);
    update::set_card_up(true);
    s.open = Some(want);
}

fn close(ui: &AppWindow, s: &mut Shown) {
    s.open = None;
    ui.set_restart_on(false);
    update::set_card_up(false);
}

/// The screen fades to black after `after` (the card's close first).
fn fade(ui: &AppWindow, s: &mut Shown, after: Duration) {
    s.fade = Some(Instant::now());
    if after.is_zero() {
        ui.set_restart_fade(true);
        return;
    }
    let weak = ui.as_weak();
    slint::Timer::single_shot(after, move || {
        if let Some(ui) = weak.upgrade() {
            if SHOWN.with(|s| s.borrow().fade.is_some()) {
                ui.set_restart_fade(true);
            }
        }
    });
}

/// The card's buttons, its countdown and the picker.
pub fn act(ui: &AppWindow, what: &str, value: &str) {
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        let Some(card) = s.open.as_ref().map(|o| o.card) else { return };
        match what {
            "restart.now" if s.step == 0 => restart(ui, &mut s, Answer::Now),
            "restart.timeout" if card == Card::Countdown && s.step == 0 => restart(ui, &mut s, Answer::Timeout),
            "restart.later" if s.step == 0 => {
                if card == Card::Countdown {
                    update::answer(Answer::Later);
                    answered(ui, &mut s);
                } else {
                    // "At a time I pick": the card becomes the day and time picker
                    s.step = 1;
                    show_pick(ui, &mut s);
                    ui.set_restart_step(1);
                }
            }
            "restart.back" if s.step == 1 => {
                s.step = 0;
                ui.set_restart_step(0);
            }
            "restart.set" if s.step == 1 => {
                let now = crate::pages::now();
                let (day, minutes) = fit_pick(now, s.day, s.minutes);
                update::answer(Answer::Set(epoch_of(now, day, minutes).max(0) as u64));
                answered(ui, &mut s);
            }
            "restart.day" if s.step == 1 => {
                s.day = (s.day + if value.starts_with('-') { -1 } else { 1 }).clamp(0, LAST_DAY);
                show_pick(ui, &mut s);
            }
            "restart.time" if s.step == 1 => {
                if let Ok(m) = value.trim().parse::<i32>() {
                    s.minutes = m.rem_euclid(1440);
                    show_pick(ui, &mut s);
                }
            }
            _ => {}
        }
    });
}

fn restart(ui: &AppWindow, s: &mut Shown, a: Answer) {
    update::answer(a);
    answered(ui, s);
    fade(ui, s, CLOSE);
}

fn answered(ui: &AppWindow, s: &mut Shown) {
    close(ui, s);
    s.answered = Some(Instant::now());
}

/// The picker's day and time, kept inside its range, on the screen.
fn show_pick(ui: &AppWindow, s: &mut Shown) {
    let now = crate::pages::now();
    let (day, minutes) = fit_pick(now, s.day, s.minutes);
    s.day = day;
    s.minutes = minutes;
    ui.set_restart_day(day_label(now, day).into());
    ui.set_restart_minutes(minutes);
}

/// The local minutes of the day now.
fn minutes_now(now: i64) -> i32 {
    let p = |f: &str| crate::pages::local_format(now, f).parse::<i32>().unwrap_or(0);
    p("%H") * 60 + p("%M")
}

/// The earliest time that may be picked today: 5 minutes on, on the next whole 5 minutes (≥ 1440: none today).
fn earliest_today(now: i64) -> i32 {
    (minutes_now(now) + 5 + 4) / 5 * 5
}

/// The default: the next 03:00 (today while it is still to come, else tomorrow).
fn default_pick(now: i64) -> (i32, i32) {
    if earliest_today(now) <= DEFAULT_MINUTES {
        (0, DEFAULT_MINUTES)
    } else {
        (1, DEFAULT_MINUTES)
    }
}

/// A day and time inside the range: today to 13 days on; today only from 5 minutes on.
fn fit_pick(now: i64, day: i32, minutes: i32) -> (i32, i32) {
    let first = earliest_today(now);
    let day = if first >= 1440 { day.clamp(1, LAST_DAY) } else { day.clamp(0, LAST_DAY) };
    let minutes = minutes.rem_euclid(1440);
    if day == 0 && minutes < first {
        (0, first)
    } else {
        (day, minutes)
    }
}

/// The picked day and time as seconds since the epoch.
fn epoch_of(now: i64, day: i32, minutes: i32) -> i64 {
    crate::cal::at(crate::cal::day_after(now, day as i64), minutes as i64)
}

fn day_label(now: i64, day: i32) -> String {
    match day {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => crate::pages::local_format(crate::cal::day_after(now, day as i64) + 12 * 3600, "%a %-d %b"),
    }
}

/// The plain line under the title.
fn fact(want: &CardWant) -> String {
    match &want.version {
        Some(v) if !v.is_empty() => format!("PanelOS {v} is ready."),
        _ => "A new PanelOS is ready.".into(),
    }
}

/// A text set (title, accent button, normal button): at random, none again until every set has shown; the version
/// set only with both versions known and the new one the newer.
fn texts(want: &CardWant, used: &mut Vec<usize>) -> (String, String, String) {
    let titles = crate::texts::list("restart.title");
    let versions = match &want.version {
        Some(new) if crate::update_pkg::compare(new, &want.running) == std::cmp::Ordering::Greater => Some((new.clone(), want.running.clone())),
        _ => None,
    };
    let barred: Vec<usize> = (0..titles.len()).filter(|&i| versions.is_none() && titles[i].contains("{new}")).collect();
    let usable = titles.len() - barred.len();
    if used.iter().filter(|i| !barred.contains(i)).count() >= usable {
        used.clear();
    }
    let avoid: Vec<usize> = used.iter().chain(barred.iter()).copied().collect();
    let (i, title) = crate::texts::pick("restart.title", &avoid);
    used.push(i);
    let fill = |t: String| match &versions {
        Some((new, old)) => t.replace("{new}", new).replace("{old}", old),
        None => t,
    };
    (fill(title), crate::texts::nth("restart.now", i), crate::texts::nth("restart.later", i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn want(version: Option<&str>, running: &str) -> CardWant {
        CardWant { card: Card::Ask, version: version.map(String::from), running: running.into() }
    }

    #[test]
    fn every_set_belongs_together_and_shows_once_before_any_again() {
        let n = crate::texts::list("restart.title").len();
        assert_eq!(n, 29);
        assert_eq!(crate::texts::list("restart.now").len(), n);
        assert_eq!(crate::texts::list("restart.later").len(), n);
        let mut used = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..n {
            let (title, now, later) = texts(&want(Some("0.1.2"), "0.1.1"), &mut used);
            let i = *used.last().unwrap();
            assert_eq!(now, crate::texts::nth("restart.now", i));
            assert_eq!(later, crate::texts::nth("restart.later", i));
            assert!(!title.contains('{'), "{title}");
            assert!(seen.insert(i), "set {i} twice");
        }
        assert_eq!(seen.len(), n);
        // the next round starts again
        texts(&want(Some("0.1.2"), "0.1.1"), &mut used);
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn the_version_set_only_with_a_newer_known_version() {
        let titles = crate::texts::list("restart.title");
        let v = titles.iter().position(|t| t.contains("{new}")).expect("the version set");
        for w in [want(None, "0.1.1"), want(Some("0.1.1"), "0.1.1"), want(Some("0.1.0"), "0.1.1")] {
            let mut used = Vec::new();
            for _ in 0..60 {
                let (title, _, _) = texts(&w, &mut used);
                assert!(!title.contains('{') && *used.last().unwrap() != v, "{title}");
            }
        }
        let mut used: Vec<usize> = (0..titles.len()).filter(|&i| i != v).collect();
        let (title, now, later) = texts(&want(Some("0.1.2"), "0.1.1"), &mut used);
        assert_eq!(title, "0.1.2 is the new 0.1.1.");
        assert_eq!((now.as_str(), later.as_str()), ("Try it on", "Next season"));
    }

    #[test]
    fn titles_carry_their_own_breaks() {
        for t in crate::texts::list("restart.title") {
            assert!(t.matches('\n').count() <= 1, "{t}");
            assert!(!t.ends_with('\n') && !t.starts_with('\n'), "{t}");
        }
    }

    #[test]
    fn the_picker_keeps_its_range() {
        // (local time: the test only needs whole minutes of a day)
        let now = crate::pages::now();
        let first = earliest_today(now);
        assert_eq!(first % 5, 0);
        assert!(first >= minutes_now(now) + 5);
        assert!(first < minutes_now(now) + 10);
        let (d, m) = default_pick(now);
        assert_eq!(m, 180);
        assert_eq!(d, if first <= 180 { 0 } else { 1 });
        // today only from 5 minutes on; never before today or past 13 days on
        if first < 1440 {
            assert_eq!(fit_pick(now, 0, first - 5), (0, first));
        }
        assert_eq!(fit_pick(now, -3, 600).0, if first >= 1440 { 1 } else { 0 });
        assert_eq!(fit_pick(now, 20, 600), (13, 600));
        assert_eq!(fit_pick(now, 2, 1500), (2, 60));
        // the time picked is that day's local time
        let at = epoch_of(now, 2, 15 * 60 + 30);
        assert_eq!(crate::pages::local_format(at, "%H:%M"), "15:30");
        assert_eq!(crate::cal::midnight(at), crate::cal::day_after(now, 2));
        assert_eq!(day_label(now, 0), "Today");
        assert_eq!(day_label(now, 1), "Tomorrow");
        assert_eq!(day_label(now, 5), crate::pages::local_format(at + 3 * 86400, "%a %-d %b"));
    }
}
