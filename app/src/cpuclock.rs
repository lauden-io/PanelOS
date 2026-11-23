//! CPU clock control. The four cores share one clock (cpufreq policy0, governor schedutil, 600 … 1296 MHz), and
//! schedutil follows the busiest core: one core kept busy by the screensaver held all four at the top clock and its
//! top voltage (1.35 V). While nothing needs the speed the panel caps the top clock (`scaling_max_freq`; schedutil
//! still picks the clock below it), and it lifts the cap at once for a touch, voice, sound or music, a ringing timer,
//! the web view loading, or work that holds it (`hold`: an update).
//!
//! The cap of each state is in `POLICY`. A guard keeps any cap from starving the panel: every half second it reads how
//! busy the busiest core and the UI thread were and at what clock, and raises the cap at once when that load would
//! go over `RAISE_AT` under it (animated pages get the top clock, the moving screensaver clock what it needs); it
//! lowers the cap again only when the load has fitted under `LOWER_AT` of a lower one for `LOWER_AFTER`. Every change
//! of the cap is logged. Development (`dev.rs`, not in a release build): while `/tmp/nspanel-cpu-free` exists the panel
//! leaves the clock alone (the top clock is given back at once).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const POLICY_DIR: &str = "/sys/devices/system/cpu/cpufreq/policy0";
const FREE_FILE: &str = "/tmp/nspanel-cpu-free";

/// What the panel is doing, as far as the clock goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Load {
    /// Someone uses it (a touch in the last `AFTER_USE`), voice, sound or music, a ringing timer, the web view loading
    /// on screen, setup, a `hold`, the first minute after the start.
    Busy,
    /// The pages on screen, nobody touching them.
    Pages,
    /// Dashboard mode: the web view on screen, loaded, nobody touching it.
    Dashboard,
    /// The screensaver's clock face.
    Saver,
    /// The screen dark (screensaver "Screen off" or the quick setting).
    Dark,
}

/// The top clock of each state, MHz. Provisional, worked out but not yet measured on the panel. The operating points
/// and their voltages: 600 MHz 0.95 V (already the lowest CPU voltage), 816 1.05 V, 1008 1.175 V, 1200 1.30 V, 1296
/// 1.35 V; energy per cycle 50 / 60 / 76 / 93 / 100 %. Still pages and the dark screen need little (the idle app with
/// two wake words: 6.9 % of one core, measured at the top clock); the dashboard's page works in bursts when states
/// change; the moving screensaver clock takes about 70 % of a core at 1200–1296 MHz, about 90 % at 1008 MHz, more than
/// a core below. The guard lifts any of them that the load outgrows.
const POLICY: [(Load, u32); 5] = [
    (Load::Busy, 1296),
    (Load::Pages, 816),
    (Load::Dashboard, 1008),
    (Load::Saver, 1008),
    (Load::Dark, 600),
];

/// How long a touch keeps the top clock.
const AFTER_USE: Duration = Duration::from_secs(10);
/// The top clock after the start (pictures, fonts and the web view load).
const AFTER_START: Duration = Duration::from_secs(60);
/// The guard raises the cap when the busiest core or the UI thread would be busier than this under it …
const RAISE_AT: f32 = 0.90;
/// … and lowers it when the load would stay under this share of a lower cap for `LOWER_AFTER` (no back and forth).
const LOWER_AT: f32 = 0.75;
const LOWER_AFTER: Duration = Duration::from_secs(2);
/// How often the guard looks.
const GUARD_EVERY: Duration = Duration::from_millis(500);

fn top(load: Load) -> u32 {
    POLICY.iter().find(|(l, _)| *l == load).map_or(u32::MAX, |(_, mhz)| *mhz)
}

/// The cap for `load` given the clock the measured load needs (MHz), as an operating point of `steps` (ascending).
fn cap_for(load: Load, need_mhz: u32, steps: &[u32]) -> u32 {
    let floor = top(load).max(need_mhz);
    steps.iter().copied().find(|&s| s >= floor).or_else(|| steps.last().copied()).unwrap_or(floor)
}

/// The clock (MHz) that keeps a load at the share `at`: `busy` (0..1) measured at `avg_mhz`.
fn need(busy: f32, avg_mhz: f32, at: f32) -> u32 {
    (busy.clamp(0.0, 1.0) * avg_mhz / at).round() as u32
}

/// The guard's clock (MHz) after one look: raised at once to what the load needs at `RAISE_AT`, lowered to what it
/// needs at `LOWER_AT` once that has been lower for `LOWER_AFTER` (`lower_since`: since when).
fn guard(level: u32, busy: f32, avg_mhz: f32, lower_since: &mut Option<Instant>, now: Instant) -> u32 {
    let raise = need(busy, avg_mhz, RAISE_AT);
    if raise > level {
        *lower_since = None;
        return raise;
    }
    let lower = need(busy, avg_mhz, LOWER_AT);
    if lower >= level {
        *lower_since = None;
        return level;
    }
    match *lower_since {
        Some(t) if now.duration_since(t) >= LOWER_AFTER => {
            *lower_since = None;
            lower
        }
        Some(_) => level,
        None => {
            *lower_since = Some(now);
            level
        }
    }
}

/// What the UI says (state, from `follow`), what the voice side says, and the latest touch.
struct Inputs {
    load: Mutex<Load>,
    busy: Box<dyn Fn() -> bool + Send + Sync>,
    holds: Mutex<Vec<&'static str>>,
    /// ms since START of the last touch.
    used_ms: AtomicU64,
    wake: Condvar,
    woken: Mutex<bool>,
}

static START: OnceLock<Instant> = OnceLock::new();
static INPUTS: OnceLock<Inputs> = OnceLock::new();
/// The full top clock (kHz), to give it back at the end.
static FULL_KHZ: AtomicU64 = AtomicU64::new(0);
static CAPPED: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(format!("{POLICY_DIR}/{name}")).ok()
}

fn write_max(khz: u64) -> std::io::Result<()> {
    std::fs::write(format!("{POLICY_DIR}/scaling_max_freq"), khz.to_string())
}

/// Starts the control (UI thread: the guard measures this thread). `busy`: voice, sound, music or a ringing timer now.
/// Without a writable policy (the PC) it does nothing.
pub fn start(busy: impl Fn() -> bool + Send + Sync + 'static) {
    START.get_or_init(Instant::now);
    let steps: Vec<u32> = read("scaling_available_frequencies")
        .map(|s| s.split_whitespace().filter_map(|v| v.parse::<u32>().ok()).map(|khz| khz / 1000).collect())
        .unwrap_or_default();
    let full = read("cpuinfo_max_freq").and_then(|s| s.trim().parse::<u64>().ok());
    let (Some(full), false) = (full, steps.is_empty()) else {
        eprintln!("nspanel-app: cpu clock: no cpufreq policy, left alone");
        return;
    };
    let mut steps = steps;
    steps.sort_unstable();
    FULL_KHZ.store(full, Ordering::SeqCst);
    // a cap an earlier run left behind goes
    if let Err(e) = write_max(full) {
        eprintln!("nspanel-app: cpu clock: {e}, left alone");
        return;
    }
    let inputs = Inputs {
        load: Mutex::new(Load::Busy),
        busy: Box::new(busy),
        holds: Mutex::new(Vec::new()),
        used_ms: AtomicU64::new(0),
        wake: Condvar::new(),
        woken: Mutex::new(false),
    };
    if INPUTS.set(inputs).is_err() {
        return;
    }
    // SAFETY: gettid has no preconditions.
    let ui_tid = unsafe { libc::gettid() };
    eprintln!("nspanel-app: cpu clock: steps {steps:?} MHz, caps {POLICY:?}");
    std::thread::Builder::new().name("cpuclock".into()).spawn(move || run(steps, full, ui_tid)).ok();
}

/// A touch or another use of the panel: the top clock at once, for `AFTER_USE`.
pub fn lift() {
    let Some(inputs) = INPUTS.get() else { return };
    inputs.used_ms.store(now_ms(), Ordering::SeqCst);
    if CAPPED.load(Ordering::Relaxed) {
        *inputs.woken.lock().unwrap() = true;
        inputs.wake.notify_one();
    }
}

/// The top clock while `reason` holds (an update: its download, checks, writing, restart and the new version's
/// health check, `update.rs`).
pub fn hold(reason: &'static str, on: bool) {
    let Some(inputs) = INPUTS.get() else { return };
    let mut holds = inputs.holds.lock().unwrap();
    holds.retain(|r| *r != reason);
    if on {
        holds.push(reason);
        *inputs.woken.lock().unwrap() = true;
        inputs.wake.notify_one();
    }
}

/// The UI's state (UI thread, twice a second): `dark` when the screensaver keeps the screen dark.
pub fn follow(ui: &crate::AppWindow, dark: bool) {
    let Some(inputs) = INPUTS.get() else { return };
    let load = if ui.get_intro_visible()
        || ui.get_setup()
        || ui.get_voice_on()
        || ui.get_timers_ringing()
        || (ui.get_web_shown() && ui.get_web_loading())
    {
        Load::Busy
    } else if ui.get_screensaver_on() {
        if dark { Load::Dark } else { Load::Saver }
    } else if ui.get_web_shown() {
        Load::Dashboard
    } else {
        Load::Pages
    };
    let mut l = inputs.load.lock().unwrap();
    if *l != load {
        *l = load;
        if load == Load::Busy {
            *inputs.woken.lock().unwrap() = true;
            inputs.wake.notify_one();
        }
    }
}

/// The top clock back (the app ends).
pub fn release() {
    let full = FULL_KHZ.load(Ordering::SeqCst);
    if full > 0 && CAPPED.swap(false, Ordering::SeqCst) {
        let _ = write_max(full);
    }
}

/// Busy and total jiffies of each core, from /proc/stat.
fn core_times() -> Vec<(u64, u64)> {
    let Ok(stat) = std::fs::read_to_string("/proc/stat") else { return Vec::new() };
    stat.lines()
        .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        .map(|l| {
            let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
            let total: u64 = v.iter().take(8).sum();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            (total.saturating_sub(idle), total)
        })
        .collect()
}

/// The UI thread's CPU jiffies (utime + stime).
fn thread_time(tid: libc::pid_t) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/self/task/{tid}/stat")).ok()?;
    // after the name in parentheses: state is field 3, utime 14, stime 15
    let rest = &stat[stat.rfind(')')? + 2..];
    let v: Vec<&str> = rest.split_whitespace().collect();
    Some(v.get(11)?.parse::<u64>().ok()? + v.get(12)?.parse::<u64>().ok()?)
}

/// Time at each clock (MHz, units of 10 ms) since boot.
fn time_in_state() -> Vec<(u32, u64)> {
    read("stats/time_in_state")
        .map(|s| {
            s.lines()
                .filter_map(|l| {
                    let mut p = l.split_whitespace();
                    Some((p.next()?.parse::<u32>().ok()? / 1000, p.next()?.parse::<u64>().ok()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One look of the guard: the load of the last window.
struct Sample {
    cores: Vec<(u64, u64)>,
    ui: Option<u64>,
    states: Vec<(u32, u64)>,
    at: Instant,
}

impl Sample {
    fn take(tid: libc::pid_t) -> Self {
        Self { cores: core_times(), ui: thread_time(tid), states: time_in_state(), at: Instant::now() }
    }

    /// The busiest share (a core or the UI thread, 0..1) since `before`, and the average clock meanwhile (MHz).
    fn since(&self, before: &Sample, cap_mhz: u32) -> (f32, f32) {
        let core = self
            .cores
            .iter()
            .zip(&before.cores)
            .map(|((b1, t1), (b0, t0))| {
                let t = t1.saturating_sub(*t0);
                if t == 0 { 0.0 } else { b1.saturating_sub(*b0) as f32 / t as f32 }
            })
            .fold(0.0f32, f32::max);
        // USER_HZ is 100: jiffies are 10 ms
        let secs = self.at.duration_since(before.at).as_secs_f32().max(0.001);
        let ui = match (self.ui, before.ui) {
            (Some(a), Some(b)) => a.saturating_sub(b) as f32 / 100.0 / secs,
            _ => 0.0,
        };
        let (mut weighted, mut total) = (0f64, 0u64);
        for ((mhz, t1), (_, t0)) in self.states.iter().zip(&before.states) {
            let t = t1.saturating_sub(*t0);
            weighted += *mhz as f64 * t as f64;
            total += t;
        }
        let avg = if total > 0 { (weighted / total as f64) as f32 } else { cap_mhz as f32 };
        (core.max(ui), avg)
    }
}

fn run(steps: Vec<u32>, full_khz: u64, ui_tid: libc::pid_t) {
    let inputs = INPUTS.get().expect("cpu clock inputs");
    let full_mhz = (full_khz / 1000) as u32;
    let mut cap = full_mhz;
    let mut free = false;
    let mut before = Sample::take(ui_tid);
    // the clock the load needs (the guard), and since when a lower one would do
    let mut need_mhz = 0u32;
    let mut lower_since: Option<Instant> = None;
    loop {
        {
            let mut woken = inputs.woken.lock().unwrap();
            if !*woken {
                woken = inputs.wake.wait_timeout(woken, Duration::from_millis(100)).unwrap().0;
            }
            *woken = false;
        }
        if crate::dev::file(FREE_FILE) {
            if !free {
                free = true;
                eprintln!("nspanel-app: cpu clock: {FREE_FILE}: left alone");
                if write_max(full_khz).is_ok() {
                    cap = full_mhz;
                    CAPPED.store(false, Ordering::SeqCst);
                }
            }
            continue;
        }
        free = false;
        let used = now_ms().saturating_sub(inputs.used_ms.load(Ordering::SeqCst)) < AFTER_USE.as_millis() as u64
            && inputs.used_ms.load(Ordering::SeqCst) > 0;
        let starting = now_ms() < AFTER_START.as_millis() as u64;
        let held = inputs.holds.lock().unwrap().first().copied();
        let (load, why) = if used {
            (Load::Busy, "touch")
        } else if starting {
            (Load::Busy, "start")
        } else if let Some(reason) = held {
            (Load::Busy, reason)
        } else if (inputs.busy)() {
            (Load::Busy, "voice or sound")
        } else {
            let l = *inputs.load.lock().unwrap();
            (l, match l {
                Load::Busy => "screen",
                Load::Pages => "pages",
                Load::Dashboard => "dashboard",
                Load::Saver => "screensaver",
                Load::Dark => "dark screen",
            })
        };
        // the guard
        let now = Sample::take(ui_tid);
        if now.at.duration_since(before.at) >= GUARD_EVERY {
            let (busy, avg) = now.since(&before, cap);
            need_mhz = guard(need_mhz, busy, avg, &mut lower_since, now.at);
            before = now;
        }
        let want = if load == Load::Busy { full_mhz } else { cap_for(load, need_mhz, &steps).min(full_mhz) };
        if want != cap && write_max(want as u64 * 1000).is_ok() {
            let extra = if want > top(load) && load != Load::Busy { format!(", the load needs {need_mhz} MHz") } else { String::new() };
            eprintln!("nspanel-app: cpu clock: top {want} MHz ({why}{extra})");
            cap = want;
            CAPPED.store(cap < full_mhz, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: [u32; 5] = [600, 816, 1008, 1200, 1296];

    #[test]
    fn each_state_has_its_cap_and_busy_has_none() {
        assert_eq!(cap_for(Load::Busy, 0, &STEPS), 1296);
        assert_eq!(cap_for(Load::Pages, 0, &STEPS), 816);
        assert_eq!(cap_for(Load::Dashboard, 0, &STEPS), 1008);
        assert_eq!(cap_for(Load::Saver, 0, &STEPS), 1008);
        assert_eq!(cap_for(Load::Dark, 0, &STEPS), 600);
    }

    #[test]
    fn the_guard_lifts_a_cap_the_load_outgrows() {
        let t = Instant::now();
        let mut since = None;
        // the moving screensaver clock: 70 % of a core at about 1250 MHz fits under 1008 MHz (87 %)
        let level = guard(0, 0.70, 1250.0, &mut since, t);
        assert_eq!(cap_for(Load::Saver, level, &STEPS), 1008);
        // measured again at 1008 MHz: 87 % busy, it stays (no step up and down)
        let level = guard(level, 0.87, 1008.0, &mut since, t + Duration::from_millis(500));
        assert_eq!(cap_for(Load::Saver, level, &STEPS), 1008);
        // the animated home page: a full core at the top clock needs it
        assert_eq!(cap_for(Load::Pages, guard(0, 1.0, 1296.0, &mut None, t), &STEPS), 1296);
        // saturated at a cap: at least the next step up
        assert!(cap_for(Load::Pages, guard(816, 1.0, 816.0, &mut None, t), &STEPS) > 816);
        // never above the top
        assert_eq!(cap_for(Load::Pages, 5000, &STEPS), 1296);
    }

    #[test]
    fn the_guard_lowers_only_after_a_while() {
        let t = Instant::now();
        let mut since = None;
        // the top clock was needed; now the screen is still (10 % of a core at 1296 MHz)
        let level = guard(1296, 0.10, 1296.0, &mut since, t);
        assert_eq!(level, 1296);
        let level = guard(level, 0.10, 1296.0, &mut since, t + Duration::from_secs(1));
        assert_eq!(level, 1296);
        let level = guard(level, 0.10, 1296.0, &mut since, t + Duration::from_millis(2100));
        assert_eq!(cap_for(Load::Pages, level, &STEPS), 816);
        // a burst in between starts the wait again
        let mut since = None;
        let level = guard(1296, 0.10, 1296.0, &mut since, t);
        let level = guard(level, 0.95, 1296.0, &mut since, t + Duration::from_secs(1));
        let level = guard(level, 0.10, 1296.0, &mut since, t + Duration::from_millis(2100));
        assert!(level > 1200, "{level}");
    }

    #[test]
    fn proc_stat_lines_give_each_core() {
        // (the PC's own /proc/stat: one entry per core, busy never above total)
        let cores = core_times();
        assert!(!cores.is_empty());
        assert!(cores.iter().all(|(busy, total)| busy <= total));
    }
}
