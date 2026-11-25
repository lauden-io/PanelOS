//! Updates from Home Assistant, A/B with a test boot (docs/decisions.md, "Updates").
//!
//! The stock U-Boot starts the recovery partition while the misc boot command (BCB) says so, else the boot
//! partition; a one-shot `reboot-to recovery` starts recovery once, and only while the BCB is empty. So the new
//! version always goes to recovery and the previous one stays in boot:
//!
//! 1. Home Assistant says "stage V": the parts are fetched from the integration (resumed per file) into
//!    `<data>/panelos/staging/V`, the manifest's signature and every part's SHA-256 are checked.
//! 2. The note "trying V" goes to `/mnt/persist/nspanel/update/trying.json`.
//! 3. Running from recovery: the running image is copied to boot (read back and compared); from boot it stays.
//! 4. The BCB is cleared (the default is now boot, the previous version), the new image (the package's kernel and
//!    ramdisk with this panel's own second stage, `bootimg.rs`) is written to recovery and read back.
//! 5. V's bundles go to `<data>/panelos/system/V` (immutable), next to the running and the previous version's.
//! 6. Ready: the restart follows Home Assistant's automatic update setting (at once from its Restart now; at a quiet
//!    moment; after the panel's own card: a 15 s countdown or a question with a day and time picker, `Card`), then
//!    `reboot-to recovery`. A start the update did not ask for (a power cut) goes straight on into the new version
//!    with the same one-shot start (`S00pending-update` before the splash, `startup` for one that got past it).
//! 7. The new system finds the note, checks its health (Wi-Fi, Home Assistant logged in, first frame, its bundles)
//!    and then makes itself the default (`nspanel-bootmode open`). `S41testboot` restarts it when that has not
//!    happened 180 s into the boot: the panel then comes up from boot with the previous version, which finds the
//!    note with another version and reports the failure.
//!
//! With the stock Android kept (Android in boot) there is room for one PanelOS only, so there is no A/B: the new
//! version is written over the running one in recovery, nothing is copied to boot, and there is no roll back. The
//! new version is the only PanelOS left once it is written, so the boot command is set back to recovery then: every
//! start brings it up (a power cut too), its start counts as the test start, and `S41testboot` clears the boot command
//! again when its health check fails, so the stock Android comes up, which is still reachable over ADB. Once the new
//! image is written, the running version's bundles are removed (its set and the files from before the sets; the
//! running app keeps reading them until the restart, see `retire_sets`), and only the new version's are kept.
//! Bundles that do not fit beside the running ones are fetched by the new version after its health check
//! (`check_set`), followed by one restart at a quiet moment that puts them in use.
//!
//! Reboot to Android (Home Assistant's `android`, only with the stock Android kept and no update under way): the boot
//! command is cleared and the panel restarts, so the stock Android starts from the boot partition. The stock firmware
//! writes its own recovery partition at its start, so PanelOS is gone from the panel after it; installing it again
//! brings it back. Never on a panel whose boot partition holds PanelOS.
//!
//! Development: `SIMULATE_ANDROID` makes a panel whose boot partition holds a PanelOS copy update as with the stock
//! Android kept, so that path can be tried on it; the boot partition is never written then (`boot_guard`).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::bootimg::{self, Header};
use crate::update_pkg::{self, Manifest, TrustedKey};

/// The health check's time (S41testboot restarts a test boot whose commit has not come by then).
pub const GUARD_SECS: u64 = 180;
/// No touch for this long counts towards a quiet moment.
pub const QUIET_SECS: u64 = 120;
/// Room left free on the data partition after a download.
const MARGIN: u64 = 32 << 20;
const CHUNK: usize = 1 << 20;
/// The most bytes a manifest or a signature may have.
const SMALL_MOST: u64 = 64 << 10;
/// The largest second stage taken from a slot (the stock device tree and the boot logo: about 0.3 MB).
const SECOND_MOST: u32 = 8 << 20;
/// Development (`dev-aids`): while this file exists, the panel updates as if the stock Android were in its boot
/// partition: that partition is never read as a PanelOS slot and never written, and `S10persist` leaves the data
/// partition unmounted, so the bundles live on the persistent partition as they do with Android kept. A release
/// build never looks at it.
pub const SIMULATE_ANDROID: &str = "/mnt/persist/nspanel/dev_simulate_android";
/// Next to the notes' folder: the app's ends with an error within 30 s of its start, one line each (boot id, uptime,
/// which app, exit status, seconds it ran), the last 30 (`S90nspanel-app`).
const CRASHES: &str = "app-crashes";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Recovery,
    Boot,
}

impl Slot {
    pub fn name(self) -> &'static str {
        match self {
            Slot::Recovery => "recovery",
            Slot::Boot => "boot",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Downloading,
    Verifying,
    Writing,
    ReadyToRestart,
    Restarting,
    Testing,
    Installed,
    Failed,
    Repairing,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Downloading => "downloading",
            State::Verifying => "verifying",
            State::Writing => "writing",
            State::ReadyToRestart => "ready_to_restart",
            State::Restarting => "restarting",
            State::Testing => "testing",
            State::Installed => "installed",
            State::Failed => "failed",
            State::Repairing => "repairing",
        }
    }

    /// A step during which the CPU keeps its top clock (`cpuclock::hold`): the download, the checks, writing, the
    /// restart and the new version's health check. (A repair holds it only while `check_set` runs: between its tries
    /// it waits for minutes.)
    pub fn holds_clock(self) -> bool {
        matches!(self, State::Downloading | State::Verifying | State::Writing | State::Restarting | State::Testing)
    }
}

/// What the panel tells Home Assistant (`update` in `panelos/report`, spec section 4).
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub installed: String,
    pub slot: Option<Slot>,
    /// The versions in recovery and boot (None: empty, unreadable or from before 0.1.0); None with Android kept.
    pub slots: Option<(Option<String>, Option<String>)>,
    pub android_kept: bool,
    pub state: State,
    pub target: Option<String>,
    pub progress: Option<u8>,
    pub error: Option<String>,
    pub rollback_available: bool,
    pub free_bytes: Option<u64>,
    pub keys: Value,
    /// The restart's plan while an update waits for it (`restart` in the report).
    pub plan: Option<Plan>,
    /// The latest choice on the panel about this update (`choice` in the report, for the integration's history).
    pub choice: Option<Choice>,
    /// The last stage found the version's system running already (the version and when): nothing was installed.
    pub same_image: Option<(String, u64)>,
    /// While an update's start runs (its test start, then its bundles fetched after the health check until the restart
    /// that puts them in use): how often the app stopped with an error within 30 s of its start in this boot
    /// (`S90nspanel-app` notes each in `app-crashes`); None otherwise.
    pub crashes: Option<u32>,
    /// What the system image's app shows while it fetches the running version's bundles (not in the report).
    pub screen: Option<FetchScreen>,
}

/// What the system image's app shows instead of its plain pages while it fetches the running version's bundles
/// (`fetch_screen.rs`): an update's first start with the stock Android kept, whose bundles come after its health
/// check, or a repair of bundles the image's app runs without.
#[derive(Clone, Debug, PartialEq)]
pub struct FetchScreen {
    /// An update's start (else a repair).
    pub update_start: bool,
    pub version: String,
    pub phase: FetchPhase,
    /// Bytes fetched and in all, while fetching.
    pub fetched: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchPhase {
    /// The new version's health check, or the moment before the fetching starts.
    Starting,
    Fetching,
    /// The fetching failed; it is tried again later.
    Waiting,
    /// The bundles are in place: the restart that puts them in use.
    Restarting,
}

impl Status {
    pub fn to_json(&self) -> Value {
        json!({
            "installed": self.installed,
            "slot": self.slot.map(Slot::name),
            "slots": self.slots.as_ref().map(|(r, b)| json!({"recovery": r, "boot": b})),
            "android_kept": self.android_kept,
            "state": self.state.name(),
            "target": self.target,
            "progress": self.progress,
            "error": self.error,
            "rollback_available": self.rollback_available,
            "free_bytes": self.free_bytes,
            "keys": self.keys,
            "restart": self.plan.as_ref().map(|p| json!({
                "card": p.card.map(Card::name),
                "at": p.at,
                "picked": p.picked,
                "postponed": p.postponed,
            })),
            "choice": self.choice.as_ref().map(|c| json!({
                "id": c.id,
                "what": c.what,
                "card": c.card.map(Card::name),
                "at": c.at,
                "time": c.time,
            })),
            "same_image": self.same_image.as_ref().map(|(v, t)| json!({"version": v, "time": t})),
            "crashes": self.crashes,
        })
    }
}

/// The card the panel shows before an update's restart (the integration's automatic updates): a 15 s countdown that
/// restarts by itself ("Off" after an install started in Home Assistant, "In a time window"), or a question without
/// one ("At a time I pick"), whose "later" picks a day and a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Card {
    Countdown,
    Ask,
}

impl Card {
    pub fn name(self) -> &'static str {
        match self {
            Card::Countdown => "countdown",
            Card::Ask => "ask",
        }
    }
}

/// An answer on the panel's card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The accent button: the restart now.
    Now,
    /// The normal button on the countdown card: not now ("Off": only Home Assistant restarts it from then on; in a
    /// time window: the next window).
    Later,
    /// The countdown ran out.
    Timeout,
    /// A restart time picked on the panel (seconds since the epoch).
    Set(u64),
}

/// How the update that waits restarts (kept in the note, so an app restart keeps it).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Plan {
    /// The card the panel shows first.
    pub card: Option<Card>,
    /// The end of the time window a countdown card came in (seconds since the epoch).
    pub until: Option<u64>,
    /// A restart time (seconds since the epoch): the first quiet moment from then, no card.
    pub at: Option<u64>,
    /// Where it was picked: "panel" or "ha".
    pub picked: Option<String>,
    /// Postponed on the panel: "off" (only Home Assistant's Restart now restarts it) or "window" (not in this window).
    pub postponed: Option<String>,
}

/// A choice on the panel (or what the panel did by itself) about the update that waits: "now", "later", "timeout",
/// "set" (a time picked), "time" (the picked time came), "unasked" (a start the update did not ask for went straight on
/// into the new version). Numbered per update, kept in the note.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Choice {
    pub id: u64,
    pub what: String,
    #[serde(default)]
    pub card: Option<Card>,
    #[serde(default)]
    pub at: Option<u64>,
    pub time: u64,
}

/// The panel's partitions and tools (or a fake one in the tests).
pub trait System {
    fn slot_size(&self, slot: Slot) -> Result<u64, String>;
    fn read_at(&self, slot: Slot, offset: u64, buf: &mut [u8]) -> Result<(), String>;
    fn write_at(&mut self, slot: Slot, offset: u64, data: &[u8]) -> Result<(), String>;
    /// Makes what was written durable and drops it from the page cache, so a read back comes from the eMMC.
    fn flush(&mut self, slot: Slot) -> Result<(), String>;
    /// The BCB says "boot-recovery" (`nspanel-bootmode status`).
    fn bcb_open(&self) -> Result<bool, String>;
    /// `nspanel-bootmode open` / `nspanel-bootmode android`.
    fn set_bcb_open(&mut self, open: bool) -> Result<(), String>;
    /// `reboot-to recovery` (the one-shot test boot) or a plain `reboot`.
    fn restart(&mut self, one_shot_recovery: bool) -> Result<(), String>;
    fn cmdline(&self) -> String;
    fn boot_id(&self) -> String;
    fn now(&self) -> u64;
    fn free_bytes(&self, path: &Path) -> Option<u64>;
    fn set_immutable(&self, path: &Path, on: bool) -> Result<(), String>;
    /// Development: the stock Android simulated (`SIMULATE_ANDROID`, as it was when the updater started).
    fn android_simulated(&self) -> bool {
        false
    }
}

/// The second line behind the slot decision: while the stock Android is simulated (development; also when the file
/// appeared after the start) nothing writes the boot partition. The updater writes only through `write_slot` and
/// `flush_slot`, and the panel's own `System` asks here too.
fn boot_guard<S: System + ?Sized>(sys: &S, slot: Slot) -> Result<(), String> {
    if slot == Slot::Boot && crate::dev::ON && (sys.android_simulated() || crate::dev::file(SIMULATE_ANDROID)) {
        let e = "the boot partition is not written while the stock Android is simulated (development)".to_string();
        eprintln!("nspanel-app: update: refused: {e}");
        return Err(e);
    }
    Ok(())
}

fn write_slot<S: System>(sys: &mut S, slot: Slot, offset: u64, data: &[u8]) -> Result<(), String> {
    boot_guard(sys, slot)?;
    sys.write_at(slot, offset, data)
}

fn flush_slot<S: System>(sys: &mut S, slot: Slot) -> Result<(), String> {
    boot_guard(sys, slot)?;
    sys.flush(slot)
}

/// Fetching a package's files from Home Assistant.
pub trait Fetch {
    /// Fetches `name` under `base` from byte `from` on and hands the bytes to `sink`. Ok(true): the bytes start at
    /// `from`; Ok(false): the server sent the whole file instead (it ignored the range).
    fn fetch(&self, base: &str, name: &str, from: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<bool, String>;
}

/// Where the updater keeps its files.
#[derive(Clone, Debug)]
pub struct Paths {
    /// The note and the last result (`/mnt/persist/nspanel/update`).
    pub notes: PathBuf,
    /// The bundle sets and the staging area (`/mnt/data/panelos`, `/mnt/persist/panelos` without a data partition).
    pub root: PathBuf,
    /// The trusted keys (`/etc/panelos/keys`).
    pub keys: PathBuf,
    /// The bundle files from before the sets (where `tools/install_bundles.sh` puts them and the boot scripts look
    /// last). With the stock Android kept they belong to the running version and go once a new one is written.
    pub old_bundles: Vec<PathBuf>,
}

impl Paths {
    pub fn system(&self) -> PathBuf {
        self.root.join("system")
    }
    pub fn set(&self, version: &str) -> PathBuf {
        self.system().join(version)
    }
    pub fn staging(&self, version: &str) -> PathBuf {
        self.root.join("staging").join(version)
    }
}

/// The note written before the restart into a new version.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    pub version: String,
    pub from: String,
    /// The new image's `panelos.id`.
    pub id: String,
    /// "writing", "ready" (written, waiting for the restart), "restarting", "unasked" (a start the update did not ask
    /// for went straight on into the new version: `S00pending-update`, `startup`).
    pub phase: String,
    pub boot_id: String,
    pub time: u64,
    #[serde(default)]
    pub android_kept: bool,
    /// The stock Android kept: bundles that did not fit beside the running version's come after the health check.
    #[serde(default)]
    pub bundles_later: bool,
    /// How the restart comes.
    #[serde(default)]
    pub plan: Plan,
    /// The latest choice on the panel.
    #[serde(default)]
    pub choice: Option<Choice>,
}

/// How far the test boot's health check came (written by the new system as each check passes, and as they change).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct HealthSeen {
    pub version: String,
    /// Each check as passed at least once.
    #[serde(default)]
    pub wifi: bool,
    #[serde(default)]
    pub ha: bool,
    #[serde(default)]
    pub frame: bool,
    #[serde(default)]
    pub bundles: bool,
    /// The app kept stopping (a crash loop of either app, `S90nspanel-app`) at some point.
    #[serde(default)]
    pub crash_loop: bool,
    /// The checks at the latest look: the commit needs all of them at the same moment.
    #[serde(default)]
    pub now: Option<Health>,
    /// All checks passed together, but the boot command could not be set (its error).
    #[serde(default)]
    pub default_failed: Option<String>,
}

/// The last update's result, kept until the next `stage` or `cancel`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Last {
    pub result: String,
    pub version: String,
    pub from: String,
    #[serde(default)]
    pub error: Option<String>,
    pub time: u64,
    /// Installed with bundles still to be fetched (`Note::bundles_later`): a restart follows once they are in place.
    #[serde(default)]
    pub bundles_later: bool,
    /// Nothing was installed: the version's system was the one running already.
    #[serde(default)]
    pub same_image: bool,
}

/// What the app says about its health right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Health {
    pub wifi: bool,
    pub ha: bool,
    pub frame: bool,
    pub bundles: bool,
    /// The app kept stopping in this boot (`S90nspanel-app`'s crash loop mark: the GPU app's, after which the image's
    /// app takes over, or the image app's): the new version never becomes the default then.
    pub crash_loop: bool,
}

impl Health {
    fn ok(&self) -> bool {
        self.wifi && self.ha && self.frame && self.bundles && !self.crash_loop
    }
}

/// `S90nspanel-app`'s mark of an app that kept stopping in this boot (`S41testboot` goes back at once on it).
pub const CRASH_LOOP: &str = "/tmp/nspanel-app-crashloop";

/// What the slots hold.
#[derive(Clone, Debug, Default)]
pub struct Slots {
    pub recovery: Option<Header>,
    pub boot: Option<Header>,
    /// The slot whose header carries the `panelos.id` of `/proc/cmdline`.
    pub running: Option<Slot>,
    /// The boot partition holds another system's image (the stock Android).
    pub android_kept: bool,
}

impl Slots {
    fn header(&self, slot: Slot) -> Option<&Header> {
        match slot {
            Slot::Recovery => self.recovery.as_ref(),
            Slot::Boot => self.boot.as_ref(),
        }
    }

    fn version(&self, slot: Slot) -> Option<String> {
        self.header(slot).filter(|h| h.is_panelos()).map(Header::name).filter(|n| !n.is_empty())
    }
}

/// A command from Home Assistant.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Stage { version: String, files_url: String },
    /// `within`: seconds left of the time window it came in (a quiet moment only until then).
    Restart { now: bool, within: Option<u64> },
    /// A restart that shows the panel's card first: the countdown at the first quiet moment (within `within`), or the
    /// question the next time the panel is in use.
    Ask { card: Card, within: Option<u64> },
    /// A restart time picked in Home Assistant (seconds since the epoch): the first quiet moment from then, no card.
    RestartAt { at: u64 },
    /// The panel's card was answered (from the app, not from Home Assistant).
    Answer(Answer),
    Rollback,
    Cancel,
    /// Reboot to Android (the stock Android kept only).
    Android,
}

/// The `update` event of the integration: `{"update": {...}}` or the flat `{"type": "update", ...}`.
pub fn command_of(event: &Value) -> Option<Command> {
    let u = match event.get("update") {
        Some(u) if u.is_object() => u,
        _ if event["type"] == "update" => event,
        _ => return None,
    };
    match u["action"].as_str()? {
        "stage" => {
            let version = u["version"].as_str()?.to_string();
            if !update_pkg::version_ok(&version) {
                return None;
            }
            let files_url = match u["files_url"].as_str() {
                Some(url) if url.starts_with("/api/") && !url.contains("..") && url.len() < 200 => {
                    if url.ends_with('/') {
                        url.to_string()
                    } else {
                        format!("{url}/")
                    }
                }
                Some(_) => return None,
                None => format!("/api/panelos/update/{version}/"),
            };
            Some(Command::Stage { version, files_url })
        }
        "restart" => {
            let within = u["within"].as_u64();
            if u["when"] == "now" {
                return Some(Command::Restart { now: true, within });
            }
            if let Some(at) = u["at"].as_u64() {
                return Some(Command::RestartAt { at });
            }
            Some(match u["card"].as_str() {
                Some("countdown") => Command::Ask { card: Card::Countdown, within },
                Some("ask") => Command::Ask { card: Card::Ask, within },
                _ => Command::Restart { now: false, within },
            })
        }
        "rollback" => Some(Command::Rollback),
        "cancel" => Some(Command::Cancel),
        "android" => Some(Command::Android),
        _ => None,
    }
}

enum Stop {
    Cancelled,
    Error(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Error(e)
    }
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

fn mb(n: u64) -> String {
    format!("{} MB", n.div_ceil(1_000_000))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Written beside and renamed, synced: a half-written file never counts.
fn write_json<T: Serialize>(path: &Path, v: &T) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp).map_err(io)?;
    f.write_all(&serde_json::to_vec(v).map_err(|e| e.to_string())?).map_err(io)?;
    f.sync_all().map_err(io)?;
    std::fs::rename(&tmp, path).map_err(io)?;
    if let Some(dir) = path.parent().and_then(|d| std::fs::File::open(d).ok()) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(io)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// A restart Home Assistant asked for: at once, or at a quiet moment (with `until`, only a quiet moment before it:
/// the end of the time window it came in).
#[derive(Clone, Copy, Debug)]
struct RestartAsked {
    now: bool,
    until: Option<Instant>,
}

/// The longest `within` taken (a time window is shorter than a day).
const WITHIN_MOST: u64 = 24 * 3600;

pub struct Updater<S: System, F: Fetch> {
    pub sys: S,
    fetch: F,
    pub paths: Paths,
    running: String,
    keys: Vec<TrustedKey>,
    pub status: Status,
    /// Set by a `cancel` from Home Assistant while a download runs.
    cancel: &'static AtomicBool,
    /// A restart asked for.
    restart_asked: Option<RestartAsked>,
    /// How the update that waits restarts (the note keeps it).
    plan: Plan,
    /// The latest choice on the panel (the note keeps it).
    choice: Option<Choice>,
    /// The panel's card is on the screen (the app says).
    pub card_up: fn() -> bool,
    /// The test boot's note while its health check runs.
    testing: Option<Note>,
    health_seen: HealthSeen,
    /// The running set still to be checked (once after the start) and when a repair is tried next.
    check_set_at: Option<Instant>,
    /// The bundles fetched after the health check, or repaired while the image's app runs, are in place: a restart
    /// at a quiet moment puts them in use.
    restart_for_bundles: bool,
    /// A repair that started over a failed update's state: that state (its target and reason) comes back after it.
    failed_before_repair: Option<(Option<String>, Option<String>)>,
    /// The app is the system image's own (no UI bundle in use, or the GPU app switched off): a repair is followed by
    /// the restart that puts the bundles in use.
    pub image_app: bool,
    /// Restarting to put the bundles in use (the image's app keeps saying so until the panel goes).
    restarting_for_bundles: bool,
    /// The fetch screen came for an update's start (its words stay so to the end).
    screen_for_update: bool,
    /// Whether the updater may lock files (the tests' temporary folders may not support it).
    pub lock_files: bool,
    /// A message for the panel's screen (title, text).
    pub notice: Option<(String, String)>,
    /// Hands the status out while a long step runs (the report's `update` object).
    pub on_status: fn(&Status),
    /// Whether the running version's set is what this boot mounted (`panel::health`'s bundle check).
    pub bundles_in_use: fn(&Paths, &str) -> bool,
}

impl<S: System, F: Fetch> Updater<S, F> {
    pub fn new(sys: S, fetch: F, paths: Paths, running: String, cancel: &'static AtomicBool) -> Self {
        let keys = update_pkg::load_keys(&paths.keys);
        let status = Status {
            installed: running.clone(),
            slot: None,
            slots: None,
            android_kept: false,
            state: State::Idle,
            target: None,
            progress: None,
            error: None,
            rollback_available: false,
            free_bytes: None,
            keys: update_pkg::keys_report(&keys),
            plan: None,
            choice: None,
            same_image: None,
            crashes: None,
            screen: None,
        };
        Updater {
            sys,
            fetch,
            paths,
            running,
            keys,
            status,
            cancel,
            restart_asked: None,
            plan: Plan::default(),
            choice: None,
            card_up: || false,
            testing: None,
            health_seen: HealthSeen::default(),
            check_set_at: None,
            restart_for_bundles: false,
            failed_before_repair: None,
            image_app: false,
            restarting_for_bundles: false,
            screen_for_update: false,
            lock_files: true,
            notice: None,
            on_status: |_| {},
            bundles_in_use: |_, _| false,
        }
    }

    // ---- slots -----------------------------------------------------------------------------------------------

    fn header_of(&self, slot: Slot) -> Option<Header> {
        let mut buf = vec![0u8; 4096];
        self.sys.read_at(slot, 0, &mut buf).ok()?;
        Header::parse(&buf)
    }

    /// Reads both headers and works out which slot runs.
    pub fn slots(&self) -> Slots {
        // the stock Android simulated: the boot partition is Android's, whatever it holds
        let simulated = crate::dev::ON && self.sys.android_simulated();
        let recovery = self.header_of(Slot::Recovery);
        let boot = if simulated { None } else { self.header_of(Slot::Boot) };
        let cmdline = self.sys.cmdline();
        let id = bootimg::panelos_id(&cmdline);
        let holds = |h: &Option<Header>| id.is_some() && h.as_ref().and_then(Header::panelos_id) == id;
        let running = match (holds(&recovery), holds(&boot)) {
            (true, false) => Some(Slot::Recovery),
            (false, true) => Some(Slot::Boot),
            // both slots the same kernel and ramdisk: U-Boot starts recovery while the BCB says so, else boot
            // (a one-shot into recovery happens only from the updater, with a note)
            (true, true) => Some(if self.sys.bcb_open().unwrap_or(false) { Slot::Recovery } else { Slot::Boot }),
            (false, false) => None,
        };
        let android_kept = simulated || boot.as_ref().is_some_and(|h| !h.is_panelos());
        Slots { recovery, boot, running, android_kept }
    }

    /// The SHA-256 of the image in a slot (its length from its header).
    fn slot_sha(&self, slot: Slot, len: u64) -> Result<String, String> {
        let mut h = Sha256::new();
        let mut buf = vec![0u8; CHUNK];
        let mut at = 0;
        while at < len {
            let n = ((len - at) as usize).min(CHUNK);
            self.sys.read_at(slot, at, &mut buf[..n])?;
            h.update(&buf[..n]);
            at += n as u64;
        }
        Ok(hex(&h.finalize()))
    }

    fn refresh(&mut self) {
        let s = self.slots();
        self.status.slot = s.running;
        self.status.android_kept = s.android_kept;
        self.status.slots = (!s.android_kept).then(|| (s.version(Slot::Recovery), s.version(Slot::Boot)));
        self.status.rollback_available = !s.android_kept
            && s.running == Some(Slot::Recovery)
            && s.version(Slot::Boot).is_some()
            && s.boot.as_ref().and_then(Header::panelos_id) != s.recovery.as_ref().and_then(Header::panelos_id)
            && matches!(self.status.state, State::Idle | State::Installed | State::Failed);
        self.status.free_bytes = self.free_bytes();
    }

    fn free_bytes(&self) -> Option<u64> {
        let mut p = self.paths.root.clone();
        loop {
            if p.exists() {
                return self.sys.free_bytes(&p);
            }
            if !p.pop() {
                return None;
            }
        }
    }

    fn set_state(&mut self, state: State, progress: Option<u8>) {
        self.status.state = state;
        self.status.progress = progress;
        self.status.plan = (state == State::ReadyToRestart).then(|| self.plan.clone());
        self.status.choice = self.choice.clone();
        self.refresh();
        self.note_screen();
        (self.on_status)(&self.status);
    }

    /// What the system image's app is to show now (`Status::screen`).
    pub fn note_screen(&mut self) {
        let screen = self.screen();
        // the bytes fetched so far stay while it fetches
        let fetched = self.status.screen.as_ref().and_then(|s| s.fetched);
        self.status.screen = screen.map(|s| FetchScreen { fetched: if s.phase == FetchPhase::Fetching { fetched } else { None }, ..s });
    }

    fn screen(&mut self) -> Option<FetchScreen> {
        if !self.image_app {
            return None;
        }
        // an update's start whose bundles come after its health check (a test start that expects its bundles
        // mounted gets no fetch screen: it fails, and its plain pages stay until the panel goes back)
        let later = match &self.testing {
            Some(n) => n.bundles_later,
            None => self.bundles_later_due(),
        };
        let phase = if self.restarting_for_bundles || self.restart_for_bundles {
            FetchPhase::Restarting
        } else if self.status.state == State::Repairing {
            if self.status.error.is_some() { FetchPhase::Waiting } else { FetchPhase::Fetching }
        } else if later {
            FetchPhase::Starting
        } else {
            return None;
        };
        self.screen_for_update |= later;
        Some(FetchScreen { update_start: self.screen_for_update, version: self.running.clone(), phase, fetched: None })
    }

    /// The plan and the latest choice into the note (an app restart keeps them) and the report.
    fn save_plan(&mut self) {
        let path = self.paths.notes.join("trying.json");
        if let Some(mut note) = read_json::<Note>(&path) {
            note.plan = self.plan.clone();
            note.choice = self.choice.clone();
            if let Err(e) = write_json(&path, &note) {
                eprintln!("nspanel-app: update: keeping the restart's plan: {e}");
            }
        }
        self.status.plan = (self.status.state == State::ReadyToRestart).then(|| self.plan.clone());
        self.status.choice = self.choice.clone();
        (self.on_status)(&self.status);
    }

    /// A choice on the panel (or what it did by itself), numbered on from the last one.
    fn choose(&mut self, what: &str, card: Option<Card>, at: Option<u64>) {
        let id = self.choice.as_ref().map_or(0, |c| c.id) + 1;
        eprintln!("nspanel-app: update: {what}{}", card.map(|c| format!(" ({} card)", c.name())).unwrap_or_default());
        self.choice = Some(Choice { id, what: what.into(), card, at, time: self.sys.now() });
    }

    /// The card the app shows now for the update that waits (None: none).
    pub fn card_wanted(&self) -> Option<Card> {
        if self.status.state != State::ReadyToRestart || self.plan.postponed.is_some() || self.plan.at.is_some() || self.restart_asked.is_some_and(|a| a.now) {
            return None;
        }
        self.plan.card
    }

    /// The target version and the running one (the card's texts).
    pub fn versions(&self) -> (Option<String>, String) {
        (self.status.target.clone(), self.running.clone())
    }

    fn set_progress(&mut self, progress: u8) {
        self.status.progress = Some(progress);
        (self.on_status)(&self.status);
    }

    fn fail_now(&mut self, version: &str, error: String) {
        self.fail_with("Update failed", version, error);
    }

    /// State `failed` with the reason (kept across restarts until the next stage or cancel) and a notice on the screen.
    fn fail_with(&mut self, title: &str, version: &str, error: String) {
        eprintln!("nspanel-app: update to {version}: {error}");
        let last = Last {
            result: "failed".into(),
            version: version.into(),
            from: self.running.clone(),
            error: Some(error.clone()),
            time: self.sys.now(),
            bundles_later: false,
            same_image: false,
        };
        let _ = write_json(&self.paths.notes.join("last.json"), &last);
        self.status.target = Some(version.into());
        self.status.error = Some(error.clone());
        self.status.same_image = None;
        self.notice = Some((title.into(), error));
        self.set_state(State::Failed, None);
    }

    /// The update of `version` counts as installed without a restart: its system is the one that runs (a stage of it,
    /// or the note of an update that wrote it again). Not a failure; the result says that nothing was new.
    fn installed_already(&mut self, version: &str, from: &str) {
        let now = self.sys.now();
        let last = Last {
            result: "installed".into(),
            version: version.into(),
            from: from.into(),
            error: None,
            time: now,
            bundles_later: false,
            same_image: true,
        };
        if let Err(e) = write_json(&self.paths.notes.join("last.json"), &last) {
            eprintln!("nspanel-app: update: keeping the result: {e}");
        }
        self.status.target = Some(version.into());
        self.status.error = None;
        self.status.same_image = Some((version.into(), now));
        self.set_state(State::Installed, None);
    }

    /// The note's image is the system that runs, and the boot partition holds it too: both partitions hold the same
    /// system (an update that wrote the running system again, as the updater did before such a stage counted as
    /// installed). There is nothing to try: no test start, and no failure when it starts from boot.
    fn same_image_in_both(&self, note: &Note, slots: &Slots) -> bool {
        let running = bootimg::panelos_id(&self.sys.cmdline()).map(str::to_string);
        !note.id.is_empty() && running.as_deref() == Some(note.id.as_str()) && slots.boot.as_ref().and_then(Header::panelos_id) == Some(note.id.as_str())
    }

    // ---- start -----------------------------------------------------------------------------------------------

    /// After the app starts: the note of an update under way, the last result, the test boot's health check.
    pub fn startup(&mut self) {
        let slots = self.slots();
        let note: Option<Note> = read_json(&self.paths.notes.join("trying.json"));
        let boot_id = self.sys.boot_id();
        self.check_set_at = Some(Instant::now());
        if let Some(mut note) = note {
            self.status.target = Some(note.version.clone());
            if note.boot_id == boot_id {
                // the same boot: the app started again
                if note.phase == "writing" {
                    self.forget_note();
                    self.fail_now(&note.version.clone(), format!("The update to {} stopped while it was being written (the panel's app ended). Install it again.", note.version));
                } else {
                    // the plan of the restart and the window a countdown card came in, as before the app ended
                    self.plan = note.plan.clone();
                    self.choice = note.choice.clone();
                    if let Some(until) = self.plan.until {
                        let left = until.saturating_sub(self.sys.now());
                        self.restart_asked = Some(RestartAsked { now: false, until: Some(Instant::now() + Duration::from_secs(left)) });
                    }
                    self.set_state(State::ReadyToRestart, None);
                }
                return;
            }
            if self.same_image_in_both(&note, &slots) {
                eprintln!(
                    "nspanel-app: update: PanelOS {} (its note: {}) is the system that runs, in both partitions: nothing to install",
                    note.version, note.phase
                );
                // recovery holds the same system, written and read back (not a write that stopped half way): it may be
                // the default again, which also ends S41testboot's wait for a test start that is none
                let recovery_holds_it = slots.recovery.as_ref().and_then(Header::panelos_id) == Some(note.id.as_str());
                if note.phase != "writing" && recovery_holds_it && matches!(self.sys.bcb_open(), Ok(false)) {
                    if let Err(e) = self.sys.set_bcb_open(true) {
                        eprintln!("nspanel-app: update: setting the boot command: {e}");
                    }
                }
                self.forget_note();
                self.installed_already(&note.version, &note.from);
                return;
            }
            if note.version == self.running && slots.running == Some(Slot::Recovery) {
                eprintln!("nspanel-app: update: test boot of {}: health check for {GUARD_SECS} s", note.version);
                self.health_seen = HealthSeen { version: note.version.clone(), ..Default::default() };
                let _ = write_json(&self.paths.notes.join("health.json"), &self.health_seen);
                self.choice = note.choice.clone();
                if note.phase == "ready" || note.phase == "unasked" {
                    // not the update's own restart: a start it did not ask for went straight on into this version
                    // (S00pending-update, `startup`; with the stock Android kept the boot command says recovery)
                    self.choose("unasked", None, None);
                }
                self.testing = Some(note);
                self.set_state(State::Testing, None);
                return;
            }
            let recovery_holds_it = slots.recovery.as_ref().and_then(Header::panelos_id) == Some(note.id.as_str());
            if note.phase == "ready" && recovery_holds_it && !self.sys.bcb_open().unwrap_or(true) {
                // a start the update did not ask for (a power cut, a crash) while it waited for its restart: written
                // and checked, so the panel goes straight on into it, with its one-shot test start and without a
                // card (S00pending-update does this before the boot splash; this is for a start that got past it)
                self.choice = note.choice.clone();
                note.boot_id = boot_id;
                note.phase = "unasked".into();
                if let Err(e) = write_json(&self.paths.notes.join("trying.json"), &note) {
                    eprintln!("nspanel-app: update: PanelOS {} waits for its restart; the note cannot be changed ({e})", note.version);
                    self.set_state(State::ReadyToRestart, None);
                    return;
                }
                eprintln!("nspanel-app: update: a start PanelOS {} did not ask for: going straight on into it (one-shot)", note.version);
                self.set_state(State::Restarting, None);
                if let Err(e) = self.sys.restart(true) {
                    note.phase = "ready".into();
                    let _ = write_json(&self.paths.notes.join("trying.json"), &note);
                    self.status.error = Some(format!("The restart failed: {e}"));
                    self.set_state(State::ReadyToRestart, None);
                }
                return;
            }
            let reason = self.failure_reason(&note);
            self.forget_note();
            self.fail_now(&note.version, reason);
            return;
        }
        match read_json::<Last>(&self.paths.notes.join("last.json")) {
            Some(last) if last.result == "failed" => {
                self.status.target = Some(last.version);
                self.status.error = last.error;
                self.set_state(State::Failed, None);
            }
            Some(last) if last.result == "installed" && last.version == self.running => {
                self.status.same_image = last.same_image.then(|| (last.version.clone(), last.time));
                self.status.target = Some(last.version);
                self.set_state(State::Installed, None);
            }
            _ => self.set_state(State::Idle, None),
        }
    }

    fn failure_reason(&self, note: &Note) -> String {
        // the same version number on both sides: another build of it was tried ("went back to" that very number would
        // read as nonsense)
        let back = if note.version == self.running {
            format!("the panel went back to the build of PanelOS {} it ran before", self.running)
        } else {
            format!("the panel went back to {}", self.running)
        };
        if note.phase == "writing" {
            return format!("The update to {} was interrupted while it was being written (a restart or a power cut); {back}. Install it again.", note.version);
        }
        if note.phase == "ready" {
            return format!("The panel restarted before PanelOS {} was tried, and the new version is gone; {back}. Install it again.", note.version);
        }
        let h: Option<HealthSeen> = read_json(&self.paths.notes.join("health.json"));
        let Some(h) = h.filter(|h| h.version == note.version) else {
            return format!("PanelOS {} did not start on this panel; {back}.", note.version);
        };
        if let Some(e) = &h.default_failed {
            return format!("PanelOS {} passed its checks but could not become the default ({e}); {back}.", note.version);
        }
        if h.crash_loop {
            return format!("The app of PanelOS {} kept stopping at its start; {back}.", note.version);
        }
        let mut missing = Vec::new();
        if !h.wifi {
            missing.push("connect to the Wi-Fi");
        }
        if !h.ha {
            missing.push("log in to Home Assistant");
        }
        if !h.frame {
            missing.push("show its screen");
        }
        if !h.bundles {
            missing.push("load its files");
        }
        if missing.is_empty() {
            // every check passed at some point, never all at the same moment: the ones off at the latest look were lost
            let now = h.now.unwrap_or_default();
            let mut lost = Vec::new();
            if h.now.is_some() {
                if !now.wifi {
                    lost.push("the Wi-Fi");
                }
                if !now.ha {
                    lost.push("its Home Assistant connection");
                }
                if !now.frame {
                    lost.push("its screen");
                }
                if !now.bundles {
                    lost.push("its files");
                }
            }
            if lost.is_empty() {
                return format!("PanelOS {} started, but its checks did not all pass at once within {} minutes; {back}.", note.version, GUARD_SECS / 60);
            }
            let what = match lost.len() {
                1 => lost[0].to_string(),
                n => format!("{} and {}", lost[..n - 1].join(", "), lost[n - 1]),
            };
            return format!("PanelOS {} started but lost {what} before all its checks passed; {back}.", note.version);
        }
        let what = match missing.len() {
            1 => missing[0].to_string(),
            n => format!("{} or {}", missing[..n - 1].join(", "), missing[n - 1]),
        };
        format!("PanelOS {} started but did not {what} within {} minutes; {back}.", note.version, GUARD_SECS / 60)
    }

    fn forget_note(&mut self) {
        let _ = std::fs::remove_file(self.paths.notes.join("trying.json"));
        let _ = std::fs::remove_file(self.paths.notes.join("health.json"));
    }

    // ---- the test boot ---------------------------------------------------------------------------------------

    /// The health check during a test boot: each check that passes is noted, and when all have, the new version
    /// becomes the default.
    pub fn health(&mut self, h: Health) {
        let Some(note) = self.testing.clone() else { return };
        // bundles that come after the check (the stock Android kept) cannot be mounted yet: the system image's app
        // runs meanwhile, and the check counts Wi-Fi, Home Assistant and the screen
        let h = Health { bundles: h.bundles || note.bundles_later, ..h };
        let seen = HealthSeen {
            version: note.version.clone(),
            wifi: self.health_seen.wifi || h.wifi,
            ha: self.health_seen.ha || h.ha,
            frame: self.health_seen.frame || h.frame,
            bundles: self.health_seen.bundles || h.bundles,
            crash_loop: self.health_seen.crash_loop || h.crash_loop,
            now: Some(h),
            default_failed: self.health_seen.default_failed.clone(),
        };
        if seen != self.health_seen {
            self.health_seen = seen;
            let _ = write_json(&self.paths.notes.join("health.json"), &self.health_seen);
        }
        if !h.ok() {
            return;
        }
        if let Err(e) = self.sys.set_bcb_open(true).and_then(|_| match self.sys.bcb_open()? {
            true => Ok(()),
            false => Err("the boot command did not stay set".into()),
        }) {
            // tried again at the next check; S41testboot restarts into the previous version after its time, which
            // then says why
            eprintln!("nspanel-app: update: cannot make {} the default: {e}", note.version);
            if self.health_seen.default_failed.as_deref() != Some(e.as_str()) {
                self.health_seen.default_failed = Some(e);
                let _ = write_json(&self.paths.notes.join("health.json"), &self.health_seen);
            }
            return;
        }
        let last = Last {
            result: "installed".into(),
            version: note.version.clone(),
            from: note.from.clone(),
            error: None,
            time: self.sys.now(),
            bundles_later: note.bundles_later,
            same_image: false,
        };
        let _ = write_json(&self.paths.notes.join("last.json"), &last);
        self.forget_note();
        self.testing = None;
        eprintln!(
            "nspanel-app: update: PanelOS {} passed its health check and is the default now{}",
            note.version,
            if note.bundles_later { "; its bundles are fetched next" } else { "" }
        );
        self.status.target = Some(note.version.clone());
        self.status.error = None;
        self.status.same_image = None;
        self.set_state(State::Installed, None);
        self.retire_sets(None);
    }

    pub fn testing(&self) -> bool {
        self.testing.is_some()
    }

    /// The app's crashes of an update's start into the report (`Status::crashes`).
    pub fn note_crashes(&mut self) {
        let start = self.testing.is_some() || self.bundles_later_due();
        self.status.crashes = start.then(|| {
            let Some(file) = self.paths.notes.parent().map(|p| p.join(CRASHES)) else { return 0 };
            let boot = self.sys.boot_id();
            let text = std::fs::read_to_string(file).unwrap_or_default();
            text.lines().filter(|l| l.split_whitespace().next() == Some(boot.as_str()) && l.split_whitespace().nth(3) != Some("0")).count() as u32
        });
    }

    // ---- commands --------------------------------------------------------------------------------------------

    pub fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Stage { version, files_url } => {
                if self.status.state == State::ReadyToRestart && self.status.target.as_deref() == Some(&version) {
                    return;
                }
                if matches!(self.status.state, State::Testing | State::Restarting | State::Writing) {
                    eprintln!("nspanel-app: update: stage {version} refused while {}", self.status.state.name());
                    return;
                }
                self.cancel.store(false, Ordering::SeqCst);
                let _ = std::fs::remove_file(self.paths.notes.join("last.json"));
                // (a restart for fetched bundles is replaced by this update's own)
                self.restart_for_bundles = false;
                self.status.error = None;
                self.status.same_image = None;
                self.status.target = Some(version.clone());
                self.restart_asked = None;
                self.plan = Plan::default();
                self.choice = None;
                match self.stage(&version, &files_url) {
                    Ok(true) => {
                        self.set_state(State::ReadyToRestart, None);
                    }
                    Ok(false) => {
                        // its system runs already: nothing written, the sets as they are
                        eprintln!("nspanel-app: update: PanelOS {version} is the system that runs already: nothing to install");
                        let _ = std::fs::remove_dir_all(self.paths.staging(&version));
                        let from = self.running.clone();
                        self.installed_already(&version, &from);
                    }
                    Err(Stop::Cancelled) => {
                        eprintln!("nspanel-app: update to {version}: cancelled");
                        let _ = std::fs::remove_dir_all(self.paths.staging(&version));
                        self.status.target = None;
                        self.set_state(State::Idle, None);
                    }
                    Err(Stop::Error(e)) => self.fail_now(&version, e),
                }
            }
            Command::Restart { now, within } => {
                if self.status.state == State::ReadyToRestart {
                    let now = now || self.restart_asked.is_some_and(|a| a.now);
                    // in a time window: a quiet moment only until the window ends
                    let until = within.map(|s| Instant::now() + Duration::from_secs(s.min(WITHIN_MOST)));
                    self.restart_asked = Some(RestartAsked { now, until });
                    // the latest restart Home Assistant asked for replaces the plan before (a card, a time, a
                    // postponement); its Restart now comes at once, without a card
                    self.plan = Plan::default();
                    // (a window missed before is done with)
                    self.status.error = None;
                    self.save_plan();
                } else {
                    eprintln!("nspanel-app: update: restart asked while {}", self.status.state.name());
                }
            }
            Command::Ask { card, within } => {
                if self.status.state == State::ReadyToRestart && !self.restart_asked.is_some_and(|a| a.now) {
                    let within = within.map(|s| s.min(WITHIN_MOST));
                    self.restart_asked = Some(RestartAsked { now: false, until: within.map(|s| Instant::now() + Duration::from_secs(s)) });
                    self.plan = Plan { card: Some(card), until: within.map(|s| self.sys.now() + s), ..Plan::default() };
                    self.status.error = None;
                    self.save_plan();
                } else {
                    eprintln!("nspanel-app: update: restart card asked while {}", self.status.state.name());
                }
            }
            Command::RestartAt { at } => {
                if self.status.state == State::ReadyToRestart && !self.restart_asked.is_some_and(|a| a.now) {
                    // picked in Home Assistant: the same value as a time picked on the panel, the later pick wins
                    self.restart_asked = None;
                    self.plan = Plan { at: Some(at), picked: Some("ha".into()), ..Plan::default() };
                    self.status.error = None;
                    self.save_plan();
                } else {
                    eprintln!("nspanel-app: update: restart time asked while {}", self.status.state.name());
                }
            }
            Command::Answer(a) => self.answer(a),
            Command::Rollback => self.rollback(),
            Command::Android => {
                if let Err(e) = self.to_android() {
                    eprintln!("nspanel-app: update: no reboot to Android: {e}");
                }
            }
            Command::Cancel => match self.status.state {
                State::ReadyToRestart if self.status.android_kept => {
                    // written over the running version: there is nothing to go back to (the next start brings up the
                    // new version anyway); the update goes on with its restart
                    let version = self.status.target.clone().unwrap_or_default();
                    eprintln!("nspanel-app: update: cancel refused, PanelOS {version} is written over the running version already");
                    self.status.error = Some(format!(
                        "PanelOS {version} is already written over the running version, so it cannot be cancelled; it starts with the next restart."
                    ));
                    (self.on_status)(&self.status);
                }
                State::ReadyToRestart => {
                    // the BCB stays clear: the next restart starts boot, the version that runs now
                    self.forget_note();
                    self.restart_asked = None;
                    self.plan = Plan::default();
                    self.choice = None;
                    self.status.target = None;
                    self.status.error = None;
                    self.set_state(State::Idle, None);
                }
                State::Failed | State::Installed | State::Idle => {
                    let _ = std::fs::remove_file(self.paths.notes.join("last.json"));
                    self.status.target = None;
                    self.status.error = None;
                    self.status.same_image = None;
                    self.set_state(State::Idle, None);
                    // the cancel that stopped a download is done with (a later repair must not see it)
                    self.cancel.store(false, Ordering::SeqCst);
                }
                // writing cannot be stopped half way; it ends by itself
                _ => {}
            },
        }
    }

    fn rollback(&mut self) {
        self.refresh();
        if !self.status.rollback_available {
            eprintln!("nspanel-app: update: no previous version to go back to");
            return;
        }
        let back = self.status.slots.as_ref().and_then(|s| s.1.clone()).unwrap_or_default();
        let was_open = self.sys.bcb_open();
        if let Err(e) = self.sys.set_bcb_open(false).and_then(|_| match self.sys.bcb_open()? {
            false => Ok(()),
            true => Err("the boot command did not clear".into()),
        }) {
            self.status.error = Some(format!("Going back to {back} failed: {e}"));
            self.refresh();
            return;
        }
        eprintln!("nspanel-app: update: going back to {back} (the boot partition)");
        let _ = std::fs::remove_file(self.paths.notes.join("last.json"));
        self.set_state(State::Restarting, None);
        if let Err(e) = self.sys.restart(false) {
            // no restart: the boot command goes back as it was, so the panel stays on the version it runs
            let stays = matches!(was_open, Ok(true))
                && self.sys.set_bcb_open(true).and_then(|_| self.sys.bcb_open()).is_ok_and(|open| open);
            let then = if stays {
                format!("It still runs {}; Roll back tries again.", self.running)
            } else {
                format!("It starts {back} at its next restart.")
            };
            self.fail_with("Roll back failed", &back, format!("Going back to {back} failed: the panel could not restart ({e}). {then}"));
        }
    }

    /// Reboot to Android: only when the boot partition holds another system's image (the stock Android; read here, so
    /// the development simulation, whose boot partition holds PanelOS, never counts) and no update is under way. The
    /// boot command is cleared and read back, then a plain restart; nothing else is written.
    fn to_android(&mut self) -> Result<(), String> {
        match self.header_of(Slot::Boot) {
            Some(h) if !h.is_panelos() => {}
            Some(_) => return Err("this panel does not keep the stock Android: its boot partition holds PanelOS".into()),
            None => return Err("the boot partition holds no system that starts".into()),
        }
        if !matches!(self.status.state, State::Idle | State::Installed | State::Failed) || self.testing.is_some() {
            return Err(format!("an update is under way ({})", self.status.state.name()));
        }
        let was_open = self.sys.bcb_open();
        self.sys
            .set_bcb_open(false)
            .and_then(|_| match self.sys.bcb_open()? {
                false => Ok(()),
                true => Err("it did not clear".into()),
            })
            .map_err(|e| format!("the boot command could not be cleared: {e}"))?;
        eprintln!("nspanel-app: update: reboot to Android (Home Assistant): the boot command is clear, the stock Android starts; its start writes its own recovery partition, so PanelOS is gone after it");
        if let Err(e) = self.sys.restart(false) {
            // no restart: the boot command goes back as it was, so the panel stays on PanelOS
            let stays = matches!(was_open, Ok(true)) && self.sys.set_bcb_open(true).and_then(|_| self.sys.bcb_open()).is_ok_and(|open| open);
            return Err(format!(
                "the panel could not restart ({e}); {}",
                if stays { "it stays on PanelOS" } else { "the stock Android starts at its next restart" }
            ));
        }
        Ok(())
    }

    /// The panel's card was answered.
    fn answer(&mut self, a: Answer) {
        if self.status.state != State::ReadyToRestart {
            eprintln!("nspanel-app: update: card answered ({a:?}) while {}", self.status.state.name());
            return;
        }
        let card = self.plan.card;
        match a {
            Answer::Now | Answer::Timeout => {
                if card.is_none() {
                    eprintln!("nspanel-app: update: card answered ({a:?}) without a card asked for");
                    return;
                }
                self.choose(if a == Answer::Now { "now" } else { "timeout" }, card, None);
                self.plan.card = None;
                self.restart_into_new();
            }
            Answer::Later => {
                if card != Some(Card::Countdown) {
                    return;
                }
                // "In a time window": not in this one (Home Assistant asks again in the next); "Off" (no window): no
                // card ever again for this update, only Home Assistant's Restart now restarts it
                let postponed = if self.plan.until.is_some() { "window" } else { "off" };
                self.restart_asked = None;
                self.choose("later", card, None);
                self.plan = Plan { postponed: Some(postponed.into()), ..Plan::default() };
                self.save_plan();
            }
            Answer::Set(at) => {
                if card != Some(Card::Ask) {
                    return;
                }
                self.restart_asked = None;
                self.choose("set", card, Some(at));
                self.plan = Plan { at: Some(at), picked: Some("panel".into()), ..Plan::default() };
                self.save_plan();
            }
        }
    }

    /// The restart into the waiting version: the note says "restarting", then the one-shot start into recovery while
    /// the boot command is clear (A/B), else (the stock Android kept: recovery is the default once the new version is
    /// written) a plain restart.
    fn restart_into_new(&mut self) {
        self.restart_asked = None;
        self.status.error = None;
        let Some(mut note) = read_json::<Note>(&self.paths.notes.join("trying.json")) else {
            self.fail_now(&self.status.target.clone().unwrap_or_default(), "The prepared update is gone; install it again.".into());
            return;
        };
        note.phase = "restarting".into();
        note.plan = self.plan.clone();
        note.choice = self.choice.clone();
        if let Err(e) = write_json(&self.paths.notes.join("trying.json"), &note) {
            self.status.error = Some(format!("The restart was not started: {e}"));
            return;
        }
        let one_shot = !self.sys.bcb_open().unwrap_or(false);
        eprintln!("nspanel-app: update: restarting into PanelOS {}{}", note.version, if one_shot { " (one-shot)" } else { "" });
        self.set_state(State::Restarting, None);
        if let Err(e) = self.sys.restart(one_shot) {
            note.phase = "ready".into();
            let _ = write_json(&self.paths.notes.join("trying.json"), &note);
            self.status.error = Some(format!("The restart failed: {e}"));
            self.set_state(State::ReadyToRestart, None);
        }
    }

    /// Once a second: a restart waiting for a quiet moment.
    pub fn tick(&mut self, quiet: bool) {
        if self.restart_for_bundles && matches!(self.status.state, State::Idle | State::Installed | State::Failed) {
            if quiet {
                // a plain restart: the boot command says the version that runs now, which mounts its bundles then
                self.restart_for_bundles = false;
                if self.bundles_later_due() && !self.clear_bundles_later() {
                    return;
                }
                let before = self.status.state;
                eprintln!("nspanel-app: update: restarting to put the bundles of PanelOS {} in use", self.running);
                self.restarting_for_bundles = true;
                self.set_state(State::Restarting, None);
                if let Err(e) = self.sys.restart(false) {
                    self.restarting_for_bundles = false;
                    self.status.error = Some(format!(
                        "The files of PanelOS {} are in place, but the restart failed ({e}); they take effect with the next restart.",
                        self.running
                    ));
                    self.set_state(before, None);
                }
            }
            return;
        }
        if self.status.state != State::ReadyToRestart {
            return;
        }
        // Home Assistant's Restart now: at once, no card
        if self.restart_asked.is_some_and(|a| a.now) {
            self.restart_into_new();
            return;
        }
        // a time picked (on the panel or in Home Assistant): the first quiet moment from then, no card
        if let Some(at) = self.plan.at {
            if quiet && self.sys.now() >= at {
                self.choose("time", None, Some(at));
                self.restart_into_new();
            }
            return;
        }
        // postponed on the panel: only a new command from Home Assistant brings the restart back
        if self.plan.postponed.is_some() {
            return;
        }
        let Some(asked) = self.restart_asked else { return };
        if asked.until.is_some_and(|t| Instant::now() >= t) {
            // a countdown card on the screen runs to its end
            if self.plan.card.is_some() && (self.card_up)() {
                return;
            }
            // the time window ended without a quiet moment: no restart; Home Assistant asks again in the next one
            self.restart_asked = None;
            self.plan = Plan::default();
            let version = self.status.target.clone().unwrap_or_default();
            eprintln!("nspanel-app: update: no quiet moment in the restart's time window; PanelOS {version} stays ready");
            self.status.error = Some(format!(
                "No quiet moment in the time window, so the panel did not restart; PanelOS {version} stays ready for the next one."
            ));
            self.save_plan();
            self.set_state(State::ReadyToRestart, None);
            return;
        }
        // a card: the app shows it at its moment, and its answer restarts (`answer`)
        if self.plan.card.is_some() || !quiet {
            return;
        }
        self.restart_into_new();
    }

    // ---- stage -----------------------------------------------------------------------------------------------

    fn cancelled(&self) -> Result<(), Stop> {
        if self.cancel.load(Ordering::SeqCst) {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }

    /// A small file of the package (manifest, signature), whole.
    fn fetch_small(&self, base: &str, name: &str) -> Result<Vec<u8>, String> {
        let mut data = Vec::new();
        self.fetch.fetch(base, name, 0, &mut |b| {
            if data.len() as u64 + b.len() as u64 > SMALL_MOST {
                return Err(format!("{name} is too large"));
            }
            data.extend_from_slice(b);
            Ok(())
        })?;
        Ok(data)
    }

    /// The manifest of a version, checked: signature, model, the version asked for, the oldest it updates from.
    fn manifest(&self, base: &str, version: &str) -> Result<(Manifest, Vec<u8>, Vec<u8>, String), String> {
        let bytes = self.fetch_small(base, "manifest.json").map_err(|e| format!("Fetching the package from Home Assistant failed: {e}"))?;
        let sig = self.fetch_small(base, "manifest.sig").map_err(|e| format!("Fetching the package's signature failed: {e}"))?;
        let key = update_pkg::verify(&bytes, &sig, &self.keys).map(|k| format!("'{}' key ({})", k.name, k.id()))?;
        let m = update_pkg::parse(&bytes)?;
        if m.version != version {
            return Err(format!("Home Assistant offered {version}, but the package is {}.", m.version));
        }
        if !update_pkg::may_update_from(&self.running, &m.min_from) {
            return Err(format!("PanelOS {} updates only from {} or newer; this panel runs {}.", m.version, m.min_from, self.running));
        }
        Ok((m, bytes, sig, key))
    }

    /// A kept set's file with this SHA-256 (it is linked instead of downloaded again).
    fn reusable(&self, sha256: &str, file: &str) -> Option<PathBuf> {
        let dirs = std::fs::read_dir(self.paths.system()).ok()?;
        for d in dirs.flatten() {
            let Ok(bytes) = std::fs::read(d.path().join("manifest.json")) else { continue };
            let Ok(m) = update_pkg::parse(&bytes) else { continue };
            if m.parts.iter().any(|p| p.file == file && p.sha256 == sha256) && d.path().join(file).is_file() {
                return Some(d.path().join(file));
            }
        }
        None
    }

    /// With the stock Android kept: the room the running version's bundles leave once `m` is written (`retire_sets`):
    /// the other versions' sets and the files from before the sets, on the same file system as the sets; not a file
    /// `m` takes over by a link, nor one with another link elsewhere.
    fn freed_by_update(&self, m: &Manifest) -> u64 {
        use std::os::unix::fs::MetadataExt;
        let mut root = self.paths.root.clone();
        let dev = loop {
            if let Ok(md) = std::fs::metadata(&root) {
                break md.dev();
            }
            if !root.pop() {
                return 0;
            }
        };
        let taken: Vec<PathBuf> = update_pkg::BUNDLES.iter().filter_map(|n| m.part(n)).filter_map(|p| self.reusable(&p.sha256, &p.file)).collect();
        let mut files = self.paths.old_bundles.clone();
        for d in std::fs::read_dir(self.paths.system()).into_iter().flatten().flatten() {
            if d.file_name().to_string_lossy() != m.version {
                files.extend(std::fs::read_dir(d.path()).into_iter().flatten().flatten().map(|f| f.path()));
            }
        }
        files
            .iter()
            .filter(|f| !taken.contains(f))
            .filter_map(|f| std::fs::symlink_metadata(f).ok())
            .filter(|md| md.is_file() && md.dev() == dev && md.nlink() == 1)
            .map(|md| md.len())
            .sum()
    }

    /// Ok(true): written and checked, ready for the restart; Ok(false): the package's system is the one that runs, so
    /// there is nothing to write.
    fn stage(&mut self, version: &str, base: &str) -> Result<bool, Stop> {
        // no way down by an update: the previous version comes back with Roll back (it is in the other slot)
        if update_pkg::compare(version, &self.running) == std::cmp::Ordering::Less {
            return Err(Stop::Error(format!(
                "PanelOS {version} is older than the {} this panel runs, and updates never go back. Roll back returns to the previous version.",
                self.running
            )));
        }
        eprintln!("nspanel-app: update: staging PanelOS {version} from {base}");
        self.set_state(State::Downloading, Some(0));
        let (m, bytes, sig, key) = self.manifest(base, version)?;
        eprintln!("nspanel-app: update: {version} signed by the {key}");
        // the package's system is the one that runs (the same kernel and ramdisk give the same id): writing it would
        // only put the running system into both partitions, over the previous version, and leave nothing to try
        let running_id = bootimg::panelos_id(&self.sys.cmdline()).map(str::to_string);
        if running_id.is_some() && bootimg::panelos_id(&m.boot.cmdline) == running_id.as_deref() {
            if let Some(why) = self.other_bundles(&m) {
                return Err(Stop::Error(why));
            }
            return Ok(false);
        }
        let slots = self.slots();
        let Some(running) = slots.running else {
            return Err(Stop::Error("This panel's system was built without update support, so it cannot update itself.".into()));
        };
        let image_len = bootimg::image_len(m.boot.page_size, m.part("kernel").unwrap().size, m.part("ramdisk").unwrap().size, self.second_len(&slots, running)? as u64);
        let recovery_size = self.sys.slot_size(Slot::Recovery)?;
        if image_len > recovery_size {
            return Err(Stop::Error(format!("PanelOS {version}'s image ({}) does not fit the recovery partition ({}).", mb(image_len), mb(recovery_size))));
        }
        if !slots.android_kept {
            let boot_size = self.sys.slot_size(Slot::Boot)?;
            if image_len > boot_size {
                return Err(Stop::Error(format!(
                    "PanelOS {version}'s image ({}) does not fit this panel's boot partition ({}), so it could not be the fallback later; the install guide's partition layout has room.",
                    mb(image_len),
                    mb(boot_size)
                )));
            }
        }

        // what to fetch: complete files in the staging folder count, kept sets' bundles are linked
        let staging = self.paths.staging(version);
        std::fs::create_dir_all(&staging).map_err(io)?;
        let mut fetch: Vec<(update_pkg::Part, u64)> = Vec::new();
        for p in &m.parts {
            let done = staging.join(&p.file);
            if done.is_file() && std::fs::metadata(&done).ok().map(|md| md.len()) == Some(p.size) {
                continue;
            }
            if update_pkg::BUNDLES.contains(&p.name.as_str()) && self.reusable(&p.sha256, &p.file).is_some() {
                continue;
            }
            let have = std::fs::metadata(staging.join(format!("{}.part", p.file))).map(|md| md.len()).unwrap_or(0).min(p.size);
            fetch.push((p.clone(), have));
        }
        let mut to_fetch: u64 = fetch.iter().map(|(p, have)| p.size - have).sum();
        eprintln!("nspanel-app: update: PanelOS {version}: {} in the package, {} to fetch", mb(m.total()), mb(to_fetch));
        let free = self.free_bytes().unwrap_or(0);
        let is_bundle = |p: &update_pkg::Part| update_pkg::BUNDLES.contains(&p.name.as_str());
        // With the stock Android kept the bundles share the settings partition, which has no room for two sets. The
        // running app reads its bundles until the restart (and a removed file that is still mounted frees its room
        // only once unmounted), so the new bundles that do not fit now come after the new version's health check,
        // into the room the running version's leave.
        let mut later = false;
        if to_fetch + MARGIN > free && slots.android_kept {
            let bundles: Vec<&update_pkg::Part> = fetch.iter().map(|(p, _)| p).filter(|p| is_bundle(p)).collect();
            let fetched_now: u64 = fetch.iter().filter(|(p, _)| !is_bundle(p)).map(|(p, have)| p.size - have).sum();
            let need: u64 = bundles.iter().map(|p| p.size).sum();
            if !bundles.is_empty() && fetched_now + MARGIN <= free {
                let freed = self.freed_by_update(&m);
                if need + MARGIN > free + freed {
                    return Err(Stop::Error(format!(
                        "Not enough space on the panel for PanelOS {version}'s files: they need {}, and {} is free even without the files of {}.",
                        mb(need + MARGIN),
                        mb(free + freed),
                        self.running
                    )));
                }
                eprintln!("nspanel-app: update: PanelOS {version}: its bundles ({}) come after its health check, once the bundles of {} are gone", mb(need), self.running);
                fetch.retain(|(p, _)| !is_bundle(p));
                to_fetch = fetched_now;
                later = true;
            }
        }
        if to_fetch + MARGIN > free {
            return Err(Stop::Error(format!("Not enough space on the panel for PanelOS {version}: it needs {} more, {} is free.", mb(to_fetch + MARGIN), mb(free))));
        }

        let total = to_fetch.max(1);
        let mut done_bytes = 0u64;
        for (p, have) in &fetch {
            self.download(base, p, *have, &staging, &mut done_bytes, total)?;
        }

        self.set_state(State::Verifying, None);
        for p in &m.parts {
            self.cancelled()?;
            let path = staging.join(&p.file);
            if path.is_file() {
                // downloaded files were hashed on the way; kernel and ramdisk are checked again right before writing
                continue;
            }
            if self.reusable(&p.sha256, &p.file).is_none() && !(later && is_bundle(p)) {
                return Err(Stop::Error(format!("The {} of the package is missing.", p.name)));
            }
        }
        self.cancelled()?;
        self.write(&m, &bytes, &sig, &slots, running, later)?;
        let _ = std::fs::remove_dir_all(&staging);
        Ok(true)
    }

    /// A package with the system that runs: why it is refused when its bundles are other than the running set's (an
    /// update never replaces the bundles alone; None: the same, or no set to compare with).
    fn other_bundles(&self, m: &Manifest) -> Option<String> {
        let set = update_pkg::parse(&std::fs::read(self.paths.set(&self.running).join("manifest.json")).ok()?).ok()?;
        let differ = update_pkg::BUNDLES.iter().any(|n| set.part(n).map(|p| &p.sha256) != m.part(n).map(|p| &p.sha256));
        differ.then(|| {
            format!(
                "PanelOS {} has the system this panel runs already but other files, and an update does not replace the files alone: give the package a version of its own.",
                m.version
            )
        })
    }

    fn second_len(&self, slots: &Slots, running: Slot) -> Result<u32, String> {
        let h = slots.header(running).ok_or("The running partition's image cannot be read.")?;
        if h.second_size == 0 || h.second_size > SECOND_MOST {
            return Err(format!("The running image's second stage ({} bytes) is not one this updater takes.", h.second_size));
        }
        Ok(h.second_size)
    }

    /// One part, resumed from `have` bytes, hashed on the way; renamed to its name only when the hash matches.
    fn download(&mut self, base: &str, p: &update_pkg::Part, mut have: u64, staging: &Path, done: &mut u64, total: u64) -> Result<(), Stop> {
        let part_path = staging.join(format!("{}.part", p.file));
        let mut h = Sha256::new();
        if have > 0 {
            // the bytes already here count into the hash
            let mut f = std::fs::File::open(&part_path).map_err(io)?;
            let mut buf = vec![0u8; CHUNK];
            let mut left = have;
            while left > 0 {
                let n = (left as usize).min(CHUNK);
                f.read_exact(&mut buf[..n]).map_err(io)?;
                h.update(&buf[..n]);
                left -= n as u64;
            }
        }
        std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&part_path).and_then(|f| f.set_len(have)).map_err(io)?;
        let mut file = std::io::BufWriter::with_capacity(CHUNK, std::fs::OpenOptions::new().append(true).open(&part_path).map_err(io)?);
        let mut tries = 0;
        loop {
            // a part fetched to its end before (only its check is left)
            if have >= p.size {
                break;
            }
            self.cancelled()?;
            let start = have;
            let mut got = 0u64;
            let cancel = self.cancel;
            let mut last_shown = Instant::now();
            let size = p.size;
            let publish = self.on_status;
            let mut shown = self.status.clone();
            let result = self.fetch.fetch(base, &p.file, have, &mut |bytes| {
                if cancel.load(Ordering::SeqCst) {
                    return Err("cancelled".into());
                }
                if start + got + bytes.len() as u64 > size {
                    return Err(format!("{} is longer than the manifest says", p.file));
                }
                file.write_all(bytes).map_err(io)?;
                h.update(bytes);
                got += bytes.len() as u64;
                if last_shown.elapsed() > Duration::from_millis(500) {
                    last_shown = Instant::now();
                    shown.progress = Some(((*done + got) * 100 / total).min(99) as u8);
                    if let Some(s) = shown.screen.as_mut() {
                        s.fetched = Some((*done + got, total));
                    }
                    publish(&shown);
                }
                Ok(())
            });
            self.status.progress = shown.progress;
            if let (Some(s), Some(n)) = (self.status.screen.as_mut(), shown.screen.as_ref()) {
                s.fetched = n.fetched;
            }
            match result {
                Ok(true) => {
                    have += got;
                    *done += got;
                }
                Ok(false) => {
                    // the whole file came instead of the rest: start the file again
                    drop(file);
                    let _ = std::fs::remove_file(&part_path);
                    *done = done.saturating_sub(have);
                    return self.download(base, p, 0, staging, done, total);
                }
                Err(e) if self.cancel.load(Ordering::SeqCst) || e == "cancelled" => {
                    file.flush().map_err(io)?;
                    return Err(Stop::Cancelled);
                }
                Err(e) => {
                    have += got;
                    *done += got;
                    tries += 1;
                    if tries >= 5 {
                        file.flush().map_err(io)?;
                        return Err(Stop::Error(format!("Fetching {} from Home Assistant failed: {e}", p.file)));
                    }
                    eprintln!("nspanel-app: update: {}: {e}; going on from byte {have}", p.file);
                    std::thread::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 2000 }));
                    continue;
                }
            }
            if have >= p.size {
                break;
            }
            tries += 1;
            if tries >= 5 {
                return Err(Stop::Error(format!("Fetching {} from Home Assistant ended early.", p.file)));
            }
        }
        file.flush().map_err(io)?;
        file.get_mut().sync_all().map_err(io)?;
        drop(file);
        if hex(&h.finalize()) != p.sha256 {
            let _ = std::fs::remove_file(&part_path);
            return Err(Stop::Error(format!("The {} of the package does not match its signed checksum.", p.name)));
        }
        std::fs::rename(&part_path, staging.join(&p.file)).map_err(io)?;
        Ok(())
    }

    // ---- write -----------------------------------------------------------------------------------------------

    fn note(&self, m: &Manifest, phase: &str, android_kept: bool, bundles_later: bool) -> Note {
        Note {
            version: m.version.clone(),
            from: self.running.clone(),
            id: bootimg::panelos_id(&m.boot.cmdline).unwrap_or_default().to_string(),
            phase: phase.into(),
            boot_id: self.sys.boot_id(),
            time: self.sys.now(),
            android_kept,
            bundles_later,
            plan: Plan::default(),
            choice: None,
        }
    }

    /// `later`: the bundles that were not fetched come after the health check (the stock Android kept).
    fn write(&mut self, m: &Manifest, manifest: &[u8], sig: &[u8], slots: &Slots, running: Slot, later: bool) -> Result<(), Stop> {
        self.set_state(State::Writing, Some(0));
        let staging = self.paths.staging(&m.version);
        // the kernel and the ramdisk once more, from the files that are written (a change on the disk since the
        // download is caught here)
        for name in ["kernel", "ramdisk"] {
            let p = m.part(name).unwrap();
            if sha256_file(&staging.join(&p.file))? != p.sha256 {
                return Err(Stop::Error(format!("The {name} of the package changed on the panel's disk; install it again.")));
            }
        }
        // this panel's own second stage, from the slot it runs (before recovery is written over)
        let rh = slots.header(running).cloned().ok_or_else(|| "The running image cannot be read.".to_string())?;
        let mut second = vec![0u8; self.second_len(slots, running)? as usize];
        self.sys.read_at(running, rh.second_offset(), &mut second)?;

        let notes = self.paths.notes.join("trying.json");
        write_json(&notes, &self.note(m, "writing", slots.android_kept, later))?;

        // the running version to boot (it becomes the fallback); from boot it is there already
        if !slots.android_kept && running == Slot::Recovery {
            let len = rh.image_len();
            let src = self.slot_sha(Slot::Recovery, len)?;
            let same = slots.boot.as_ref().is_some_and(|b| b.image_len() == len) && self.slot_sha(Slot::Boot, len)? == src;
            if !same {
                eprintln!("nspanel-app: update: copying the running PanelOS {} to the boot partition", self.running);
                self.copy_slot(len, &src)?;
            }
        }
        self.set_progress(30);

        // default boot = boot (the previous version) from here on; then the new image to recovery
        self.sys.set_bcb_open(false)?;
        if self.sys.bcb_open()? {
            return Err(Stop::Error("The boot command could not be cleared; nothing was written.".into()));
        }
        let mut last_err = String::new();
        for attempt in 0..2 {
            match self.write_image(m, &staging, &second) {
                Ok(()) => {
                    last_err.clear();
                    break;
                }
                Err(e) => {
                    eprintln!("nspanel-app: update: writing recovery (attempt {}): {e}", attempt + 1);
                    last_err = e;
                }
            }
        }
        if !last_err.is_empty() {
            self.forget_note();
            if slots.android_kept {
                // the running version was in recovery: only the stock Android in boot is left to start
                return Err(Stop::Error(format!(
                    "Writing PanelOS {} to the recovery partition failed ({last_err}). The panel goes on running until its next start, which starts the stock Android: install PanelOS again with the command-line tools.",
                    m.version
                )));
            }
            return Err(Stop::Error(format!("Writing PanelOS {} to the recovery partition failed ({last_err}); the panel starts the version it runs now.", m.version)));
        }
        self.set_progress(85);

        self.install_set(m, manifest, sig, &staging, later)?;
        write_json(&notes, &self.note(m, "ready", slots.android_kept, later))?;
        self.retire_sets(Some(&m.version));
        if slots.android_kept {
            // the version that runs now is gone from the panel (written over): from here on every start brings up the
            // new one, a power cut too, and its start counts as the test start; S41testboot clears the boot command
            // again when its health check fails, so the stock Android comes up as after a one-shot test start
            match self.sys.set_bcb_open(true).and_then(|_| self.sys.bcb_open()) {
                Ok(true) => eprintln!("nspanel-app: update: recovery (PanelOS {}) is the default from now on", m.version),
                Ok(false) => eprintln!("nspanel-app: update: the boot command did not stay set; a start before the restart brings up the stock Android"),
                Err(e) => eprintln!("nspanel-app: update: setting the boot command: {e}; a start before the restart brings up the stock Android"),
            }
        }
        eprintln!("nspanel-app: update: PanelOS {} written and checked, ready to restart", m.version);
        Ok(())
    }

    fn copy_slot(&mut self, len: u64, want: &str) -> Result<(), String> {
        let boot_size = self.sys.slot_size(Slot::Boot)?;
        if len > boot_size {
            return Err(format!("The running image ({}) does not fit the boot partition ({}).", mb(len), mb(boot_size)));
        }
        let mut buf = vec![0u8; CHUNK];
        let mut at = 0;
        while at < len {
            let n = ((len - at) as usize).min(CHUNK);
            self.sys.read_at(Slot::Recovery, at, &mut buf[..n])?;
            write_slot(&mut self.sys, Slot::Boot, at, &buf[..n])?;
            at += n as u64;
        }
        flush_slot(&mut self.sys, Slot::Boot)?;
        if self.slot_sha(Slot::Boot, len)? != want {
            return Err("The copy in the boot partition does not match the running image.".into());
        }
        Ok(())
    }

    fn write_image(&mut self, m: &Manifest, staging: &Path, second: &[u8]) -> Result<(), String> {
        let kp = staging.join(&m.part("kernel").unwrap().file);
        let rp = staging.join(&m.part("ramdisk").unwrap().file);
        let (klen, rlen) = (m.part("kernel").unwrap().size, m.part("ramdisk").unwrap().size);
        let id = {
            let mut k = std::fs::File::open(&kp).map_err(io)?;
            let mut r = std::fs::File::open(&rp).map_err(io)?;
            let mut s: &[u8] = second;
            bootimg::image_id(&mut [(&mut k, klen), (&mut r, rlen), (&mut s, second.len() as u64)]).map_err(io)?
        };
        let header = bootimg::header_page(&m.boot, &m.version, klen as u32, rlen as u32, second.len() as u32, &id)?;
        let page = m.boot.page_size as u64;
        let mut written = Sha256::new();
        let mut at = 0u64;
        let mut put = |sys: &mut S, data: &[u8], at: &mut u64| -> Result<(), String> {
            write_slot(sys, Slot::Recovery, *at, data)?;
            written.update(data);
            *at += data.len() as u64;
            Ok(())
        };
        put(&mut self.sys, &header, &mut at)?;
        let mut buf = vec![0u8; CHUNK];
        for path in [&kp, &rp] {
            let mut f = std::fs::File::open(path).map_err(io)?;
            loop {
                let n = f.read(&mut buf).map_err(io)?;
                if n == 0 {
                    break;
                }
                put(&mut self.sys, &buf[..n], &mut at)?;
            }
            let pad = (page - at % page) % page;
            put(&mut self.sys, &vec![0u8; pad as usize], &mut at)?;
        }
        put(&mut self.sys, second, &mut at)?;
        let pad = (page - at % page) % page;
        put(&mut self.sys, &vec![0u8; pad as usize], &mut at)?;
        flush_slot(&mut self.sys, Slot::Recovery)?;
        let want = hex(&written.finalize());
        if self.slot_sha(Slot::Recovery, at)? != want {
            return Err("read back, the recovery partition differs from what was written".into());
        }
        match Header::parse(&header) {
            Some(h) if h.image_len() == at => Ok(()),
            _ => Err("the written header is not right".into()),
        }
    }

    // ---- bundle sets -----------------------------------------------------------------------------------------

    fn lock(&self, path: &Path, on: bool) {
        if !self.lock_files {
            return;
        }
        if let Err(e) = self.sys.set_immutable(path, on) {
            eprintln!("nspanel-app: update: {} {}: {e}", if on { "locking" } else { "unlocking" }, path.display());
        }
    }

    /// Takes the set's files out of the immutable state (the folder, its files, the system folder).
    fn unlock_tree(&self, dir: &Path) {
        self.lock(&self.paths.system(), false);
        self.lock(dir, false);
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            self.lock(&e.path(), false);
        }
    }

    fn lock_tree(&self, dir: &Path) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            self.lock(&e.path(), true);
        }
        self.lock(dir, true);
        self.lock(&self.paths.system(), true);
    }

    /// V's bundles and manifest into `system/V`: moved from the staging folder, or linked from a kept set. `later`: a
    /// bundle that is in neither is left out (`check_set` fetches it after the health check).
    fn install_set(&mut self, m: &Manifest, manifest: &[u8], sig: &[u8], staging: &Path, later: bool) -> Result<(), String> {
        let system = self.paths.system();
        std::fs::create_dir_all(&system).map_err(io)?;
        self.lock(&system, false);
        let dir = self.paths.set(&m.version);
        let tmp = system.join(format!(".new-{}", m.version));
        if tmp.exists() {
            self.unlock_tree(&tmp);
            std::fs::remove_dir_all(&tmp).map_err(io)?;
        }
        std::fs::create_dir_all(&tmp).map_err(io)?;
        for name in update_pkg::BUNDLES {
            let p = m.part(name).unwrap();
            let from_staging = staging.join(&p.file);
            if from_staging.is_file() {
                std::fs::rename(&from_staging, tmp.join(&p.file)).map_err(io)?;
            } else if let Some(src) = self.reusable(&p.sha256, &p.file) {
                // an immutable file takes no new link: unlocked for the moment
                self.lock(&src, false);
                let linked = std::fs::hard_link(&src, tmp.join(&p.file)).or_else(|_| std::fs::copy(&src, tmp.join(&p.file)).map(|_| ()));
                self.lock(&src, true);
                linked.map_err(io)?;
            } else if !later {
                return Err(format!("The {name} bundle is missing."));
            }
        }
        std::fs::write(tmp.join("manifest.json"), manifest).map_err(io)?;
        std::fs::write(tmp.join("manifest.sig"), sig).map_err(io)?;
        for e in std::fs::read_dir(&tmp).map_err(io)?.flatten() {
            std::fs::File::open(e.path()).and_then(|f| f.sync_all()).map_err(io)?;
        }
        if dir.exists() {
            let old = system.join(format!(".old-{}", m.version));
            self.unlock_tree(&dir);
            std::fs::rename(&dir, &old).map_err(io)?;
            std::fs::rename(&tmp, &dir).map_err(io)?;
            self.unlock_tree(&old);
            let _ = std::fs::remove_dir_all(&old);
        } else {
            std::fs::rename(&tmp, &dir).map_err(io)?;
        }
        self.lock_tree(&dir);
        Ok(())
    }

    /// Removes the sets no slot holds: kept are the running version's, the other slot's (the previous version,
    /// for a roll back) and `also` (the version just written).
    ///
    /// With the stock Android kept only one set is kept: `also`, the version just written over the running one,
    /// else the running one. Then the running version's set and the bundle files from before the sets go too, while
    /// its app still runs with them mounted: a removed file stays readable through its loop device, and its room is
    /// free once the loop device lets go of it (busybox mounts with an auto-clearing loop device, so at the unmount
    /// of a clean shutdown) or, after a restart without one (`reboot-to`), when ext4's orphan clean-up deletes it as
    /// the next system mounts the partition.
    pub fn retire_sets(&mut self, also: Option<&str>) {
        let slots = self.slots();
        let mut keep: Vec<String> = Vec::new();
        if slots.android_kept {
            keep.push(also.map(String::from).unwrap_or_else(|| self.running.clone()));
            if also.is_some() {
                for f in &self.paths.old_bundles {
                    if f.is_file() {
                        match std::fs::remove_file(f) {
                            Ok(()) => eprintln!("nspanel-app: update: {} removed (the running app reads it until the restart)", f.display()),
                            Err(e) => eprintln!("nspanel-app: update: removing {}: {e}", f.display()),
                        }
                    }
                }
            }
        } else {
            keep.push(self.running.clone());
            keep.extend(slots.version(Slot::Recovery));
            keep.extend(slots.version(Slot::Boot));
            keep.extend(also.map(String::from));
        }
        let Ok(dirs) = std::fs::read_dir(self.paths.system()) else { return };
        let mut retired = false;
        for d in dirs.flatten() {
            let name = d.file_name().to_string_lossy().to_string();
            let leftover = name.starts_with(".new-") || name.starts_with(".old-");
            if !leftover && (keep.contains(&name) || !update_pkg::version_ok(&name)) {
                continue;
            }
            self.unlock_tree(&d.path());
            match std::fs::remove_dir_all(d.path()) {
                Ok(()) => eprintln!("nspanel-app: update: bundles of {name} removed (no slot holds that version)"),
                Err(e) => eprintln!("nspanel-app: update: removing the bundles of {name}: {e}"),
            }
            retired = true;
        }
        if retired {
            self.lock(&self.paths.system(), true);
        }
        // staging folders of other versions (an update given up)
        for d in std::fs::read_dir(self.paths.root.join("staging")).into_iter().flatten().flatten() {
            let name = d.file_name().to_string_lossy().to_string();
            if Some(name.as_str()) != also && self.status.target.as_deref() != Some(name.as_str()) {
                let _ = std::fs::remove_dir_all(d.path());
            }
        }
        self.refresh();
    }

    /// Whether `check_set` has its work to do now.
    pub fn check_set_due(&self) -> bool {
        self.check_set_at.is_some_and(|at| Instant::now() >= at)
            && matches!(self.status.state, State::Idle | State::Installed | State::Repairing | State::Failed)
    }

    /// Checks the running version's set against its manifest (once after the start, and again while a repair is
    /// due): a missing or damaged bundle is fetched again from Home Assistant. The app meanwhile runs with what it
    /// has (the bundle it mounted at boot).
    pub fn check_set(&mut self) {
        if !self.check_set_due() {
            return;
        }
        self.check_set_at = None;
        let dir = self.paths.set(&self.running);
        let Ok(bytes) = std::fs::read(dir.join("manifest.json")) else { return };
        let sig = std::fs::read(dir.join("manifest.sig")).unwrap_or_default();
        let parsed = update_pkg::verify(&bytes, &sig, &self.keys).map(|_| ()).and_then(|_| update_pkg::parse(&bytes));
        let m = match parsed {
            Ok(m) if m.version == self.running => m,
            _ => {
                eprintln!("nspanel-app: update: the manifest of the running set does not check out; not repaired");
                return;
            }
        };
        let mut damaged = Vec::new();
        for name in update_pkg::BUNDLES {
            let p = m.part(name).unwrap();
            let path = dir.join(&p.file);
            let ok = std::fs::metadata(&path).ok().map(|md| md.len()) == Some(p.size) && sha256_file(&path).as_deref() == Ok(p.sha256.as_str());
            if !ok {
                damaged.push(p.clone());
            }
        }
        if damaged.is_empty() {
            if self.status.state == State::Repairing {
                self.status.error = None;
                self.set_state(State::Idle, None);
            }
            // bundles fetched after the health check: their restart is still due while they are not in use (the app
            // started again before it); in use, they came with a restart of another kind (a power cut)
            if self.bundles_later_due() {
                if (self.bundles_in_use)(&self.paths, &self.running) {
                    self.clear_bundles_later();
                } else {
                    self.restart_for_bundles = true;
                }
            }
            return;
        }
        let before = self.status.state;
        if before == State::Failed {
            self.failed_before_repair = Some((self.status.target.clone(), self.status.error.clone()));
        }
        self.status.target = Some(self.running.clone());
        self.set_state(State::Repairing, None);
        let base = format!("/api/panelos/update/{}/", self.running);
        let staging = self.paths.staging(&self.running);
        let _ = std::fs::create_dir_all(&staging);
        let total: u64 = damaged.iter().map(|p| p.size).sum::<u64>().max(1);
        let mut done = 0;
        for p in &damaged {
            eprintln!("nspanel-app: update: the {} bundle of {} is missing or damaged: fetching it again", p.name, self.running);
            let _ = std::fs::remove_file(staging.join(&p.file));
            match self.download(&base, p, 0, &staging, &mut done, total) {
                Ok(()) => {
                    self.unlock_tree(&dir);
                    let placed = std::fs::rename(staging.join(&p.file), dir.join(&p.file));
                    self.lock_tree(&dir);
                    if let Err(e) = placed {
                        self.status.error = Some(format!("Repairing the files of PanelOS {} failed: {e}", self.running));
                    }
                }
                Err(Stop::Error(e)) => {
                    self.status.error = Some(format!("Some files of PanelOS {} are damaged and could not be fetched again yet ({e}); trying again in 10 minutes.", self.running));
                    self.check_set_at = Some(Instant::now() + Duration::from_secs(600));
                    self.refresh();
                    self.note_screen();
                    return;
                }
                Err(Stop::Cancelled) => {
                    self.check_set_at = Some(Instant::now() + Duration::from_secs(600));
                    return;
                }
            }
        }
        let _ = std::fs::remove_dir_all(&staging);
        eprintln!("nspanel-app: update: bundles of {} repaired (in use after the next restart)", self.running);
        self.status.error = None;
        self.status.target = None;
        match self.failed_before_repair.take() {
            Some((target, error)) => {
                // the failed update is still what the report says
                self.status.target = target;
                self.status.error = error;
                self.set_state(State::Failed, None);
            }
            None => self.set_state(if before == State::Installed { State::Installed } else { State::Idle }, None),
        }
        // the bundles an update left for after its health check, or bundles the image's app runs without: the restart
        // that puts them in use, at a quiet moment
        if self.image_app || self.bundles_later_due() {
            self.restart_for_bundles = true;
            self.note_screen();
        }
    }

    /// Whether the running version was installed with its bundles left for after the health check (`Last`), and
    /// the restart that puts them in use has not come yet.
    fn bundles_later_due(&self) -> bool {
        read_json::<Last>(&self.paths.notes.join("last.json")).is_some_and(|l| l.bundles_later && l.result == "installed" && l.version == self.running)
    }

    /// Done with that restart (true when it is noted, so it never comes again and again).
    fn clear_bundles_later(&mut self) -> bool {
        let path = self.paths.notes.join("last.json");
        let Some(mut last) = read_json::<Last>(&path) else { return false };
        last.bundles_later = false;
        match write_json(&path, &last) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("nspanel-app: update: {e}; the bundles of {} are used from the next restart on", self.running);
                false
            }
        }
    }
}

// ---- the app's side ----------------------------------------------------------------------------------------

/// The report's `update` object (null until the updater has started).
static STATUS: Mutex<Option<Value>> = Mutex::new(None);
static COMMANDS: Mutex<VecDeque<Command>> = Mutex::new(VecDeque::new());
static CANCEL: AtomicBool = AtomicBool::new(false);
/// A quiet moment (main thread): no ring, no voice, no sound, no touch for two minutes.
static QUIET: AtomicBool = AtomicBool::new(false);
/// The Home Assistant link logged in (ha.rs), the first frame drawn (main.rs).
pub static HA_LOGGED_IN: AtomicBool = AtomicBool::new(false);
pub static FIRST_FRAME: AtomicBool = AtomicBool::new(false);
static NOTICE: Mutex<Option<(String, String)>> = Mutex::new(None);
/// The card the app is to show for the update that waits (`Updater::card_wanted`).
static CARD: Mutex<Option<CardWant>> = Mutex::new(None);
/// The app shows the card now.
static CARD_UP: AtomicBool = AtomicBool::new(false);
/// The updater is restarting the panel (the app fades the screen to black).
static RESTARTING: AtomicBool = AtomicBool::new(false);

/// What the system image's app shows while it fetches its bundles (`Status::screen`).
static SCREEN: Mutex<Option<FetchScreen>> = Mutex::new(None);
/// The updater has read its notes (until then nobody knows yet whether the image's app is to show the fetch screen).
static STARTED: AtomicBool = AtomicBool::new(false);

/// What the system image's app is to show while it fetches its bundles (None: its pages).
pub fn fetch_screen() -> Option<FetchScreen> {
    SCREEN.lock().unwrap().clone()
}

/// Whether the updater has read its notes (or does not run).
pub fn started() -> bool {
    STARTED.load(Ordering::SeqCst)
}

/// The card the app is to show: which, and the versions for its texts.
#[derive(Clone, Debug, PartialEq)]
pub struct CardWant {
    pub card: Card,
    /// The waiting version (None when unknown).
    pub version: Option<String>,
    /// The running version.
    pub running: String,
}

/// The `update` object for the report.
pub fn report() -> Option<Value> {
    STATUS.lock().unwrap().clone()
}

/// The slot that runs and whether the stock Android is kept, as the updater found them (`Updater::slots`); None until
/// it has started, or when it does not run.
pub fn slots_seen() -> Option<(Option<Slot>, bool)> {
    report().map(|r| slots_of(&r))
}

/// The same from a report's `update` object.
pub fn slots_of(update: &Value) -> (Option<Slot>, bool) {
    let running = [Slot::Recovery, Slot::Boot].into_iter().find(|s| update["slot"].as_str() == Some(s.name()));
    (running, update["android_kept"].as_bool().unwrap_or(false))
}

/// The card the app is to show now (None: none).
pub fn card() -> Option<CardWant> {
    CARD.lock().unwrap().clone()
}

/// Whether the app shows the card (a countdown card on the screen runs to its end after its window).
pub fn set_card_up(up: bool) {
    CARD_UP.store(up, Ordering::Relaxed);
}

/// The card's answer, for the updater.
pub fn answer(a: Answer) {
    COMMANDS.lock().unwrap().push_back(Command::Answer(a));
}

/// Whether the panel restarts into the new version now.
pub fn restarting() -> bool {
    RESTARTING.load(Ordering::Relaxed)
}

/// The card wanted, as the updater's thread would set it (the UI tests).
#[cfg(test)]
pub fn set_card_for_test(want: Option<CardWant>) {
    *CARD.lock().unwrap() = want;
}

/// The commands queued for the updater (the UI tests).
#[cfg(test)]
pub fn take_commands_for_test() -> Vec<Command> {
    COMMANDS.lock().unwrap().drain(..).collect()
}

/// An event on the panel's subscription; true when it was an update command.
pub fn event(ev: &Value) -> bool {
    let Some(cmd) = command_of(ev) else {
        return ev.get("update").is_some() || ev["type"] == "update";
    };
    eprintln!("nspanel-app: update command from Home Assistant: {cmd:?}");
    if cmd == Command::Cancel {
        CANCEL.store(true, Ordering::SeqCst);
    }
    COMMANDS.lock().unwrap().push_back(cmd);
    true
}

pub fn set_quiet(quiet: bool) {
    QUIET.store(quiet, Ordering::Relaxed);
}

/// A message for the screen (an update that failed), taken once.
pub fn take_notice() -> Option<(String, String)> {
    NOTICE.lock().unwrap().take()
}

/// The version of the running system (`/etc/panelos-version`, written by the build; read once). The panel shows and
/// reports this one (About, the device in Home Assistant), as the updater does.
pub fn running_version() -> String {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            std::fs::read_to_string("/etc/panelos-version")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|v| update_pkg::version_ok(v))
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
        })
        .clone()
}

/// Starts the updater's thread (on the panel).
pub fn spawn() {
    std::thread::Builder::new()
        .name("update".into())
        .spawn(|| {
            let sys = match panel::PanelSystem::open() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("nspanel-app: update: {e}; updates from Home Assistant are off");
                    STARTED.store(true, Ordering::SeqCst);
                    return;
                }
            };
            let simulated = crate::dev::ON && sys.android_simulated();
            let paths = Paths {
                notes: PathBuf::from("/mnt/persist/nspanel/update"),
                root: panel::data_root(simulated),
                keys: PathBuf::from(update_pkg::KEY_DIR),
                old_bundles: panel::old_bundles(simulated),
            };
            if simulated {
                eprintln!(
                    "nspanel-app: update: {SIMULATE_ANDROID}: the stock Android simulated (development): the boot partition counts as Android's and is never written; bundles in {}",
                    paths.root.display()
                );
            }
            // below the UI: hashing and writing hundreds of megabytes must not hold up a frame
            unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
            let mut u = Updater::new(sys, panel::HaFetch, paths, running_version(), &CANCEL);
            u.on_status = |s| {
                *STATUS.lock().unwrap() = Some(s.to_json());
                *SCREEN.lock().unwrap() = s.screen.clone();
                // a step that needs the CPU's top clock starts: at once (the loop below lets it go after the step)
                if s.state.holds_clock() {
                    crate::cpuclock::hold("update", true);
                }
            };
            u.bundles_in_use = |paths, running| panel::health(paths, running).bundles;
            // the system image's app: no bundle of its own to draw with (after a repair the restart puts them in use)
            u.image_app = !cfg!(feature = "gpu");
            u.card_up = || CARD_UP.load(Ordering::Relaxed);
            u.startup();
            u.note_screen();
            *SCREEN.lock().unwrap() = u.status.screen.clone();
            STARTED.store(true, Ordering::SeqCst);
            loop {
                u.note_crashes();
                u.note_screen();
                *STATUS.lock().unwrap() = Some(u.status.to_json());
                *SCREEN.lock().unwrap() = u.status.screen.clone();
                let want = u.card_wanted().map(|card| {
                    let (version, running) = u.versions();
                    CardWant { card, version, running }
                });
                *CARD.lock().unwrap() = want;
                RESTARTING.store(u.status.state == State::Restarting && !u.testing(), Ordering::Relaxed);
                if let Some(n) = u.notice.take() {
                    *NOTICE.lock().unwrap() = Some(n);
                }
                let next = COMMANDS.lock().unwrap().pop_front();
                if let Some(cmd) = next {
                    u.command(cmd);
                    crate::cpuclock::hold("update", u.status.state.holds_clock());
                    continue;
                }
                if u.testing() {
                    // until the commit; S41testboot restarts the panel when it has not come in time
                    u.health(panel::health(&u.paths, &u.running));
                } else {
                    u.tick(QUIET.load(Ordering::Relaxed));
                    if u.check_set_due() {
                        // the running set's checksums, and a damaged bundle fetched again
                        crate::cpuclock::hold("update", true);
                    }
                    u.check_set();
                }
                // the top clock while a step runs or its end is awaited (the restart, the new version's health check);
                // set at every turn, because the clock control starts after the updater
                crate::cpuclock::hold("update", u.status.state.holds_clock());
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .ok();
}

/// The panel's partitions and tools.
mod panel {
    use super::*;
    use std::os::unix::fs::FileExt;
    use std::os::unix::io::AsRawFd;

    pub struct PanelSystem {
        recovery: PathBuf,
        boot: PathBuf,
        android_simulated: bool,
    }

    fn find_part(name: &str) -> Option<PathBuf> {
        for e in std::fs::read_dir("/sys/class/block").ok()?.flatten() {
            let dev = e.file_name().to_string_lossy().to_string();
            if !dev.starts_with("mmcblk0p") {
                continue;
            }
            let uevent = std::fs::read_to_string(e.path().join("uevent")).unwrap_or_default();
            if uevent.lines().any(|l| l == format!("PARTNAME={name}")) {
                return Some(PathBuf::from("/dev").join(dev));
            }
        }
        None
    }

    impl PanelSystem {
        pub fn open() -> Result<PanelSystem, String> {
            let recovery = find_part("recovery").ok_or("no recovery partition")?;
            let boot = find_part("boot").ok_or("no boot partition")?;
            Ok(PanelSystem { recovery, boot, android_simulated: crate::dev::file(SIMULATE_ANDROID) })
        }

        /// The tests' panel: its partitions as files.
        #[cfg(test)]
        pub fn at(recovery: PathBuf, boot: PathBuf, android_simulated: bool) -> PanelSystem {
            PanelSystem { recovery, boot, android_simulated }
        }

        fn dev(&self, slot: Slot) -> &Path {
            match slot {
                Slot::Recovery => &self.recovery,
                Slot::Boot => &self.boot,
            }
        }
    }

    fn bootmode(arg: &str) -> Result<String, String> {
        let out = std::process::Command::new("nspanel-bootmode").arg(arg).output().map_err(|e| format!("nspanel-bootmode: {e}"))?;
        if !out.status.success() {
            return Err(format!("nspanel-bootmode {arg}: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    impl System for PanelSystem {
        fn slot_size(&self, slot: Slot) -> Result<u64, String> {
            let name = self.dev(slot).file_name().unwrap().to_string_lossy().to_string();
            let sectors: u64 = std::fs::read_to_string(format!("/sys/class/block/{name}/size")).map_err(io)?.trim().parse().map_err(|_| "partition size")?;
            Ok(sectors * 512)
        }

        fn read_at(&self, slot: Slot, offset: u64, buf: &mut [u8]) -> Result<(), String> {
            std::fs::File::open(self.dev(slot)).and_then(|f| f.read_exact_at(buf, offset)).map_err(io)
        }

        fn write_at(&mut self, slot: Slot, offset: u64, data: &[u8]) -> Result<(), String> {
            boot_guard(self, slot)?;
            if offset + data.len() as u64 > self.slot_size(slot)? {
                return Err("past the end of the partition".into());
            }
            std::fs::OpenOptions::new().write(true).open(self.dev(slot)).and_then(|f| f.write_all_at(data, offset)).map_err(io)
        }

        fn flush(&mut self, slot: Slot) -> Result<(), String> {
            boot_guard(self, slot)?;
            let f = std::fs::OpenOptions::new().write(true).open(self.dev(slot)).map_err(io)?;
            f.sync_all().map_err(io)?;
            // the read back must come from the eMMC, not from the page cache
            unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
            Ok(())
        }

        fn bcb_open(&self) -> Result<bool, String> {
            Ok(bootmode("status")?.contains("open system"))
        }

        fn set_bcb_open(&mut self, open: bool) -> Result<(), String> {
            bootmode(if open { "open" } else { "android" }).map(|_| ())
        }

        fn restart(&mut self, one_shot_recovery: bool) -> Result<(), String> {
            // detached, two seconds later: the report with "restarting" goes out first
            let cmd = if one_shot_recovery { "sleep 2; sync; reboot-to recovery" } else { "sleep 2; sync; reboot" };
            std::process::Command::new("setsid").args(["sh", "-c", cmd]).spawn().map(|_| ()).map_err(|e| format!("restart: {e}"))
        }

        fn cmdline(&self) -> String {
            std::fs::read_to_string("/proc/cmdline").unwrap_or_default()
        }

        fn boot_id(&self) -> String {
            std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().to_string()
        }

        fn now(&self) -> u64 {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
        }

        fn free_bytes(&self, path: &Path) -> Option<u64> {
            let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            (unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
        }

        fn set_immutable(&self, path: &Path, on: bool) -> Result<(), String> {
            set_immutable(path, on)
        }

        fn android_simulated(&self) -> bool {
            self.android_simulated
        }
    }

    /// FS_IOC_GETFLAGS / FS_IOC_SETFLAGS (`_IOR('f', 1, long)` / `_IOW('f', 2, long)` on 64-bit) and
    /// FS_IMMUTABLE_FL, as chattr uses them (the kernel reads an int).
    const FS_IOC_GETFLAGS: libc::c_ulong = 0x8008_6601;
    const FS_IOC_SETFLAGS: libc::c_ulong = 0x4008_6602;
    const FS_IMMUTABLE_FL: libc::c_int = 0x10;

    pub fn set_immutable(path: &Path, on: bool) -> Result<(), String> {
        let f = std::fs::File::open(path).map_err(io)?;
        let mut flags: libc::c_int = 0;
        if unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_GETFLAGS as _, &mut flags) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let new = if on { flags | FS_IMMUTABLE_FL } else { flags & !FS_IMMUTABLE_FL };
        if new != flags && unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_SETFLAGS as _, &new) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }

    /// `/mnt/data/panelos` while the data partition is mounted, else `/mnt/persist/panelos` (the stock Android
    /// kept: its userdata is not PanelOS's; simulated, also with a data partition that is mounted after all).
    pub fn data_root(android_simulated: bool) -> PathBuf {
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        if !android_simulated && mounts.lines().any(|l| l.split_whitespace().nth(1) == Some("/mnt/data")) {
            PathBuf::from("/mnt/data/panelos")
        } else {
            PathBuf::from("/mnt/persist/panelos")
        }
    }

    /// tools/install_bundles.sh's places (S51panelos-ui, S50panelos-web); none on the data partition while the stock
    /// Android is simulated (it has no data partition: nothing there is the running version's to remove).
    pub fn old_bundles(android_simulated: bool) -> Vec<PathBuf> {
        ["/mnt/data/panelos-ui.squashfs", "/mnt/persist/panelos-ui.squashfs", "/mnt/persist/panelos-web.squashfs"]
            .map(PathBuf::from)
            .into_iter()
            .filter(|p| !(android_simulated && p.starts_with("/mnt/data")))
            .collect()
    }

    /// The file a loop-mounted bundle comes from (None: not mounted; Some(None): mounted, not from a file).
    fn mounted_from(mountpoint: &str) -> Option<Option<PathBuf>> {
        let info = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
        let line = info.lines().find(|l| l.split_whitespace().nth(4) == Some(mountpoint))?;
        let source = line.split(" - ").nth(1)?.split_whitespace().nth(1)?;
        let Some(loopdev) = source.strip_prefix("/dev/") else { return Some(None) };
        if !loopdev.starts_with("loop") {
            return Some(None);
        }
        Some(std::fs::read_to_string(format!("/sys/block/{loopdev}/loop/backing_file")).ok().map(|s| PathBuf::from(s.trim())))
    }

    /// The test boot's checks now.
    pub fn health(paths: &Paths, running: &str) -> Health {
        let wifi = std::fs::read_to_string("/sys/class/net/wlan0/operstate").is_ok_and(|s| s.trim() == "up");
        let set = paths.set(running);
        let bundle_ok = |mountpoint: &str, file: &str| match mounted_from(mountpoint) {
            None => false,
            // a development UI folder bound there counts
            Some(None) => true,
            Some(Some(from)) => !set.exists() || from == set.join(file),
        };
        Health {
            wifi,
            ha: HA_LOGGED_IN.load(Ordering::SeqCst),
            frame: FIRST_FRAME.load(Ordering::SeqCst),
            bundles: bundle_ok("/opt/panelos-ui", "panelos-ui.squashfs") && bundle_ok("/opt/panelos-web", "panelos-web.squashfs"),
            crash_loop: Path::new(CRASH_LOOP).exists(),
        }
    }

    /// Fetches from the integration's file view with the panel's own login.
    pub struct HaFetch;

    impl Fetch for HaFetch {
        fn fetch(&self, base: &str, name: &str, from: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<bool, String> {
            let (ha_url, auth) = crate::sounds::ha().ok_or("no Home Assistant set up")?;
            let token = auth.access_token().map_err(|_| "not logged in to Home Assistant".to_string())?;
            let url = format!("{}{base}{name}", ha_url.trim_end_matches('/'));
            let mut req = ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(60))
                .build()
                .get(&url)
                .set("Authorization", &format!("Bearer {token}"));
            if from > 0 {
                req = req.set("Range", &format!("bytes={from}-"));
            }
            let resp = req.call().map_err(|e| match e {
                ureq::Error::Status(code, _) => format!("Home Assistant answered {code} for {name}"),
                other => other.to_string(),
            })?;
            let ranged = match resp.status() {
                206 => {
                    let start = resp.header("Content-Range").and_then(|r| r.strip_prefix("bytes ")).and_then(|r| r.split('-').next()).and_then(|s| s.parse::<u64>().ok());
                    if start != Some(from) {
                        return Err(format!("Home Assistant sent {name} from another byte than asked"));
                    }
                    true
                }
                200 => from == 0,
                code => return Err(format!("Home Assistant answered {code} for {name}")),
            };
            if !ranged {
                return Ok(false);
            }
            let mut r = resp.into_reader();
            let mut buf = vec![0u8; 64 << 10];
            loop {
                let n = r.read(&mut buf).map_err(io)?;
                if n == 0 {
                    break;
                }
                sink(&buf[..n])?;
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
