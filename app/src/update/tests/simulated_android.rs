//! Development: the stock Android simulated (`SIMULATE_ANDROID`) on a panel whose boot partition holds a PanelOS
//! copy. The Android-kept rules apply, and no step writes the boot partition: the stage, the refused roll back and
//! cancel, the restart, the health check and the commit, the bundles fetched after it and their restart, a test start
//! that fails (the fall back starts the copy: "Android"), and an install or roll back tried from there.

use super::*;

/// The boot partition's PanelOS copy (what stands for the stock Android).
fn copy() -> Version {
    version("0.1.0-t1", b"ui of the copy")
}

/// A panel that runs 0.1.0 from recovery with the copy in boot, and 0.1.0's bundles from the command-line install on
/// the persistent partition (150 KiB each): room for 0.1.1's image now, not for its new bundles beside the old ones.
fn simulated_panel(name: &str, simulated: bool) -> (Dir, Updater<Fake, FakeHa>, Version, Version) {
    let d = temp(name);
    let (v0, v1) = (version("0.1.0", b"ui"), version_with_new_bundles("0.1.1", 100 << 10));
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut u = panel(&d, &v0, &copy().image(), ha);
    u.sys.simulate_android = simulated;
    for f in &u.paths.old_bundles[1..] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'o'; 150 << 10]).unwrap();
    }
    u.sys.free = MARGIN + (64 << 10);
    u.startup();
    (d, u, v0, v1)
}

/// The boot partition as it was, and no write or flush ever reached it.
fn untouched(u: &Updater<Fake, FakeHa>, boot: &[u8], step: &str) {
    assert!(u.sys.boot == boot, "{step}: the boot partition changed");
    assert_eq!(u.sys.boot_writes, 0, "{step}: a write reached the boot partition");
}

/// A release build: no simulation, the same panel is the A/B panel its slots say.
fn release_ignores_it(name: &str) {
    let (_d, u, _, _) = simulated_panel(name, true);
    assert!(!u.status.android_kept);
    assert!(u.status.slots.is_some());
}

/// 0.1.1 staged, written and restarted into (the one-shot test start), each step checked.
fn written_and_restarted(name: &str) -> (Dir, Updater<Fake, FakeHa>, Vec<u8>, Version) {
    let (d, mut u, _, v1) = simulated_panel(name, true);
    let boot = u.sys.boot.clone();
    // reported as with the stock Android kept
    assert!(u.status.android_kept);
    assert_eq!(u.status.slot, Some(Slot::Recovery));
    assert_eq!(u.status.slots, None);
    assert!(!u.status.rollback_available);
    assert_eq!(u.status.to_json()["android_kept"], true);
    assert_eq!(u.status.to_json()["slots"], Value::Null);

    // written over the running version, nothing copied to boot; the new bundles come after the health check
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    untouched(&u, &boot, "stage");
    assert_eq!(&u.sys.recovery[..v1.image().len()], &v1.image()[..]);
    assert!(u.sys.bcb, "the only PanelOS left: every start brings it up (S41testboot clears it when its check fails)");
    let n = note(&u).unwrap();
    assert!(n.android_kept && n.bundles_later);
    assert!(u.paths.old_bundles.iter().all(|f| !f.exists()), "the running version's bundles go once the new one is written");
    let s1 = u.paths.set("0.1.1");
    assert!(s1.join("manifest.json").is_file() && !s1.join("panelos-ui.squashfs").exists());
    assert!(!u.status.rollback_available);

    // no roll back, no cancel once written
    u.command(Command::Rollback);
    assert!(u.sys.restarts.is_empty() && u.sys.bcb);
    u.command(Command::Cancel);
    assert_eq!(u.status.state, State::ReadyToRestart);
    assert!(u.status.error.as_deref().unwrap_or_default().contains("cannot be cancelled"), "{:?}", u.status.error);
    untouched(&u, &boot, "roll back and cancel");

    u.command(Command::Restart { now: true, within: None });
    u.tick(false);
    assert_eq!(u.sys.restarts, vec![false], "a plain restart: recovery is the default already");
    untouched(&u, &boot, "restart");
    (d, u, boot, v1)
}

#[test]
fn a_simulated_android_update_that_passes_leaves_the_boot_partition_alone() {
    if !crate::dev::ON {
        return release_ignores_it("sim-pass-release");
    }
    let (_d, u, boot, v1) = written_and_restarted("sim-pass");
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut n = after_restart_with(u, &v1, "boot-2", ha);
    assert_eq!(n.status.state, State::Testing);
    assert!(n.status.android_kept && n.status.slots.is_none());
    // the system image's app without bundles: Wi-Fi, Home Assistant and the screen pass the check
    n.health(Health { wifi: true, ha: true, frame: true, bundles: false, crash_loop: false });
    assert_eq!(n.status.state, State::Installed);
    assert!(n.sys.bcb && !n.status.rollback_available);
    untouched(&n, &boot, "commit");
    // its bundles (reported as a repair), then one plain restart at a quiet moment
    n.check_set();
    let s1 = n.paths.set("0.1.1");
    assert_eq!(std::fs::read(s1.join("panelos-ui.squashfs")).unwrap(), v1.ui);
    assert_eq!(std::fs::read(s1.join("panelos-web.squashfs")).unwrap(), v1.web);
    n.tick(true);
    assert_eq!(n.sys.restarts, vec![false]);
    untouched(&n, &boot, "bundles and their restart");
    // and that was all; still no roll back
    let mut again = after_restart(n, &v1, "boot-3");
    assert_eq!(again.status.state, State::Installed);
    again.check_set();
    again.tick(true);
    again.command(Command::Rollback);
    assert!(again.sys.restarts.is_empty());
    untouched(&again, &boot, "afterwards");
}

#[test]
fn a_simulated_android_update_that_fails_starts_the_boot_partition_as_it_was() {
    if !crate::dev::ON {
        return release_ignores_it("sim-fail-release");
    }
    let (_d, u, boot, v1) = written_and_restarted("sim-fail");
    let mut n = after_restart(u, &v1, "boot-2");
    assert_eq!(n.status.state, State::Testing);
    // the Wi-Fi went down during the test start: no commit; S41testboot restarts the panel after its time
    n.health(Health { wifi: false, ha: false, frame: true, bundles: false, crash_loop: false });
    assert_eq!(n.status.state, State::Testing);
    // the app does not give up by itself: S41testboot clears the boot command when its time is over, then restarts
    assert!(n.sys.bcb);
    n.sys.bcb = false;
    untouched(&n, &boot, "test start");
    // the boot partition starts ("Android"): here the PanelOS copy, which reports what happened
    let mut ha = FakeHa::default();
    v1.serve(&mut ha, 1);
    let mut back = after_restart_with(n, &copy(), "boot-3", ha);
    untouched(&back, &boot, "fall back");
    assert_eq!(back.status.state, State::Failed);
    let err = back.status.error.clone().unwrap();
    assert!(err.contains("PanelOS 0.1.1") && err.contains("went back to 0.1.0-t1"), "{err}");
    // the boot partition is never a PanelOS slot: the copy cannot tell where it runs, so it neither updates nor
    // rolls back
    assert!(back.status.android_kept && back.status.slots.is_none());
    assert_eq!(back.status.slot, None);
    assert!(!back.status.rollback_available);
    let recovery = back.sys.recovery.clone();
    stage(&mut back, "0.1.1");
    assert_eq!(back.status.state, State::Failed);
    assert!(back.status.error.as_deref().unwrap_or_default().contains("built without update support"), "{:?}", back.status.error);
    assert!(back.sys.recovery == recovery, "recovery was written");
    back.command(Command::Rollback);
    assert!(back.sys.restarts.is_empty());
    untouched(&back, &boot, "install and roll back from the boot partition");
}

#[test]
fn the_boot_partition_guard_refuses_every_write() {
    if !crate::dev::ON {
        return release_ignores_it("sim-guard-release");
    }
    let (_d, mut u, v0, _) = simulated_panel("sim-guard", true);
    let boot = u.sys.boot.clone();
    // the copy to boot an A/B update makes, asked for directly: refused before anything is written
    let len = v0.image().len() as u64;
    let sha = u.slot_sha(Slot::Recovery, len).unwrap();
    let err = u.copy_slot(len, &sha).unwrap_err();
    assert!(err.contains("not written while the stock Android is simulated"), "{err}");
    assert!(write_slot(&mut u.sys, Slot::Boot, 0, b"x").is_err());
    assert!(flush_slot(&mut u.sys, Slot::Boot).is_err());
    untouched(&u, &boot, "guard");
    // recovery is written as before
    assert!(write_slot(&mut u.sys, Slot::Recovery, 0, b"x").is_ok() && flush_slot(&mut u.sys, Slot::Recovery).is_ok());

    // the panel's own partitions refuse it as well
    let d = temp("sim-guard-panel");
    let (r, b) = (d.0.join("sim-recovery.img"), d.0.join("sim-boot.img"));
    std::fs::write(&r, b"recovery").unwrap();
    std::fs::write(&b, b"boot").unwrap();
    let mut p = panel::PanelSystem::at(r.clone(), b.clone(), true);
    for e in [p.write_at(Slot::Boot, 0, b"x").unwrap_err(), p.flush(Slot::Boot).unwrap_err()] {
        assert!(e.contains("simulated"), "{e}");
    }
    assert_eq!(std::fs::read(&b).unwrap(), b"boot");
    // not simulated: no refusal (these files are no partitions, so the write fails further on)
    let e = panel::PanelSystem::at(r, b, false).write_at(Slot::Boot, 0, b"x").unwrap_err();
    assert!(!e.contains("simulated"), "{e}");
}

#[test]
fn without_the_simulation_the_same_panel_is_an_ab_panel_and_its_boot_partition_is_written() {
    // (the counter sees the copy an A/B update makes: the zeros above mean no write)
    let (_d, mut u, v0, _) = simulated_panel("sim-off", false);
    assert!(!u.status.android_kept);
    assert_eq!(u.status.slots, Some((Some("0.1.0".into()), Some("0.1.0-t1".into()))));
    u.sys.free = 1 << 30;
    stage(&mut u, "0.1.1");
    assert_eq!(u.status.state, State::ReadyToRestart, "{:?}", u.status.error);
    assert!(u.sys.boot_writes > 0);
    assert_eq!(&u.sys.boot[..v0.image().len()], &v0.image()[..]);
}

#[test]
fn simulated_the_bundles_stay_off_the_data_partition() {
    assert_eq!(panel::data_root(true), PathBuf::from("/mnt/persist/panelos"));
    assert_eq!(panel::old_bundles(true), vec![PathBuf::from("/mnt/persist/panelos-ui.squashfs"), PathBuf::from("/mnt/persist/panelos-web.squashfs")]);
    assert_eq!(panel::old_bundles(false).len(), 3);
}

#[test]
fn reboot_to_android_never_starts_the_simulated_android() {
    // the boot partition holds the PanelOS copy, whatever the updater reports: no clearing, no restart
    let (_d, mut u, _, _) = simulated_panel("sim-to-android", true);
    assert_eq!(u.status.android_kept, crate::dev::ON);
    let boot = u.sys.boot.clone();
    let err = u.to_android().unwrap_err();
    assert!(err.contains("holds PanelOS"), "{err}");
    u.command(Command::Android);
    assert!(u.sys.bcb && u.sys.restarts.is_empty());
    untouched(&u, &boot, "reboot to Android");
}
