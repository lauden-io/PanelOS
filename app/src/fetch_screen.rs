//! The system image's app while it fetches the running version's bundles (the stock Android kept: an update's first
//! start, which has no bundles yet; or any repair of bundles the image's app runs without): instead of its plain pages
//! the panel keeps the start-up logo, with the waiting light on the name, and says in plain words what is going on.
//! The updater says what it does (`update::fetch_screen`); the words and the time estimate are made here.

use std::time::{Duration, Instant};

use crate::update::{FetchPhase, FetchScreen};
use crate::AppWindow;

/// The lines under the logo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lines {
    pub title: String,
    pub line: String,
    pub left: String,
    pub hint: String,
}

/// The download's speed, measured from what has come since it started.
#[derive(Default)]
pub struct Speed {
    /// The first sample of this download: when, bytes done, the total.
    first: Option<(Instant, u64, u64)>,
}

/// Bytes a second only after this much time and data (a first second's burst says little).
const MEASURE_FOR: Duration = Duration::from_secs(10);
const MEASURE_BYTES: u64 = 2 << 20;

impl Speed {
    /// The time left at `now`, when it can be told from the speed so far.
    pub fn left(&mut self, now: Instant, done: u64, total: u64) -> Option<Duration> {
        match self.first {
            // a new download (another total, or fewer bytes than before: started again)
            Some((_, d0, t0)) if t0 == total && done >= d0 => {}
            _ => {
                self.first = Some((now, done, total));
                return None;
            }
        }
        let (t0, d0, _) = self.first?;
        let (took, got) = (now.saturating_duration_since(t0), done - d0);
        if took < MEASURE_FOR || got < MEASURE_BYTES {
            return None;
        }
        let per_sec = got as f64 / took.as_secs_f64();
        Some(Duration::from_secs_f64(total.saturating_sub(done) as f64 / per_sec))
    }

    pub fn reset(&mut self) {
        self.first = None;
    }
}

fn mb(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

/// "about 20 minutes": whole minutes from two on, to the nearest five from ten minutes on.
fn about(left: Duration) -> String {
    let s = left.as_secs();
    if s < 60 {
        return "less than a minute left".into();
    }
    let min = (s + 30) / 60;
    if min < 2 {
        return "about a minute left".into();
    }
    let min = if min >= 10 { (min + 2) / 5 * 5 } else { min };
    if min >= 120 {
        return format!("about {} hours left", (min + 30) / 60);
    }
    format!("about {min} minutes left")
}

/// The words for what the updater does now.
pub fn lines(view: &FetchScreen, left: Option<Duration>) -> Lines {
    let title = if view.update_start { "Finishing the update" } else { "Fetching its files again" };
    let hint = "The panel restarts by itself, maybe more than once.".to_string();
    match view.phase {
        FetchPhase::Starting => Lines {
            title: title.into(),
            line: format!("PanelOS {} is starting for the first time.", view.version),
            left: "Its files come next. This can take several minutes.".into(),
            hint,
        },
        FetchPhase::Fetching => {
            let line = match view.fetched {
                Some((done, total)) if total > 0 => {
                    format!("Downloading its files: {} % ({} of {} MB)", (done * 100 / total).min(99), mb(done), mb(total).max(1))
                }
                _ => "Downloading its files".into(),
            };
            let left = match left {
                Some(l) => {
                    let mut t = about(l);
                    t[..1].make_ascii_uppercase();
                    t.push('.');
                    t
                }
                None => "This can take several minutes.".into(),
            };
            Lines { title: title.into(), line, left, hint }
        }
        FetchPhase::Waiting => Lines {
            title: title.into(),
            line: "Its files could not be downloaded yet.".into(),
            left: "It tries again in a few minutes.".into(),
            hint,
        },
        FetchPhase::Restarting => Lines {
            title: title.into(),
            line: "Its files are in place.".into(),
            left: "Restarting to use them.".into(),
            hint: String::new(),
        },
    }
}

/// Puts what the updater does now on the screen (every half second); true while the screen is up.
pub fn refresh(ui: &AppWindow, speed: &mut Speed, view: Option<FetchScreen>) -> bool {
    let Some(view) = view else {
        speed.reset();
        if ui.get_fetch_on() {
            ui.set_fetch_on(false);
        }
        return false;
    };
    let left = match (view.phase, view.fetched) {
        (FetchPhase::Fetching, Some((done, total))) => speed.left(Instant::now(), done, total),
        _ => {
            speed.reset();
            None
        }
    };
    let l = lines(&view, left);
    ui.set_fetch_title(l.title.into());
    ui.set_fetch_line(l.line.into());
    ui.set_fetch_left(l.left.into());
    ui.set_fetch_hint(l.hint.into());
    if !ui.get_fetch_on() {
        eprintln!("nspanel-app: the panel shows what it does while it fetches its files ({:?})", view.phase);
        ui.set_fetch_on(true);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(phase: FetchPhase, fetched: Option<(u64, u64)>) -> FetchScreen {
        FetchScreen { update_start: true, version: "0.1.0".into(), phase, fetched }
    }

    #[test]
    fn the_time_left_comes_from_the_speed_so_far() {
        let mut s = Speed::default();
        let t = Instant::now();
        let total = 229_000_000;
        assert_eq!(s.left(t, 0, total), None);
        // 190 KB a second for 10 s: 1.9 MB, not enough to tell
        assert_eq!(s.left(t + Duration::from_secs(10), 1_900_000, total), None);
        // 200 KB a second: the rest (225 MB) in 1125 s
        let left = s.left(t + Duration::from_secs(20), 4_000_000, total).unwrap();
        assert_eq!(left.as_secs(), 1125);
        assert_eq!(about(left), "about 20 minutes left");
        // a new download starts the measure again
        assert_eq!(s.left(t + Duration::from_secs(30), 0, 150_000_000), None);
        assert_eq!(about(Duration::from_secs(20)), "less than a minute left");
        assert_eq!(about(Duration::from_secs(70)), "about a minute left");
        assert_eq!(about(Duration::from_secs(150)), "about 3 minutes left");
        assert_eq!(about(Duration::from_secs(41 * 60)), "about 40 minutes left");
        assert_eq!(about(Duration::from_secs(150 * 60)), "about 3 hours left");
    }

    #[test]
    fn the_words_for_each_step() {
        let l = lines(&view(FetchPhase::Starting, None), None);
        assert_eq!(l.title, "Finishing the update");
        assert_eq!(l.line, "PanelOS 0.1.0 is starting for the first time.");
        assert!(l.hint.contains("more than once"));
        let l = lines(&view(FetchPhase::Fetching, Some((96_000_000, 229_000_000))), Some(Duration::from_secs(20 * 60)));
        assert_eq!(l.line, "Downloading its files: 41 % (96 of 229 MB)");
        assert_eq!(l.left, "About 20 minutes left.");
        let l = lines(&view(FetchPhase::Fetching, Some((0, 229_000_000))), None);
        assert_eq!(l.left, "This can take several minutes.");
        let l = lines(&view(FetchPhase::Waiting, None), None);
        assert!(l.left.contains("tries again"));
        let l = lines(&view(FetchPhase::Restarting, None), None);
        assert_eq!(l.left, "Restarting to use them.");
        let repair = FetchScreen { update_start: false, ..view(FetchPhase::Fetching, None) };
        assert_eq!(lines(&repair, None).title, "Fetching its files again");
    }
}
