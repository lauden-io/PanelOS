//! The updater as a state machine on a fake panel: two slots in memory, the BCB, restarts, a fake Home Assistant
//! file view, and the note, sets and staging in a temporary folder.

use super::*;
use crate::update_pkg::tests::{manifest_for, pem_of, signing_key};
use ed25519_dalek::Signer;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};

mod simulated_android;

const SLOT: usize = 64 << 10;

struct Fake {
    recovery: Vec<u8>,
    boot: Vec<u8>,
    bcb: bool,
    cmdline: String,
    boot_id: String,
    free: u64,
    restarts: Vec<bool>,
    /// The restart command does not start.
    fail_restart: bool,
    /// Writes to recovery that fail (counted down).
    fail_recovery_writes: u32,
    /// Setting the boot command (to the open system) fails.
    fail_bcb_open: bool,
    locked: RefCell<BTreeSet<PathBuf>>,
    /// The clock (seconds since the epoch).
    clock: Cell<u64>,
    /// Development: the stock Android simulated.
    simulate_android: bool,
    /// Writes and flushes that reached the boot partition.
    boot_writes: u32,
}

impl System for Fake {
    fn slot_size(&self, slot: Slot) -> Result<u64, String> {
        Ok(match slot {
            Slot::Recovery => self.recovery.len(),
            Slot::Boot => self.boot.len(),
        } as u64)
    }
    fn read_at(&self, slot: Slot, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        let s = match slot {
            Slot::Recovery => &self.recovery,
            Slot::Boot => &self.boot,
        };
        let o = offset as usize;
        if o + buf.len() > s.len() {
            return Err("read past the end".into());
        }
        buf.copy_from_slice(&s[o..o + buf.len()]);
        Ok(())
    }
    fn write_at(&mut self, slot: Slot, offset: u64, data: &[u8]) -> Result<(), String> {
        if slot == Slot::Boot {
            self.boot_writes += 1;
        }
        if slot == Slot::Recovery && self.fail_recovery_writes > 0 {
            self.fail_recovery_writes -= 1;
            return Err("I/O error".into());
        }
        let s = match slot {
            Slot::Recovery => &mut self.recovery,
            Slot::Boot => &mut self.boot,
        };
        let o = offset as usize;
        if o + data.len() > s.len() {
            return Err("write past the end".into());
        }
        s[o..o + data.len()].copy_from_slice(data);
        Ok(())
    }
    fn flush(&mut self, slot: Slot) -> Result<(), String> {
        if slot == Slot::Boot {
            self.boot_writes += 1;
        }
        Ok(())
    }
    fn bcb_open(&self) -> Result<bool, String> {
        Ok(self.bcb)
    }
    fn set_bcb_open(&mut self, open: bool) -> Result<(), String> {
        if open && self.fail_bcb_open {
            return Err("nspanel-bootmode open: misc not written".into());
        }
        self.bcb = open;
        Ok(())
    }
    fn restart(&mut self, one_shot_recovery: bool) -> Result<(), String> {
        if self.fail_restart {
            return Err("setsid: not found".into());
        }
        self.restarts.push(one_shot_recovery);
        Ok(())
    }
    fn cmdline(&self) -> String {
        self.cmdline.clone()
    }
    fn boot_id(&self) -> String {
        self.boot_id.clone()
    }
    fn now(&self) -> u64 {
        self.clock.get()
    }
    fn free_bytes(&self, _path: &Path) -> Option<u64> {
        Some(self.free)
    }
    fn set_immutable(&self, path: &Path, on: bool) -> Result<(), String> {
        let mut l = self.locked.borrow_mut();
        if on {
            l.insert(path.to_path_buf());
        } else {
            l.remove(path);
        }
        Ok(())
    }
    fn android_simulated(&self) -> bool {
        self.simulate_android
    }
}

#[derive(Default)]
struct FakeHa {
    files: HashMap<String, Vec<u8>>,
    /// (file, byte): the connection drops there once.
    cut_once: RefCell<Option<(String, usize)>>,
    /// Answers a range request with the whole file.
    ignore_range: Cell<bool>,
    /// (file, byte): a cancel arrives there.
    cancel_at: Option<(String, usize, &'static AtomicBool)>,
    requests: RefCell<Vec<(String, u64)>>,
}

impl Fetch for FakeHa {
    fn fetch(&self, base: &str, name: &str, from: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<bool, String> {
        let url = format!("{base}{name}");
        self.requests.borrow_mut().push((url.clone(), from));
        let data = self.files.get(&url).ok_or_else(|| format!("Home Assistant answered 404 for {name}"))?;
        if from > 0 && self.ignore_range.get() {
            self.ignore_range.set(false);
            return Ok(false);
        }
        let cut = self.cut_once.borrow().clone().filter(|(f, _)| f == name).map(|(_, at)| at);
        let mut at = from as usize;
        while at < data.len() {
            if cut.is_some_and(|c| at >= c) {
                *self.cut_once.borrow_mut() = None;
                return Err("connection reset".into());
            }
            if let Some((f, c, flag)) = &self.cancel_at {
                if f == name && at >= *c {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            let end = (at + 7).min(data.len());
            sink(&data[at..end])?;
            at = end;
        }
        Ok(true)
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("panelos-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

const SECOND: &[u8] = &[0x5a; 3000];

/// A version's parts (the same bundles for every version unless `ui` is given).
struct Version {
    v: &'static str,
    kernel: Vec<u8>,
    ramdisk: Vec<u8>,
    ui: Vec<u8>,
    web: Vec<u8>,
    manifest: Vec<u8>,
}

fn version(v: &'static str, ui: &[u8]) -> Version {
    let kernel = format!("kernel of {v}").repeat(300).into_bytes();
    let ramdisk = format!("ramdisk of {v}").repeat(500).into_bytes();
    let web = b"web bundle".repeat(100);
    let manifest = manifest_for(v, "0.1.0", &kernel, &ramdisk, ui, &web);
    Version { v, kernel, ramdisk, ui: ui.to_vec(), web, manifest }
}

impl Version {
    fn m(&self) -> Manifest {
        update_pkg::parse(&self.manifest).unwrap()
    }
    fn image(&self) -> Vec<u8> {
        bootimg::assemble(&self.m().boot, self.v, &self.kernel, &self.ramdisk, SECOND).unwrap()
    }
    fn id(&self) -> String {
        bootimg::panelos_id(&self.m().boot.cmdline).unwrap().to_string()
    }
    fn cmdline(&self) -> String {
        format!("storagemedia=emmc androidboot.mode=emmc {}", self.m().boot.cmdline)
    }
    /// The package on the fake Home Assistant, signed with key `seed`.
    fn serve(&self, ha: &mut FakeHa, seed: u8) {
        let base = format!("/api/panelos/update/{}/", self.v);
        let sig = signing_key(seed).sign(&self.manifest).to_bytes().to_vec();
        for (name, data) in [
            ("manifest.json", self.manifest.clone()),
            ("manifest.sig", sig),
            ("kernel.bin", self.kernel.clone()),
            ("ramdisk.cpio.xz", self.ramdisk.clone()),
            ("panelos-ui.squashfs", self.ui.clone()),
            ("panelos-web.squashfs", self.web.clone()),
        ] {
            ha.files.insert(format!("{base}{name}"), data);
        }
    }
}

fn slot_with(image: &[u8]) -> Vec<u8> {
    let mut s = image.to_vec();
    s.resize(SLOT, 0);
    s
}

fn paths(d: &Dir) -> Paths {
    let keys = d.0.join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("release.pem"), pem_of(&signing_key(1))).unwrap();
    std::fs::write(keys.join("backup.pem"), pem_of(&signing_key(2))).unwrap();
    let old_bundles = vec![d.0.join("data/panelos-ui.squashfs"), d.0.join("persist/panelos-ui.squashfs"), d.0.join("persist/panelos-web.squashfs")];
    Paths { notes: d.0.join("persist/nspanel/update"), root: d.0.join("data/panelos"), keys, old_bundles }
}

fn leak() -> &'static AtomicBool {
    Box::leak(Box::new(AtomicBool::new(false)))
}

/// A panel running `running` from recovery (BCB set), with `boot_image` in the boot partition.
fn panel(d: &Dir, running: &Version, boot_image: &[u8], ha: FakeHa) -> Updater<Fake, FakeHa> {
    let fake = Fake {
        recovery: slot_with(&running.image()),
        boot: slot_with(boot_image),
        bcb: true,
        cmdline: running.cmdline(),
        boot_id: "boot-1".into(),
        free: 1 << 30,
        restarts: vec![],
        fail_restart: false,
        fail_recovery_writes: 0,
        fail_bcb_open: false,
        locked: RefCell::new(BTreeSet::new()),
        clock: Cell::new(1_800_000_000),
        simulate_android: false,
        boot_writes: 0,
    };
    Updater::new(fake, ha, paths(d), running.v.into(), leak())
}

/// The same panel after a restart: the slots and the BCB as they are, the system of `running` from the slot that
/// holds it (by its id).
fn after_restart(u: Updater<Fake, FakeHa>, running: &Version, boot_id: &str) -> Updater<Fake, FakeHa> {
    after_restart_with(u, running, boot_id, FakeHa::default())
}

/// The same with `ha` as Home Assistant's file view.
fn after_restart_with(u: Updater<Fake, FakeHa>, running: &Version, boot_id: &str, ha: FakeHa) -> Updater<Fake, FakeHa> {
    let mut fake = u.sys;
    fake.cmdline = running.cmdline();
    fake.boot_id = boot_id.into();
    fake.restarts.clear();
    let mut n = Updater::new(fake, ha, u.paths.clone(), running.v.into(), leak());
    n.startup();
    n
}

fn stage(u: &mut Updater<Fake, FakeHa>, v: &str) {
    u.command(Command::Stage { version: v.into(), files_url: format!("/api/panelos/update/{v}/") });
}

fn note(u: &Updater<Fake, FakeHa>) -> Option<Note> {
    read_json(&u.paths.notes.join("trying.json"))
}

fn old_image() -> Vec<u8> {
    // a PanelOS image from before 0.1.0: no version in the header, no id on its command line
    let f = bootimg::Fields { kernel_addr: 0x10008000, ramdisk_addr: 0x11000000, second_addr: 0x10f00000, tags_addr: 0x10000100, page_size: 2048, os_version: 0, cmdline: "console=ttyS2 rdinit=/init".into() };
    bootimg::assemble(&f, "", b"old kernel", b"old ramdisk", SECOND).unwrap()
}

fn android_image() -> Vec<u8> {
    let f = bootimg::Fields { kernel_addr: 0x10008000, ramdisk_addr: 0x11000000, second_addr: 0x10f00000, tags_addr: 0x10000100, page_size: 2048, os_version: 0, cmdline: "console=ttyFIQ0 androidboot.selinux=permissive".into() };
    bootimg::assemble(&f, "", b"android kernel", b"android ramdisk", b"android dtb").unwrap()
}

#[test]
fn update_test_boot_and_commit() {
    let d = temp("full");
    let (v0, v1) = (version("0.1.0", b"ui 0.1.0"), version("0.1.1", b"ui 0.1.1"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    u.startup();
    assert_eq!(u.status.state, State::Idle);
    assert_eq!(u.status.slot, Some(Slot::Recovery));
    assert_eq!(slots_of(&u.status.to_json()), (Some(Slot::Recovery), false), "the storage page reads the report");
    assert_eq!(u.status.slots, Some((Some("0.1.0".into()), None)));
    assert!(!u.status.rollback_available, "the boot partition holds no version to go back to");

    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    // the running image went to boot, the new one (this panel's second stage) to recovery, the BCB is clear
    assert_eq!(&u.sys.boot[..v0.image().len()], &v0.image()[..]);
    assert_eq!(&u.sys.recovery[..v1.image().len()], &v1.image()[..], "not the image the build would make");
    assert!(!u.sys.bcb);
    assert_eq!(note(&u).unwrap().phase, "ready");
    let set = u.paths.set("0.1.1");
    assert_eq!(std::fs::read(set.join("panelos-ui.squashfs")).unwrap(), b"ui 0.1.1");
    assert_eq!(std::fs::read(set.join("manifest.json")).unwrap(), v1.manifest);
    assert!(!u.paths.staging("0.1.1").exists());
    let locked = u.sys.locked.borrow().clone();
    assert!(locked.contains(&set) && locked.contains(&set.join("panelos-web.squashfs")) && locked.contains(&u.paths.system()));
    assert_eq!(u.status.slots, Some((Some("0.1.1".into()), Some("0.1.0".into()))));

    // the restart waits for a quiet moment
    u.command(Command::Restart { now: false, within: None });
    u.tick(false);
    assert!(u.sys.restarts.is_empty());
    u.tick(true);
    assert_eq!(u.sys.restarts, vec![true], "a one-shot restart into recovery");
    assert_eq!(u.status.state, State::Restarting);
    assert_eq!(note(&u).unwrap().phase, "restarting");

    // the new system: test boot, health check, commit
    let mut n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    assert_eq!(n.status.slot, Some(Slot::Recovery));
    n.health(Health { wifi: true, ha: false, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Testing);
    let seen: HealthSeen = read_json(&n.paths.notes.join("health.json")).unwrap();
    assert!(seen.wifi && seen.frame && !seen.ha);
    n.health(Health { wifi: false, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Testing, "every check at the same time");
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(n.sys.bcb, "the new version is the default now");
    assert!(note(&n).is_none() && !n.paths.notes.join("health.json").exists());
    assert_eq!(read_json::<Last>(&n.paths.notes.join("last.json")).unwrap().result, "installed");
    assert!(n.status.rollback_available);
    assert_eq!(n.status.to_json()["state"], "installed");

    // after another app start the result stays
    let mut again = after_restart(n, &v1, "boot-2");
    assert_eq!(again.status.state, State::Installed);
    // roll back: BCB clear, plain restart into boot
    again.command(Command::Rollback);
    assert!(!again.sys.bcb);
    assert_eq!(again.sys.restarts, vec![false]);
    let back = after_restart(again, &v0, "boot-3");
    assert_eq!(back.status.slot, Some(Slot::Boot));
    assert_eq!(slots_of(&back.status.to_json()), (Some(Slot::Boot), false));
    assert_eq!(back.status.state, State::Idle);
    assert!(!back.status.rollback_available);
}

#[test]
fn a_failed_test_boot_is_reported_by_the_previous_version() {
    let d = temp("failed");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![true]);
    // the new system came up, saw Wi-Fi, never Home Assistant; S41testboot restarted it; boot = 0.1.0
    let mut n = after_restart(u, &v1, "boot-2");
    n.health(Health { wifi: true, ha: false, frame: true, bundles: true, crash_loop: false });
    n.sys.bcb = false;
    let back = after_restart(n, &v0, "boot-3");
    assert_eq!(back.status.slot, Some(Slot::Boot));
    assert_eq!(back.status.state, State::Failed);
    let err = back.status.error.clone().unwrap();
    assert!(err.contains("did not log in to Home Assistant") && err.contains("went back to 0.1.0"), "{err}");
    assert_eq!(back.notice.as_ref().unwrap().0, "Update failed");
    assert!(note(&back).is_none());
    // kept as the last result until the next stage or cancel
    let mut again = after_restart(back, &v0, "boot-3");
    assert_eq!(again.status.state, State::Failed);
    again.command(Command::Cancel);
    assert_eq!(again.status.state, State::Idle);
    assert!(again.status.error.is_none());
}

#[test]
fn a_test_boot_that_never_ran() {
    let d = temp("never");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    // the new kernel never got as far as the app: the fallback starts boot
    u.sys.bcb = false;
    let back = after_restart(u, &v0, "boot-2");
    assert_eq!(back.status.state, State::Failed);
    assert!(back.status.error.as_ref().unwrap().contains("did not start on this panel"));
}

/// The new system of a staged and restarted 0.1.1 on a panel that runs 0.1.0 (its test start).
fn test_start(name: &str) -> (Dir, Updater<Fake, FakeHa>, Version, Version) {
    let d = temp(name);
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    let n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    (d, n, v0, v1)
}

#[test]
fn a_crash_loop_in_the_test_start_is_a_failed_health_check() {
    // A/B: the GPU app kept stopping, the image's app took over and passes everything else: no commit, and the
    // previous version (after S41testboot's restart) says why
    let (_d, mut n, v0, _v1) = test_start("crash-loop");
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: true });
    assert_eq!(n.status.state, State::Testing);
    assert!(!n.sys.bcb, "made itself the default");
    assert!(read_json::<HealthSeen>(&n.paths.notes.join("health.json")).unwrap().crash_loop);
    // the mark stays for the boot: a later look with everything up still does not commit
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: true });
    assert!(!n.sys.bcb);
    let back = after_restart(n, &v0, "boot-3");
    assert_eq!(back.status.state, State::Failed);
    let err = back.status.error.clone().unwrap();
    assert!(err.contains("kept stopping") && err.contains("went back to 0.1.0"), "{err}");
    // the stock Android kept: no commit either (S41testboot clears the boot command, Android comes up)
    let (_d, mut a, _) = android_kept_started("crash-loop-android");
    a.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: true });
    assert_eq!(a.status.state, State::Testing);
    assert!(note(&a).is_some(), "the note stays: the guard goes back");
}

#[test]
fn every_check_seen_but_not_all_at_once_says_which_was_lost() {
    let (_d, mut n, v0, _) = test_start("lost");
    // Home Assistant connects while the Wi-Fi is up; 3 s later the Wi-Fi is gone (W6)
    n.health(Health { wifi: true, ha: false, frame: true, bundles: true, crash_loop: false });
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    n.health(Health { wifi: false, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Testing, "never all at once: no commit");
    assert!(!n.sys.bcb);
    let seen: HealthSeen = read_json(&n.paths.notes.join("health.json")).unwrap();
    assert!(seen.wifi && seen.ha && seen.frame && seen.bundles);
    assert_eq!(seen.now, Some(Health { wifi: false, ha: true, frame: true, bundles: true, crash_loop: false }));
    // S41testboot restarts it: boot = 0.1.0
    let back = after_restart(n, &v0, "boot-3");
    assert_eq!(back.status.state, State::Failed);
    let err = back.status.error.clone().unwrap();
    assert_eq!(err, "PanelOS 0.1.1 started but lost the Wi-Fi before all its checks passed; the panel went back to 0.1.0.");
    // two lost at the latest look
    let (_d, mut n, v0, _) = test_start("lost-two");
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    n.health(Health { wifi: false, ha: false, frame: true, bundles: true, crash_loop: false });
    let err = after_restart(n, &v0, "boot-3").status.error.unwrap();
    assert!(err.contains("lost the Wi-Fi and its Home Assistant connection before all its checks passed"), "{err}");
    assert!(!err.contains("become the default"), "{err}");
}

#[test]
fn a_boot_command_that_cannot_be_set_is_the_reason_given() {
    let (_d, mut n, v0, _) = test_start("bcb-fails");
    n.sys.fail_bcb_open = true;
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Testing, "not the default: no commit");
    let seen: HealthSeen = read_json(&n.paths.notes.join("health.json")).unwrap();
    assert_eq!(seen.default_failed.as_deref(), Some("nspanel-bootmode open: misc not written"));
    let back = after_restart(n, &v0, "boot-3");
    let err = back.status.error.clone().unwrap();
    assert_eq!(
        err,
        "PanelOS 0.1.1 passed its checks but could not become the default (nspanel-bootmode open: misc not written); the panel went back to 0.1.0."
    );
    // set at the next try: committed as usual
    let (_d, mut n, _, _) = test_start("bcb-later");
    n.sys.fail_bcb_open = true;
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    n.sys.fail_bcb_open = false;
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(n.sys.bcb && !n.paths.notes.join("health.json").exists());
}

#[test]
fn power_cuts_during_the_update() {
    let d = temp("cuts");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    // a power cut while waiting for the restart: the panel starts boot (BCB clear) and goes straight on into the new
    // version with its one-shot test start (S00pending-update does it before the splash; the app for a start that got
    // past it)
    let mut n = after_restart(u, &v0, "boot-2");
    assert_eq!(n.status.slot, Some(Slot::Boot));
    assert_eq!(n.sys.restarts, vec![true]);
    assert_eq!(n.status.state, State::Restarting);
    assert_eq!(note(&n).unwrap().phase, "unasked");
    assert_eq!(note(&n).unwrap().boot_id, "boot-2");
    // a power cut while writing: reported, nothing to retry automatically
    let mut w = note(&n).unwrap();
    w.phase = "writing".into();
    write_json(&n.paths.notes.join("trying.json"), &w).unwrap();
    n.sys.recovery = slot_with(b"half written");
    let back = after_restart(n, &v0, "boot-3");
    assert_eq!(back.status.state, State::Failed);
    assert!(back.status.error.as_ref().unwrap().contains("interrupted while it was being written"));
    // the app ending while it wrote (the same boot)
    let d2 = temp("cuts-app");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d2, &v0, &v0.image(), ha);
    write_json(&u.paths.notes.join("trying.json"), &Note { version: "0.1.1".into(), from: "0.1.0".into(), id: v1.id(), phase: "writing".into(), boot_id: "boot-1".into(), time: 0, android_kept: false, bundles_later: false, plan: Plan::default(), choice: None }).unwrap();
    u.startup();
    assert_eq!(u.status.state, State::Failed);
    assert!(u.status.error.as_ref().unwrap().contains("app ended"));
}

#[test]
fn an_app_restart_keeps_the_ready_state() {
    let d = temp("app-restart");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    let n = after_restart(u, &v0, "boot-1");
    assert_eq!(n.status.state, State::ReadyToRestart);
    assert_eq!(n.status.target.as_deref(), Some("0.1.1"));
}

#[test]
fn downloads_resume_and_restart() {
    let d = temp("resume");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", &b"new ui ".repeat(50)));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 2);
    *ha.cut_once.borrow_mut() = Some(("panelos-ui.squashfs".into(), 120));
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    let reqs = u.fetch.requests.borrow().clone();
    assert!(reqs.iter().any(|(f, from)| f.ends_with("panelos-ui.squashfs") && *from > 0), "{reqs:?}");
    assert_eq!(std::fs::read(u.paths.set("0.1.1").join("panelos-ui.squashfs")).unwrap(), v1.ui);

    // a server that ignores the range: the file starts again
    let d = temp("norange");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    *ha.cut_once.borrow_mut() = Some(("ramdisk.cpio.xz".into(), 50));
    ha.ignore_range.set(true);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);

    // a part left half-fetched by an earlier try is fetched from where it ended
    let d = temp("left");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    let staging = u.paths.staging("0.1.1");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("panelos-web.squashfs.part"), &v1.web[..400]).unwrap();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert!(u.fetch.requests.borrow().iter().any(|(f, from)| f.ends_with("panelos-web.squashfs") && *from == 400));
}

#[test]
fn packages_refused_before_anything_is_written() {
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let cases: Vec<(&str, Box<dyn Fn(&mut FakeHa) + '_>, &str)> = vec![
        ("other-key", Box::new(|ha| v1.serve(ha, 3)), "does not trust"),
        (
            "bad-part",
            Box::new(|ha| {
                v1.serve(ha, 1);
                ha.files.insert("/api/panelos/update/0.1.1/panelos-web.squashfs".into(), b"web bundle".repeat(100).iter().map(|b| b ^ 1).collect());
            }),
            "does not match its signed checksum",
        ),
        (
            "wrong-version",
            Box::new(|ha| {
                let v2 = version("0.1.2", b"ui");
                v2.serve(ha, 1);
                for name in ["manifest.json", "manifest.sig"] {
                    let data = ha.files[&format!("/api/panelos/update/0.1.2/{name}")].clone();
                    ha.files.insert(format!("/api/panelos/update/0.1.1/{name}"), data);
                }
            }),
            "but the package is 0.1.2",
        ),
        ("missing", Box::new(|_| {}), "404"),
    ];
    for (name, setup, want) in cases {
        let d = temp(&format!("refused-{name}"));
        let mut ha = FakeHa::default();
        setup(&mut ha);
        let mut u = panel(&d, &v0, &old_image(), ha);
        u.startup();
        let before = (u.sys.recovery.clone(), u.sys.boot.clone());
        stage(&mut u, "0.1.1");
        assert_eq!(u.status.state, State::Failed, "{name}");
        assert!(u.status.error.as_ref().unwrap().contains(want), "{name}: {:?}", u.status.error);
        assert_eq!((u.sys.recovery.clone(), u.sys.boot.clone()), before, "{name}: a slot was written");
        assert!(u.sys.bcb, "{name}: the BCB changed");
        assert!(note(&u).is_none());
    }
    // an update from a version older than min_from
    let d = temp("refused-old");
    let mut ha = FakeHa::default();
    let v1 = version("0.1.1", b"ui");
    v1.serve(&mut ha, 1);
    let mut old = version("0.0.9", b"ui");
    old.manifest = manifest_for("0.0.9", "0.0.1", &old.kernel, &old.ramdisk, &old.ui, &old.web);
    let mut u = panel(&d, &old, &old_image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert!(u.status.error.as_ref().unwrap().contains("updates only from 0.1.0"), "{:?}", u.status.error);
}

#[test]
fn space_and_size_checks() {
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let d = temp("space");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.sys.free = 10 << 20;
    u.startup();
    stage(&mut u, "0.1.1");
    assert!(u.status.error.as_ref().unwrap().contains("Not enough space"), "{:?}", u.status.error);
    assert!(u.sys.bcb);
    // an image that would not fit the boot partition as the next fallback
    let d = temp("size");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.sys.boot.truncate(4096);
    u.startup();
    stage(&mut u, "0.1.1");
    assert!(u.status.error.as_ref().unwrap().contains("does not fit this panel's boot partition"), "{:?}", u.status.error);
    // a system without the id on its command line cannot tell its slot
    let d = temp("noid");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.sys.cmdline = "console=ttyS2 rdinit=/init".into();
    u.startup();
    assert_eq!(u.status.slot, None);
    stage(&mut u, "0.1.1");
    assert!(u.status.error.as_ref().unwrap().contains("built without update support"));
}

#[test]
fn cancel_during_the_download() {
    let d = temp("cancel");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let flag = leak();
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    ha.cancel_at = Some(("panelos-web.squashfs".into(), 300, flag));
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.cancel = flag;
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Idle);
    assert!(!u.paths.staging("0.1.1").exists());
    assert!(u.sys.bcb && note(&u).is_none());
    // cancel when ready: the next restart starts boot, the running version
    flag.store(false, Ordering::SeqCst);
    u.fetch.cancel_at = None;
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart);
    u.command(Command::Cancel);
    assert_eq!(u.status.state, State::Idle);
    assert!(note(&u).is_none() && !u.sys.bcb);
}

#[test]
fn a_failed_write_leaves_the_running_version_as_the_default() {
    let d = temp("writefail");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    u.sys.fail_recovery_writes = 2;
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Failed);
    assert!(u.status.error.as_ref().unwrap().contains("Writing PanelOS 0.1.1 to the recovery partition failed"));
    assert!(!u.sys.bcb, "boot holds the running version");
    assert_eq!(&u.sys.boot[..v0.image().len()], &v0.image()[..]);
    assert!(note(&u).is_none());
    // one failed write is tried again
    let d = temp("writeonce");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    u.sys.fail_recovery_writes = 1;
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart);
}

#[test]
fn from_the_boot_partition_nothing_is_copied() {
    let d = temp("fromboot");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    // after a roll back: 0.1.0 runs from boot, recovery holds 0.1.1 (not the default)
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.sys.recovery = slot_with(&version("0.1.2", b"ui").image());
    u.sys.bcb = false;
    u.startup();
    assert_eq!(u.status.slot, Some(Slot::Boot));
    let boot = u.sys.boot.clone();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert_eq!(u.sys.boot, boot);
    assert_eq!(&u.sys.recovery[..v1.image().len()], &v1.image()[..]);
}

#[test]
fn with_the_stock_android_kept() {
    let d = temp("android");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui 2"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    // a set of the running version (installed by an earlier update), and a bundle from before the sets
    let s0 = u.paths.set("0.1.0");
    std::fs::create_dir_all(&s0).unwrap();
    std::fs::write(s0.join("panelos-ui.squashfs"), &v0.ui).unwrap();
    std::fs::write(s0.join("panelos-web.squashfs"), &v0.web).unwrap();
    std::fs::write(s0.join("manifest.json"), &v0.manifest).unwrap();
    let old_web = u.paths.old_bundles[2].clone();
    std::fs::create_dir_all(old_web.parent().unwrap()).unwrap();
    std::fs::write(&old_web, b"web from the command-line install").unwrap();
    u.startup();
    assert!(u.status.android_kept);
    assert_eq!(slots_of(&u.status.to_json()), (Some(Slot::Recovery), true));
    assert_eq!(u.status.slots, None);
    assert!(!u.status.rollback_available);
    let android = u.sys.boot.clone();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    assert_eq!(u.sys.boot, android, "Android stays in boot");
    assert_eq!(&u.sys.recovery[..v1.image().len()], &v1.image()[..], "written over the running version");
    assert!(u.sys.bcb, "the only PanelOS left: every start brings it up (S41testboot clears it when its check fails)");
    let n0 = note(&u).unwrap();
    assert!(n0.android_kept && !n0.bundles_later, "the changed bundle fitted beside");
    // written: the running version's set and the bundle from before the sets are gone (the new set took the
    // unchanged web bundle by a link)
    assert!(!s0.exists() && !old_web.exists());
    let s1 = u.paths.set("0.1.1");
    assert_eq!(std::fs::read(s1.join("panelos-ui.squashfs")).unwrap(), b"ui 2");
    assert_eq!(std::fs::read(s1.join("panelos-web.squashfs")).unwrap(), v0.web);
    assert!(!u.fetch.requests.borrow().iter().any(|(f, _)| f.ends_with("panelos-web.squashfs")));
    assert!(!u.status.rollback_available);
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![false], "a plain restart: recovery is the default already");
    let mut n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    assert_eq!(n.status.choice, None, "the update's own restart");
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    assert_eq!(n.status.state, State::Testing, "the bundles are part of the check when they came with the update");
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(n.sys.bcb);
    assert!(!n.status.rollback_available, "no roll back with the stock Android kept");
    // only the running version's bundles are kept
    let sets: Vec<String> = std::fs::read_dir(n.paths.system()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
    assert_eq!(sets, vec!["0.1.1".to_string()]);
    // no restart of its own afterwards: its bundles came with it
    n.check_set();
    n.tick(true);
    assert!(n.sys.restarts.is_empty());
}

#[test]
fn sets_kept_retired_and_reused() {
    let d = temp("sets");
    let (v0, v1) = (version("0.1.0", b"same ui"), version("0.1.1", b"same ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    // the running version's set (with the same UI bundle), an old one and a leftover
    let s0 = u.paths.set("0.1.0");
    std::fs::create_dir_all(&s0).unwrap();
    std::fs::write(s0.join("panelos-ui.squashfs"), &v0.ui).unwrap();
    std::fs::write(s0.join("panelos-web.squashfs"), &v0.web).unwrap();
    std::fs::write(s0.join("manifest.json"), &v0.manifest).unwrap();
    std::fs::create_dir_all(u.paths.set("0.0.5")).unwrap();
    std::fs::create_dir_all(u.paths.system().join(".new-0.1.1")).unwrap();
    std::fs::create_dir_all(u.paths.system().join("not-a-version")).unwrap();
    // a bundle from before the sets: the previous version in boot may need it (A/B keeps it)
    std::fs::write(&u.paths.old_bundles[0], b"ui of the command-line install").unwrap();
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    assert!(u.paths.old_bundles[0].exists());
    let reqs = u.fetch.requests.borrow().clone();
    assert!(!reqs.iter().any(|(f, _)| f.ends_with("panelos-ui.squashfs")), "the unchanged bundle was fetched: {reqs:?}");
    assert!(!reqs.iter().any(|(f, _)| f.ends_with("panelos-web.squashfs")));
    assert_eq!(std::fs::read(u.paths.set("0.1.1").join("panelos-ui.squashfs")).unwrap(), b"same ui");
    let mut sets: Vec<String> = std::fs::read_dir(u.paths.system()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
    sets.sort();
    // 0.0.5 is in no slot; a folder that is no version is never touched
    assert_eq!(sets, vec!["0.1.0", "0.1.1", "not-a-version"]);
    // the source stays locked after the link
    assert!(u.sys.locked.borrow().contains(&s0.join("panelos-ui.squashfs")));
}

#[test]
fn a_damaged_bundle_is_fetched_again() {
    let d = temp("repair");
    let v0 = version("0.1.0", b"ui of 0.1.0");
    let mut ha = FakeHa::default();
    v0.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    let s0 = u.paths.set("0.1.0");
    std::fs::create_dir_all(&s0).unwrap();
    std::fs::write(s0.join("panelos-ui.squashfs"), b"ui of 0.1.X").unwrap();
    std::fs::write(s0.join("panelos-web.squashfs"), &v0.web).unwrap();
    std::fs::write(s0.join("manifest.json"), &v0.manifest).unwrap();
    std::fs::write(s0.join("manifest.sig"), signing_key(1).sign(&v0.manifest).to_bytes()).unwrap();
    u.startup();
    u.check_set();
    assert_eq!(std::fs::read(s0.join("panelos-ui.squashfs")).unwrap(), v0.ui);
    assert_eq!(u.status.state, State::Idle);
    let reqs = u.fetch.requests.borrow().clone();
    assert_eq!(reqs, vec![("/api/panelos/update/0.1.0/panelos-ui.squashfs".to_string(), 0)]);
    // Home Assistant without the version: retried later, the error says why
    let d = temp("repair-later");
    let mut u = panel(&d, &v0, &v0.image(), FakeHa::default());
    let s0 = u.paths.set("0.1.0");
    std::fs::create_dir_all(&s0).unwrap();
    std::fs::write(s0.join("panelos-web.squashfs"), &v0.web).unwrap();
    std::fs::write(s0.join("manifest.json"), &v0.manifest).unwrap();
    std::fs::write(s0.join("manifest.sig"), signing_key(1).sign(&v0.manifest).to_bytes()).unwrap();
    u.startup();
    u.check_set();
    assert_eq!(u.status.state, State::Repairing);
    assert!(u.status.error.as_ref().unwrap().contains("trying again in 10 minutes"));
    // between its tries a repair does not keep the CPU's top clock
    assert!(!u.check_set_due() && !u.status.state.holds_clock());
}

#[test]
fn the_image_app_restarts_once_its_missing_bundles_are_repaired() {
    let d = temp("repair-image");
    let v0 = version("0.1.0", b"ui of 0.1.0");
    let mut ha = FakeHa::default();
    v0.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.image_app = true;
    let s0 = u.paths.set("0.1.0");
    std::fs::create_dir_all(&s0).unwrap();
    std::fs::write(s0.join("manifest.json"), &v0.manifest).unwrap();
    std::fs::write(s0.join("manifest.sig"), signing_key(1).sign(&v0.manifest).to_bytes()).unwrap();
    u.startup();
    // the last update failed: the report keeps saying so after the repair
    u.fail_now("0.1.1", "PanelOS 0.1.1 did not start on this panel; the panel went back to 0.1.0.".into());
    assert!(u.check_set_due(), "a failed update's state does not stop the repair");
    u.check_set();
    assert_eq!(std::fs::read(s0.join("panelos-ui.squashfs")).unwrap(), v0.ui);
    assert_eq!(std::fs::read(s0.join("panelos-web.squashfs")).unwrap(), v0.web);
    assert_eq!(u.status.state, State::Failed);
    assert_eq!(u.status.target.as_deref(), Some("0.1.1"));
    assert!(u.status.error.as_deref().unwrap_or_default().contains("did not start"), "{:?}", u.status.error);
    // the bundles are put in use with one plain restart at a quiet moment, and that is all
    u.tick(false);
    assert!(u.sys.restarts.is_empty());
    u.tick(true);
    assert_eq!(u.sys.restarts, vec![false]);
    let mut again = after_restart(u, &v0, "boot-2");
    again.image_app = true;
    again.check_set();
    again.tick(true);
    assert!(again.sys.restarts.is_empty() && again.fetch.requests.borrow().is_empty());
    // the GPU app's repair: no restart (its bundles are in use already; the next start takes the repaired ones)
    let d = temp("repair-gpu");
    let mut ha = FakeHa::default();
    v0.serve(&mut ha, 1);
    let mut g = panel(&d, &v0, &v0.image(), ha);
    let s0 = g.paths.set("0.1.0");
    std::fs::create_dir_all(&s0).unwrap();
    std::fs::write(s0.join("manifest.json"), &v0.manifest).unwrap();
    std::fs::write(s0.join("manifest.sig"), signing_key(1).sign(&v0.manifest).to_bytes()).unwrap();
    g.startup();
    g.check_set();
    assert_eq!(g.status.state, State::Idle);
    g.tick(true);
    assert!(g.sys.restarts.is_empty());
}

#[test]
fn the_cpu_clock_is_held_while_the_updater_works() {
    thread_local!(static SEEN: RefCell<Vec<State>> = const { RefCell::new(Vec::new()) });
    let d = temp("clock");
    let (v0, v1) = (version("0.1.0", b"ui 0.1.0"), version("0.1.1", b"ui 0.1.1"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    u.on_status = |s| SEEN.with(|v| v.borrow_mut().push(s.state));
    u.startup();
    assert!(!u.status.state.holds_clock());
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    assert!(!u.status.state.holds_clock(), "waiting for the restart holds nothing");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    // every step from the download to the restart holds it, as it starts
    let seen = SEEN.with(|v| v.borrow().clone());
    for s in [State::Downloading, State::Verifying, State::Writing, State::Restarting] {
        assert!(seen.contains(&s) && s.holds_clock(), "{s:?} in {seen:?}");
    }
    // the new version's health check holds it until the commit
    let mut n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    assert!(n.status.state.holds_clock());
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(!n.status.state.holds_clock());
    assert!(!State::Failed.holds_clock() && !State::Idle.holds_clock());
}

#[test]
fn a_restart_in_a_time_window_waits_only_until_it_ends() {
    let d = temp("window");
    let (v0, v1) = (version("0.1.0", b"ui 0.1.0"), version("0.1.1", b"ui 0.1.1"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    // the window ends before a quiet moment came: no restart, still ready, and the report says why
    u.command(Command::Restart { now: false, within: Some(0) });
    u.tick(false);
    assert!(u.sys.restarts.is_empty());
    assert_eq!(u.status.to_json()["state"], "ready_to_restart");
    let error = u.status.error.clone().unwrap_or_default();
    assert!(error.contains("No quiet moment") && error.contains("0.1.1 stays ready"), "{error}");
    assert_eq!(note(&u).unwrap().phase, "ready");
    // a quiet moment after the window no longer restarts it
    u.tick(true);
    assert!(u.sys.restarts.is_empty());
    // the next window: waits for a quiet moment in it, then restarts
    u.command(Command::Restart { now: false, within: Some(3 * 3600) });
    assert_eq!(u.status.error, None);
    u.tick(false);
    assert!(u.sys.restarts.is_empty());
    u.tick(true);
    assert_eq!(u.sys.restarts, vec![true]);
    assert_eq!(u.status.state, State::Restarting);
}

#[test]
fn a_roll_back_whose_restart_fails() {
    let d = temp("rollback-fails");
    let (v0, v1) = (version("0.1.0", b"ui 0.1.0"), version("0.1.1", b"ui 0.1.1"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &old_image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    let mut n = after_restart(u, &v1, "boot-2");
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(n.status.rollback_available);

    // the restart does not start: failed with the reason, the boot command back as it was, no clock held
    n.sys.fail_restart = true;
    n.command(Command::Rollback);
    assert!(n.sys.restarts.is_empty());
    assert_eq!(n.status.state, State::Failed);
    assert!(!n.status.state.holds_clock());
    assert!(n.sys.bcb, "the panel stays on the version it runs");
    let error = n.status.error.clone().unwrap_or_default();
    assert!(error.contains("Going back to 0.1.0 failed") && error.contains("could not restart") && error.contains("still runs 0.1.1"), "{error}");
    assert_eq!(n.notice.as_ref().map(|(title, _)| title.as_str()), Some("Roll back failed"));
    assert_eq!(read_json::<Last>(&n.paths.notes.join("last.json")).unwrap().result, "failed");
    // tried again, it goes back
    n.sys.fail_restart = false;
    assert!(n.status.rollback_available);
    n.command(Command::Rollback);
    assert!(!n.sys.bcb);
    assert_eq!(n.sys.restarts, vec![false]);
    assert_eq!(n.status.state, State::Restarting);
}

#[test]
fn commands_from_home_assistant() {
    let ev = json!({"update": {"action": "stage", "version": "0.1.1", "files_url": "/api/panelos/update/0.1.1/"}});
    assert_eq!(command_of(&ev), Some(Command::Stage { version: "0.1.1".into(), files_url: "/api/panelos/update/0.1.1/".into() }));
    // the flat form, no files_url
    let flat = json!({"type": "update", "action": "stage", "version": "0.1.1"});
    assert_eq!(command_of(&flat), Some(Command::Stage { version: "0.1.1".into(), files_url: "/api/panelos/update/0.1.1/".into() }));
    assert_eq!(command_of(&json!({"update": {"action": "restart", "when": "now"}})), Some(Command::Restart { now: true, within: None }));
    assert_eq!(command_of(&json!({"update": {"action": "restart"}})), Some(Command::Restart { now: false, within: None }));
    assert_eq!(
        command_of(&json!({"update": {"action": "restart", "when": "quiet", "within": 5400}})),
        Some(Command::Restart { now: false, within: Some(5400) })
    );
    assert_eq!(command_of(&json!({"update": {"action": "rollback"}})), Some(Command::Rollback));
    assert_eq!(command_of(&json!({"type": "update", "action": "cancel"})), Some(Command::Cancel));
    for bad in [
        json!({"update": {"action": "stage", "version": "../../x"}}),
        json!({"update": {"action": "stage", "version": "0.1.1", "files_url": "http://elsewhere/x/"}}),
        json!({"update": {"action": "stage", "version": "0.1.1", "files_url": "/api/../../etc/"}}),
        json!({"update": {"action": "explode"}}),
        json!({"command": {"key": "x"}}),
    ] {
        assert_eq!(command_of(&bad), None, "{bad}");
    }
}

#[test]
fn the_report() {
    let d = temp("report");
    let v0 = version("0.1.0", b"ui");
    let mut u = panel(&d, &v0, &old_image(), FakeHa::default());
    u.startup();
    let r = u.status.to_json();
    assert_eq!(r["installed"], "0.1.0");
    assert_eq!(r["slot"], "recovery");
    assert_eq!(r["slots"], json!({"recovery": "0.1.0", "boot": null}));
    assert_eq!(r["android_kept"], false);
    assert_eq!(r["state"], "idle");
    assert_eq!(r["target"], Value::Null);
    assert_eq!(r["progress"], Value::Null);
    assert_eq!(r["free_bytes"], 1u64 << 30);
    assert_eq!(r["keys"].as_array().unwrap().len(), 2);
    assert_eq!(r["keys"][0]["name"], "backup");
}

#[test]
fn the_immutable_attribute_on_a_real_file_system() {
    // root on a file system that has it (ext4); anything else skips
    let d = temp("chattr");
    let f = d.0.join("x");
    std::fs::write(&f, b"x").unwrap();
    if panel::set_immutable(&f, true).is_err() {
        return;
    }
    let removed = std::fs::remove_file(&f);
    panel::set_immutable(&f, false).unwrap();
    assert!(removed.is_err(), "an immutable file was removed");
    std::fs::remove_file(&f).unwrap();
}

#[test]
fn older_versions_are_refused() {
    let (v0, v1, rc) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"), version("0.1.1-rc1", b"ui"));
    for (older, name) in [(&v0, "0.1.0"), (&rc, "0.1.1-rc1")] {
        let d = temp(&format!("older-{name}"));
        let mut ha = FakeHa::default();
        older.serve(&mut ha, 1);
        // 0.1.1 runs from recovery, 0.1.0 is in boot
        let mut u = panel(&d, &v1, &v0.image(), ha);
        u.startup();
        let before = (u.sys.recovery.clone(), u.sys.boot.clone());
        stage(&mut u, name);
        assert_eq!(u.status.state, State::Failed, "{name}");
        let err = u.status.error.clone().unwrap();
        assert!(err.contains("older than the 0.1.1") && err.contains("Roll back"), "{err}");
        assert_eq!((u.sys.recovery.clone(), u.sys.boot.clone()), before);
        assert!(u.sys.bcb && note(&u).is_none());
        assert!(u.fetch.requests.borrow().is_empty(), "nothing is fetched for an older version");
        // the way down is the roll back
        assert!(u.status.rollback_available);
    }
    // the running version itself is not refused: its system runs already, so nothing is written (the previous version
    // stays in boot for Roll back; staging_the_system_that_runs_installs_nothing)
    let d = temp("older-same");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v1, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Installed, "{:?}", u.status.error);
    assert!(u.status.same_image.is_some() && u.status.rollback_available);
    // and a release after its own pre-release
    let d = temp("older-pre");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &rc, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
}

/// Two new bundles of `n` bytes each (they differ from the ones every other test version has).
fn version_with_new_bundles(v: &'static str, n: usize) -> Version {
    let mut x = version(v, &vec![b'u'; n]);
    x.web = vec![b'w'; n];
    x.manifest = manifest_for(v, "0.1.0", &x.kernel, &x.ramdisk, &x.ui, &x.web);
    x
}

#[test]
fn with_the_stock_android_kept_the_bundles_come_after_the_health_check() {
    let d = temp("android-later");
    let (v0, v1) = (version("0.1.0", b"ui"), version_with_new_bundles("0.1.1", 100 << 10));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    // 0.1.0 from the command-line install: its bundles in the old places, 150 KiB each; room for the new image now,
    // not for the new bundles (200 KiB) beside the old ones
    for f in &u.paths.old_bundles[1..] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'o'; 150 << 10]).unwrap();
    }
    u.sys.free = MARGIN + (64 << 10);
    u.startup();
    let android = u.sys.boot.clone();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    assert_eq!(u.sys.boot, android);
    assert_eq!(&u.sys.recovery[..v1.image().len()], &v1.image()[..]);
    assert!(u.sys.bcb);
    assert!(note(&u).unwrap().bundles_later);
    // nothing of the bundles fetched yet; the new set holds the manifest only; the old bundles are gone
    assert!(!u.fetch.requests.borrow().iter().any(|(f, _)| f.ends_with(".squashfs")), "{:?}", u.fetch.requests.borrow());
    let s1 = u.paths.set("0.1.1");
    assert!(s1.join("manifest.json").is_file() && s1.join("manifest.sig").is_file());
    assert!(!s1.join("panelos-ui.squashfs").exists() && !s1.join("panelos-web.squashfs").exists());
    assert!(u.paths.old_bundles.iter().all(|f| !f.exists()));
    assert!(!u.paths.staging("0.1.1").exists());

    // written over the running version: no cancel (nothing to go back to)
    u.command(Command::Cancel);
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert!(u.status.error.as_deref().unwrap_or_default().contains("cannot be cancelled"), "{:?}", u.status.error);
    assert!(note(&u).is_some() && u.sys.bcb);
    u.command(Command::Restart { now: true, within: None });
    assert_eq!(u.status.error, None);
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![false]);

    // the new version starts without bundles (the system image's app): Wi-Fi, Home Assistant and the screen pass it
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(u, &v1, "boot-2", ha);
    assert_eq!(n.status.state, State::Testing);
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(n.sys.bcb);
    assert!(!n.status.rollback_available);
    assert!(read_json::<Last>(&n.paths.notes.join("last.json")).unwrap().bundles_later);
    // then it fetches its bundles (reported as a repair) and restarts once, at a quiet moment, to use them
    n.check_set();
    assert_eq!(std::fs::read(s1.join("panelos-ui.squashfs")).unwrap(), v1.ui);
    assert_eq!(std::fs::read(s1.join("panelos-web.squashfs")).unwrap(), v1.web);
    assert_eq!(n.status.state, State::Installed);
    n.tick(false);
    assert!(n.sys.restarts.is_empty());
    assert!(read_json::<Last>(&n.paths.notes.join("last.json")).unwrap().bundles_later, "still due");
    n.tick(true);
    assert_eq!(n.sys.restarts, vec![false], "a plain restart: the boot command says recovery");
    assert_eq!(n.status.state, State::Restarting);
    assert!(!read_json::<Last>(&n.paths.notes.join("last.json")).unwrap().bundles_later);
    // and that was all
    let mut again = after_restart(n, &v1, "boot-3");
    assert_eq!(again.status.state, State::Installed);
    again.check_set();
    again.tick(true);
    assert!(again.sys.restarts.is_empty() && again.fetch.requests.borrow().is_empty());
}

#[test]
fn with_the_stock_android_kept_the_restart_for_the_bundles_survives_an_app_restart() {
    let d = temp("android-later-app");
    let (v0, v1) = (version("0.1.0", b"ui"), version_with_new_bundles("0.1.1", 100 << 10));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.sys.free = MARGIN + (64 << 10);
    for f in &u.paths.old_bundles[1..] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'o'; 150 << 10]).unwrap();
    }
    u.startup();
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(u, &v1, "boot-2", ha);
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    n.check_set();
    assert!(n.fetch.requests.borrow().iter().any(|(f, _)| f.ends_with("panelos-web.squashfs")));
    // the app ends before the quiet moment came (the same boot, the bundles not mounted): the restart still comes
    let mut again = after_restart(n, &v1, "boot-2");
    again.check_set();
    again.tick(true);
    assert_eq!(again.sys.restarts, vec![false]);
    assert!(again.fetch.requests.borrow().is_empty(), "nothing fetched twice");
    // a power cut before that restart: the next start mounted them, so no restart of its own
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(again, &v1, "boot-3", ha);
    let mut last: Last = read_json(&n.paths.notes.join("last.json")).unwrap();
    last.bundles_later = true;
    write_json(&n.paths.notes.join("last.json"), &last).unwrap();
    n.bundles_in_use = |_, _| true;
    n.check_set();
    n.tick(true);
    assert!(n.sys.restarts.is_empty());
    assert!(!read_json::<Last>(&n.paths.notes.join("last.json")).unwrap().bundles_later);
}

#[test]
fn the_apps_crashes_during_an_updates_start_are_reported() {
    let d = temp("crashes");
    let (v0, v1) = (version("0.1.0", b"ui"), version_with_new_bundles("0.1.1", 100 << 10));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.sys.free = MARGIN + (64 << 10);
    for f in &u.paths.old_bundles[1..] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'o'; 150 << 10]).unwrap();
    }
    let crashes = u.paths.notes.parent().unwrap().join("app-crashes");
    // as S90nspanel-app writes them: boot id, uptime, app, exit status, seconds it ran
    std::fs::create_dir_all(crashes.parent().unwrap()).unwrap();
    std::fs::write(&crashes, "boot-1 40 gpu 101 1\n").unwrap();
    u.startup();
    u.note_crashes();
    assert_eq!(u.status.crashes, None, "no update's start");
    assert_eq!(u.status.to_json()["crashes"], Value::Null);
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    u.note_crashes();
    assert_eq!(u.status.crashes, None, "ready, not started");
    // the new version's start: its app stopped twice (an earlier boot's line and a plain exit do not count)
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(u, &v1, "boot-2", ha);
    assert_eq!(n.status.state, State::Testing);
    n.note_crashes();
    assert_eq!(n.status.crashes, Some(0));
    assert_eq!(n.status.to_json()["crashes"], json!(0));
    std::fs::write(&crashes, "boot-1 40 gpu 101 1\nboot-2 12 image 101 1\nboot-2 15 image 134 0\nboot-2 18 image 0 1\n").unwrap();
    n.note_crashes();
    assert_eq!(n.status.crashes, Some(2));
    assert_eq!(n.status.to_json()["crashes"], json!(2));
    // after the health check, while its bundles are fetched: still the update's start
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    n.note_crashes();
    assert_eq!(n.status.crashes, Some(2));
    n.check_set();
    n.tick(true);
    assert_eq!(n.sys.restarts, vec![false]);
    // the restart that put them in use ended it
    let mut again = after_restart(n, &v1, "boot-3");
    again.note_crashes();
    assert_eq!(again.status.crashes, None);
    assert_eq!(again.status.to_json()["crashes"], Value::Null);
}

/// The stock Android kept, an update to 0.1.1 whose bundles come after its health check, at its first start (the
/// image's app, no bundles mounted).
fn android_kept_started(name: &str) -> (Dir, Updater<Fake, FakeHa>, Version) {
    let d = temp(name);
    let (v0, v1) = (version("0.1.0", b"ui"), version_with_new_bundles("0.1.1", 100 << 10));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.sys.free = MARGIN + (64 << 10);
    for f in &u.paths.old_bundles[1..] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'o'; 150 << 10]).unwrap();
    }
    u.startup();
    stage(&mut u, "0.1.1");
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(u, &v1, "boot-2", ha);
    n.image_app = true;
    n.note_screen();
    (d, n, v1)
}

/// The UI tests' health check of that start: Wi-Fi and Home Assistant up, no bundles mounted, `frame` as the image's
/// app reports it; the state after it.
pub(crate) fn android_kept_first_start(frame: bool) -> State {
    let (_d, mut n, _) = android_kept_started("android-first-start");
    assert_eq!(n.status.state, State::Testing);
    n.health(Health { wifi: true, ha: true, frame, bundles: false, crash_loop: false });
    n.status.state
}

#[test]
fn the_image_app_says_what_it_fetches() {
    thread_local!(static SEEN: RefCell<Vec<Option<FetchPhase>>> = const { RefCell::new(Vec::new()) });
    let (_d, mut n, v1) = android_kept_started("fetch-screen");
    n.on_status = |s| SEEN.with(|v| v.borrow_mut().push(s.screen.as_ref().map(|s| s.phase)));
    let phase = |n: &Updater<Fake, FakeHa>| n.status.screen.as_ref().map(|s| (s.phase, s.update_start, s.version.clone()));
    // the test start: the bundles come after it
    assert_eq!(phase(&n), Some((FetchPhase::Starting, true, "0.1.1".to_string())));
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert_eq!(phase(&n).map(|p| p.0), Some(FetchPhase::Starting));
    // fetched (reported as a repair), then the restart that puts them in use
    n.check_set();
    assert!(SEEN.with(|v| v.borrow().contains(&Some(FetchPhase::Fetching))), "{:?}", SEEN.with(|v| v.borrow().clone()));
    assert_eq!(phase(&n), Some((FetchPhase::Restarting, true, "0.1.1".to_string())));
    n.tick(true);
    assert_eq!(n.sys.restarts, vec![false]);
    n.note_screen();
    assert_eq!(phase(&n), Some((FetchPhase::Restarting, true, "0.1.1".to_string())), "until the panel goes");
    // the next start mounts them: nothing to show
    let mut again = after_restart(n, &v1, "boot-3");
    again.image_app = true;
    again.check_set();
    again.note_screen();
    assert_eq!(again.status.screen, None);
    // the GPU app (bundles mounted) never shows it
    let (_d, mut g, _) = android_kept_started("fetch-screen-gpu");
    g.image_app = false;
    g.note_screen();
    assert_eq!(g.status.screen, None);
    // a fetch that fails waits, and says so
    let (_d, mut w, _) = android_kept_started("fetch-screen-waits");
    w.fetch = FakeHa::default();
    w.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    w.check_set();
    assert_eq!(w.status.state, State::Repairing);
    assert_eq!(phase(&w).map(|p| p.0), Some(FetchPhase::Waiting));
}

#[test]
fn with_the_stock_android_kept_a_full_update_may_still_not_fit() {
    let d = temp("android-space");
    let (v0, v1) = (version("0.1.0", b"ui"), version_with_new_bundles("0.1.1", 100 << 10));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    // the old bundles leave 2 × 20 KiB: not room enough for the new 200 KiB
    for f in &u.paths.old_bundles[1..] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'o'; 20 << 10]).unwrap();
    }
    u.sys.free = MARGIN + (64 << 10);
    u.startup();
    let before = (u.sys.recovery.clone(), u.sys.boot.clone());
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Failed);
    let err = u.status.error.clone().unwrap();
    assert!(err.contains("Not enough space") && err.contains("even without the files of 0.1.0"), "{err}");
    assert_eq!((u.sys.recovery.clone(), u.sys.boot.clone()), before, "nothing written");
    assert!(u.sys.bcb && note(&u).is_none());
    assert!(u.paths.old_bundles[1..].iter().all(|f| f.exists()), "nothing removed");
    // no room even for the new image
    u.sys.free = 1 << 10;
    stage(&mut u, "0.1.1");
    assert!(u.status.error.as_ref().unwrap().contains("Not enough space on the panel for PanelOS 0.1.1: it needs"), "{:?}", u.status.error);
    assert_eq!((u.sys.recovery.clone(), u.sys.boot.clone()), before);
}

#[test]
fn with_the_stock_android_kept_a_failed_write_says_android_comes_next() {
    let d = temp("android-writefail");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui 2"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.sys.fail_recovery_writes = 2;
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Failed);
    let err = u.status.error.clone().unwrap();
    assert!(err.contains("starts the stock Android") && err.contains("command-line tools"), "{err}");
}

// ---------------------------------------------------------------- the restart's card, its plan and the choices

/// A panel with 0.1.1 written and waiting for its restart (A/B: 0.1.0 from recovery, copied to boot).
fn ready(name: &str) -> (Dir, Updater<Fake, FakeHa>, Version, Version) {
    let d = temp(name);
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &v0.image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    (d, u, v0, v1)
}

#[test]
fn restart_commands_with_a_card_or_a_time() {
    assert_eq!(
        command_of(&json!({"update": {"action": "restart", "when": "quiet", "card": "countdown", "within": 600}})),
        Some(Command::Ask { card: Card::Countdown, within: Some(600) })
    );
    assert_eq!(command_of(&json!({"update": {"action": "restart", "card": "ask"}})), Some(Command::Ask { card: Card::Ask, within: None }));
    assert_eq!(command_of(&json!({"update": {"action": "restart", "at": 1_800_003_600u64}})), Some(Command::RestartAt { at: 1_800_003_600 }));
    // Home Assistant's Restart now wins over anything else in it
    assert_eq!(command_of(&json!({"update": {"action": "restart", "when": "now", "card": "ask"}})), Some(Command::Restart { now: true, within: None }));
    // a card this panel does not know: the plain restart at a quiet moment
    assert_eq!(command_of(&json!({"update": {"action": "restart", "card": "fanfare"}})), Some(Command::Restart { now: false, within: None }));
}

#[test]
fn off_the_countdown_card_restarts_by_itself_or_never_asks_again() {
    let (_d, mut u, v0, v1) = ready("card-off");
    let r = u.status.to_json();
    assert_eq!((r["restart"]["card"].clone(), r["choice"].clone()), (Value::Null, Value::Null));
    // "Off", after an install started in Home Assistant: the countdown card, no window
    u.command(Command::Ask { card: Card::Countdown, within: None });
    assert_eq!(u.card_wanted(), Some(Card::Countdown));
    assert_eq!(u.status.to_json()["restart"]["card"], "countdown");
    u.tick(true);
    assert!(u.sys.restarts.is_empty(), "the card restarts, not the quiet moment");
    // no answer: the countdown ran out
    u.command(Command::Answer(Answer::Timeout));
    assert_eq!(u.sys.restarts, vec![true]);
    assert_eq!(u.status.state, State::Restarting);
    let c = u.status.choice.clone().unwrap();
    assert_eq!((c.id, c.what.as_str(), c.card), (1, "timeout", Some(Card::Countdown)));
    assert_eq!(note(&u).unwrap().choice.unwrap().what, "timeout");
    // the new version reports it too (the report may not have reached Home Assistant before the restart)
    let n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    assert_eq!(n.status.choice.as_ref().map(|c| (c.id, c.what.as_str())), Some((1, "timeout")));

    // later: no card again, an app restart neither; only Home Assistant's Restart now restarts it
    let (_d, mut u, _, _) = ready("card-off-later");
    u.command(Command::Ask { card: Card::Countdown, within: None });
    u.command(Command::Answer(Answer::Later));
    assert_eq!(u.card_wanted(), None);
    assert_eq!(u.status.to_json()["restart"]["postponed"], "off");
    assert_eq!(u.status.choice.as_ref().unwrap().what, "later");
    u.tick(true);
    let mut u = after_restart(u, &v0, "boot-1");
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert_eq!(u.card_wanted(), None);
    assert_eq!(u.status.to_json()["restart"]["postponed"], "off");
    u.tick(true);
    assert!(u.sys.restarts.is_empty());
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![true], "Home Assistant's Restart now: at once, no quiet moment");
}

#[test]
fn in_a_time_window_the_countdown_card_or_the_next_window() {
    let (_d, mut u, _, _) = ready("card-window");
    u.command(Command::Ask { card: Card::Countdown, within: Some(3600) });
    assert_eq!(u.card_wanted(), Some(Card::Countdown));
    u.command(Command::Answer(Answer::Later));
    assert_eq!(u.status.to_json()["restart"]["postponed"], "window");
    assert_eq!(u.card_wanted(), None);
    u.tick(true);
    assert!(u.sys.restarts.is_empty());
    // the next window: the card again; the restart now chosen
    u.command(Command::Ask { card: Card::Countdown, within: Some(3600) });
    assert_eq!(u.status.to_json()["restart"]["postponed"], Value::Null);
    assert_eq!(u.card_wanted(), Some(Card::Countdown));
    u.command(Command::Answer(Answer::Now));
    assert_eq!(u.sys.restarts, vec![true]);
    let c = u.status.choice.clone().unwrap();
    assert_eq!((c.id, c.what.as_str()), (2, "now"));

    // the window ends before the card could show: no restart, the reason given; a card on the screen runs to its end
    let (_d, mut u, _, _) = ready("card-window-end");
    u.command(Command::Ask { card: Card::Countdown, within: Some(0) });
    u.card_up = || true;
    u.tick(false);
    assert_eq!(u.card_wanted(), Some(Card::Countdown), "on the screen: it runs to its end");
    u.card_up = || false;
    u.tick(false);
    assert_eq!(u.card_wanted(), None);
    assert!(u.status.error.as_deref().unwrap_or_default().contains("No quiet moment"), "{:?}", u.status.error);
    assert!(u.sys.restarts.is_empty());
    // an answer that comes too late does nothing
    u.command(Command::Answer(Answer::Timeout));
    assert!(u.sys.restarts.is_empty());
}

#[test]
fn at_a_time_i_pick_the_question_and_the_time_picked() {
    let (_d, mut u, v0, _) = ready("card-ask");
    u.command(Command::Ask { card: Card::Ask, within: None });
    assert_eq!(u.card_wanted(), Some(Card::Ask));
    u.tick(true);
    assert!(u.sys.restarts.is_empty(), "it waits for the answer");
    // the question stays until answered, an app restart too
    let mut u = after_restart(u, &v0, "boot-1");
    assert_eq!(u.card_wanted(), Some(Card::Ask));
    // (its normal button opens the picker on the panel: no answer of its own)
    u.command(Command::Answer(Answer::Later));
    assert_eq!(u.card_wanted(), Some(Card::Ask));
    // a time picked on the panel: no card any more, the restart at the first quiet moment from then
    let at = u.sys.now() + 3600;
    u.command(Command::Answer(Answer::Set(at)));
    assert_eq!(u.card_wanted(), None);
    let r = u.status.to_json();
    assert_eq!((r["restart"]["at"].as_u64(), r["restart"]["picked"].as_str()), (Some(at), Some("panel")));
    assert_eq!((r["choice"]["what"].as_str(), r["choice"]["at"].as_u64(), r["choice"]["card"].as_str()), (Some("set"), Some(at), Some("ask")));
    u.tick(true);
    assert!(u.sys.restarts.is_empty(), "not yet");
    let mut u = after_restart(u, &v0, "boot-1");
    assert_eq!(u.status.to_json()["restart"]["at"].as_u64(), Some(at), "kept across an app restart");
    u.sys.clock.set(at + 60);
    u.tick(false);
    assert!(u.sys.restarts.is_empty(), "at a quiet moment");
    u.tick(true);
    assert_eq!(u.sys.restarts, vec![true]);
    assert_eq!(u.status.choice.as_ref().map(|c| c.what.as_str()), Some("time"));

    // Home Assistant's pick replaces the panel's (the later pick wins)
    let (_d, mut u, _, _) = ready("card-ask-ha");
    u.command(Command::Ask { card: Card::Ask, within: None });
    let at = u.sys.now() + 3600;
    u.command(Command::Answer(Answer::Set(at)));
    let ha_at = u.sys.now() + 7200;
    u.command(Command::RestartAt { at: ha_at });
    let r = u.status.to_json();
    assert_eq!((r["restart"]["at"].as_u64(), r["restart"]["picked"].as_str()), (Some(ha_at), Some("ha")));
    // and the restart now from the question
    let (_d, mut u, _, _) = ready("card-ask-now");
    u.command(Command::Ask { card: Card::Ask, within: None });
    u.command(Command::Answer(Answer::Now));
    assert_eq!(u.sys.restarts, vec![true]);
    assert_eq!(u.status.choice.as_ref().map(|c| c.what.as_str()), Some("now"));
}

#[test]
fn home_assistants_restart_now_comes_at_once_without_a_card() {
    let (_d, mut u, _, _) = ready("card-ha-now");
    u.command(Command::Ask { card: Card::Ask, within: None });
    u.command(Command::Restart { now: true, within: None });
    assert_eq!(u.card_wanted(), None);
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![true]);
}

#[test]
fn a_start_the_update_did_not_ask_for_goes_straight_on() {
    let (_d, mut u, v0, v1) = ready("unasked");
    u.command(Command::Ask { card: Card::Countdown, within: None });
    u.command(Command::Answer(Answer::Later));
    // a power cut: boot (0.1.0) comes up, finds the update waiting and goes on with the one-shot start
    let n = after_restart(u, &v0, "boot-2");
    assert_eq!(n.sys.restarts, vec![true]);
    assert_eq!(note(&n).unwrap().phase, "unasked");
    // the new version's test start: the postponement gone, the start told for the history
    let mut v = after_restart(n, &v1, "boot-3");
    assert_eq!(v.status.state, State::Testing);
    let c = v.status.choice.clone().unwrap();
    assert_eq!((c.id, c.what.as_str()), (2, "unasked"));
    assert_eq!(v.status.plan, None);
    assert_eq!(v.status.to_json()["choice"]["what"], "unasked");
    v.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(v.status.state, State::Installed);
    assert!(v.sys.bcb && note(&v).is_none());

    // S00pending-update went on before the splash (the note says so): the same; a failed test start is reported by
    // the version in boot and does not go on again
    let (_d, u, v0, v1) = ready("unasked-early");
    let mut w = note(&u).unwrap();
    w.phase = "unasked".into();
    write_json(&u.paths.notes.join("trying.json"), &w).unwrap();
    let v = after_restart(u, &v1, "boot-2");
    assert_eq!(v.status.choice.as_ref().map(|c| (c.id, c.what.as_str())), Some((1, "unasked")));
    let back = after_restart(v, &v0, "boot-3");
    assert!(back.sys.restarts.is_empty());
    assert_eq!(back.status.state, State::Failed);
    assert!(back.status.error.as_deref().unwrap_or_default().contains("went back to 0.1.0"), "{:?}", back.status.error);
}

#[test]
fn with_the_stock_android_kept_a_power_cut_while_ready_starts_the_new_version() {
    let d = temp("android-cut");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui 2"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert!(u.sys.bcb);
    // the boot command says recovery: U-Boot starts the new version, as its test start
    let mut n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    assert_eq!(n.status.choice.as_ref().map(|c| c.what.as_str()), Some("unasked"));
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    // the boot command not set after the write: a restart is the one-shot test start, as before
    let d = temp("android-cut-nobcb");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.startup();
    u.sys.fail_bcb_open = true;
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert!(!u.sys.bcb);
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![true]);
}

/// Another build of the same version number: its own kernel, so its own image and id.
fn rebuilt(v: &'static str, ui: &[u8]) -> Version {
    let mut r = version(v, ui);
    r.kernel = format!("kernel of {v}, built again").repeat(300).into_bytes();
    r.manifest = manifest_for(v, "0.1.0", &r.kernel, &r.ramdisk, ui, &r.web);
    r
}

/// A panel that runs 0.1.1 from recovery (installed by an update and committed), 0.1.0 in boot.
fn installed(name: &str) -> (Dir, Updater<Fake, FakeHa>, Version, Version) {
    let (d, mut u, v0, v1) = ready(name);
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(u, &v1, "boot-2", ha);
    n.health(Health { wifi: true, ha: true, frame: true, bundles: true, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    (d, n, v0, v1)
}

#[test]
fn staging_the_system_that_runs_installs_nothing() {
    let (_d, mut u, v0, v1) = installed("same-stage");
    let (boot, recovery) = (u.sys.boot.clone(), u.sys.recovery.clone());
    let sets = |u: &Updater<Fake, FakeHa>| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(u.paths.system()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    };
    let sets_before = sets(&u);
    u.sys.boot_writes = 0;
    u.fetch.requests.borrow_mut().clear();
    stage(&mut u, "0.1.1");
    // nothing written: the previous version stays in boot (and its set), recovery as it was, still the default
    assert_eq!(u.status.state, State::Installed, "{:?}", u.status.error);
    assert_eq!(u.status.error, None);
    assert!(u.sys.boot == boot && u.sys.recovery == recovery && u.sys.boot_writes == 0);
    assert!(u.sys.bcb && u.sys.restarts.is_empty() && note(&u).is_none());
    assert_eq!(sets(&u), sets_before, "the sets as they were");
    assert!(!u.paths.staging("0.1.1").exists());
    assert!(u.status.rollback_available, "Roll back to 0.1.0 is still there");
    // only the manifest and its signature were fetched
    let fetched: Vec<String> = u.fetch.requests.borrow().iter().map(|(url, _)| url.rsplit('/').next().unwrap().to_string()).collect();
    assert_eq!(fetched, ["manifest.json", "manifest.sig"]);
    // the report says so, with the version and when (the integration's history notes it once)
    let r = u.status.to_json();
    assert_eq!((r["state"].as_str(), r["target"].as_str()), (Some("installed"), Some("0.1.1")));
    assert_eq!(r["same_image"]["version"], "0.1.1");
    assert_eq!(r["same_image"]["time"].as_u64(), Some(u.sys.now()));
    assert!(u.notice.is_none());
    // kept across an app start; a real update clears it
    let mut u = after_restart(u, &v1, "boot-2");
    assert_eq!(u.status.state, State::Installed);
    assert_eq!(u.status.same_image.as_ref().map(|(v, _)| v.as_str()), Some("0.1.1"));
    let v2 = version("0.1.2", b"ui");
    let mut ha = FakeHa::default();
    v2.serve(&mut ha, 1);
    u.fetch = ha;
    stage(&mut u, "0.1.2");
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert_eq!(u.status.to_json()["same_image"], Value::Null);
    let _ = v0;

    // with the stock Android kept: the same, nothing written over the running version
    let d = temp("same-stage-android");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v1, &android_image(), ha);
    u.startup();
    let recovery = u.sys.recovery.clone();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Installed, "{:?}", u.status.error);
    assert!(u.sys.recovery == recovery && u.sys.bcb && note(&u).is_none());
}

#[test]
fn the_system_that_runs_with_other_bundles_is_refused() {
    let (_d, mut u, _v0, v1) = installed("same-other-bundles");
    // the same kernel and ramdisk (the same system), another UI bundle
    let other = Version { v: "0.1.1", kernel: v1.kernel.clone(), ramdisk: v1.ramdisk.clone(), ui: b"ui changed".to_vec(), web: v1.web.clone(), manifest: manifest_for("0.1.1", "0.1.0", &v1.kernel, &v1.ramdisk, b"ui changed", &v1.web) };
    let mut ha = FakeHa::default();
    other.serve(&mut ha, 1);
    u.fetch = ha;
    let (boot, recovery) = (u.sys.boot.clone(), u.sys.recovery.clone());
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::Failed);
    let err = u.status.error.clone().unwrap();
    assert!(err.contains("has the system this panel runs already") && err.contains("a version of its own"), "{err}");
    assert!(u.sys.boot == boot && u.sys.recovery == recovery && u.sys.bcb);
    assert_eq!(std::fs::read(u.paths.set("0.1.1").join("panelos-ui.squashfs")).unwrap(), b"ui", "the running set as it was");
}

/// What an updater from before left after staging the system that runs: that system in both partitions, the boot
/// command clear, the note "ready" with the running id (live test 2, 0.1.0-t5 over 0.1.0-t5).
fn same_image_in_both_partitions(name: &str, phase: &str) -> (Dir, Updater<Fake, FakeHa>, Version) {
    let (d, mut u, _v0, v1) = installed(name);
    u.sys.boot = u.sys.recovery.clone();
    u.sys.bcb = false;
    let mut w = Note {
        version: "0.1.1".into(),
        from: "0.1.1".into(),
        id: v1.id(),
        phase: phase.into(),
        boot_id: "boot-2".into(),
        time: 1,
        android_kept: false,
        bundles_later: false,
        plan: Plan { postponed: Some("off".into()), ..Plan::default() },
        choice: None,
    };
    w.choice = Some(Choice { id: 1, what: "later".into(), card: Some(Card::Countdown), at: None, time: 2 });
    write_json(&u.paths.notes.join("trying.json"), &w).unwrap();
    let _ = std::fs::remove_file(u.paths.notes.join("last.json"));
    (d, u, v1)
}

#[test]
fn a_note_of_the_system_that_runs_in_both_partitions_counts_as_installed() {
    // a plain restart (BCB clear: boot), the one-shot start into recovery that the app's own go-on made, and the
    // update's own restart: no restart, no failure, no notice; recovery the default again (S41testboot's wait ends)
    for phase in ["ready", "unasked", "restarting"] {
        let (_d, u, v1) = same_image_in_both_partitions(&format!("same-note-{phase}"), phase);
        let n = after_restart(u, &v1, "boot-3");
        assert!(n.sys.restarts.is_empty(), "{phase}: restarted {:?}", n.sys.restarts);
        assert_eq!(n.status.state, State::Installed, "{phase}: {:?}", n.status.error);
        assert_eq!(n.status.error, None);
        assert!(n.notice.is_none(), "{phase}");
        assert!(note(&n).is_none(), "{phase}: the note stays");
        assert!(n.sys.bcb, "{phase}: recovery (the same system) is the default again");
        assert_eq!(n.status.to_json()["same_image"]["version"], "0.1.1");
        let last: Last = read_json(&n.paths.notes.join("last.json")).unwrap();
        assert!(last.result == "installed" && last.same_image);
        // and so after the next app start
        let again = after_restart(n, &v1, "boot-3");
        assert_eq!(again.status.state, State::Installed);
    }
    // a write of it that stopped half way: no failure either, but recovery does not become the default
    let (_d, u, v1) = same_image_in_both_partitions("same-note-writing", "writing");
    let n = after_restart(u, &v1, "boot-3");
    assert_eq!(n.status.state, State::Installed);
    assert!(!n.sys.bcb && note(&n).is_none() && n.notice.is_none());
}

#[test]
fn a_failed_build_of_the_same_version_names_no_version_to_go_back_to() {
    let (_d, mut u, _v0, v1) = installed("same-version-build");
    let v1b = rebuilt("0.1.1", b"ui");
    assert_ne!(v1b.id(), v1.id());
    let mut ha = FakeHa::default();
    v1b.serve(&mut ha, 1);
    u.fetch = ha;
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "another build is an update: {:?}", u.status.error);
    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    // its test start never logged in to Home Assistant: S41testboot restarted into boot (the build that ran before)
    let mut n = after_restart(u, &v1b, "boot-3");
    assert_eq!(n.status.state, State::Testing);
    n.health(Health { wifi: true, ha: false, frame: true, bundles: true, crash_loop: false });
    n.sys.bcb = false;
    let back = after_restart(n, &v1, "boot-4");
    assert_eq!(back.status.state, State::Failed);
    let err = back.status.error.clone().unwrap();
    assert!(err.contains("went back to the build of PanelOS 0.1.1 it ran before"), "{err}");
    assert!(!err.contains("went back to 0.1.1"), "{err}");
    // the other failure texts: interrupted while written, restarted before it was tried
    for (phase, want) in [("writing", "interrupted while it was being written"), ("ready", "restarted before PanelOS 0.1.1 was tried")] {
        let w = Note { version: "0.1.1".into(), from: "0.1.1".into(), id: v1b.id(), phase: phase.into(), boot_id: "boot-4".into(), time: 1, android_kept: false, bundles_later: false, plan: Plan::default(), choice: None };
        let reason = back.failure_reason(&w);
        assert!(reason.contains(want) && reason.contains("the build of PanelOS 0.1.1 it ran before") && !reason.contains("went back to 0.1.1"), "{reason}");
    }
}

#[test]
fn reboot_to_android_with_the_stock_android_kept() {
    let d = temp("to-android");
    let v0 = version("0.1.0", b"ui");
    let mut u = panel(&d, &v0, &android_image(), FakeHa::default());
    u.startup();
    assert!(u.status.android_kept);
    assert_eq!(command_of(&json!({"update": {"action": "android"}})), Some(Command::Android));
    let (recovery, boot) = (u.sys.recovery.clone(), u.sys.boot.clone());
    u.command(Command::Android);
    assert!(!u.sys.bcb, "the boot command is clear: the boot partition, the stock Android, starts");
    assert_eq!(u.sys.restarts, vec![false], "a plain restart, not the one-shot into recovery");
    assert!(u.sys.recovery == recovery && u.sys.boot == boot && u.sys.boot_writes == 0, "nothing written");
    assert!(note(&u).is_none() && !u.paths.notes.join("last.json").exists(), "no note");
    assert_eq!(u.status.state, State::Idle);
}

#[test]
fn reboot_to_android_refused_without_the_stock_android() {
    let d = temp("to-android-ab");
    let (v1, v0) = (version("0.1.1", b"ui"), version("0.1.0", b"ui"));
    // A/B: the previous version in boot; an old PanelOS copy from before 0.1.0; nothing that starts
    for (boot, why) in [(v0.image(), "holds PanelOS"), (old_image(), "holds PanelOS"), (vec![0u8; 4096], "no system")] {
        let mut u = panel(&d, &v1, &boot, FakeHa::default());
        u.startup();
        assert!(!u.status.android_kept);
        let err = u.to_android().unwrap_err();
        assert!(err.contains(why), "{err}");
        u.command(Command::Android);
        assert!(u.sys.bcb, "the boot command stays: {why}");
        assert!(u.sys.restarts.is_empty(), "no restart: {why}");
    }
}

#[test]
fn reboot_to_android_refused_while_an_update_is_under_way() {
    let d = temp("to-android-busy");
    let (v0, v1) = (version("0.1.0", b"ui"), version("0.1.1", b"ui 2"));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &android_image(), ha);
    u.startup();
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    let err = u.to_android().unwrap_err();
    assert!(err.contains("update is under way"), "{err}");
    assert!(u.sys.bcb && u.sys.restarts.is_empty());
    assert_eq!(note(&u).unwrap().phase, "ready", "the update's note stays");
}

#[test]
fn reboot_to_android_that_cannot_restart_stays_on_panelos() {
    let d = temp("to-android-norestart");
    let v0 = version("0.1.0", b"ui");
    let mut u = panel(&d, &v0, &android_image(), FakeHa::default());
    u.startup();
    u.sys.fail_restart = true;
    let err = u.to_android().unwrap_err();
    assert!(err.contains("stays on PanelOS"), "{err}");
    assert!(u.sys.bcb, "the boot command is back: PanelOS stays the default");
}
