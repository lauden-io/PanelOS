"""The bundle sets on a panel (tools/bundle_sets.sh, sent to the panel by tools/install_bundles.sh), on a fake tree of
a panel's folders: which sets no system uses any more, and their removal, the locked ones too.

Runs with the standard library only: python3 -m unittest discover -s tests

Needs Linux, root (chattr +i) and a file system with the immutable attribute for the temporary folder, so it runs only
with PANELOS_DISK_TESTS=1 (otherwise skipped). PANELOS_SH=<shell>: the shell to run it with (default sh; the panel's is
busybox ash).
"""

from __future__ import annotations

import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = (ROOT / "tools" / "bundle_sets.sh").read_text(encoding="utf-8").replace("\r", "")
SH = os.environ.get("PANELOS_SH", "sh")
ENABLED = (sys.platform.startswith("linux") and os.environ.get("PANELOS_DISK_TESTS") == "1"
           and hasattr(os, "geteuid") and os.geteuid() == 0 and all(shutil.which(t) for t in ("chattr", "lsattr", "mountpoint")))
SETS = "/mnt/persist/panelos/system"


def boot_image(name: str, cmdline: str) -> bytes:
    """An Android boot image header (version 0, page 2048) with the name and the command line, padded to a page."""
    head = b"ANDROID!" + struct.pack("<10I", 1000, 0x10008000, 1000, 0x11000000, 0, 0x10F00000, 0x10000100, 2048, 0, 0)
    head += name.encode().ljust(16, b"\0") + cmdline.encode().ljust(512, b"\0")
    return head.ljust(2048, b"\0")


PANELOS = "console=ttyS2 rdinit=/init panelos.id=0123456789abcdef"
ANDROID = "console=ttyFIQ0 androidboot.selinux=permissive"


@unittest.skipUnless(ENABLED, "needs Linux, root and PANELOS_DISK_TESTS=1")
class BundleSets(unittest.TestCase):
    def setUp(self) -> None:
        self.r = Path(tempfile.mkdtemp(prefix="panelos-sets-"))
        self.mounts: list[Path] = []

    def tearDown(self) -> None:
        for m in reversed(self.mounts):
            subprocess.run(["umount", str(m)], check=False)
        subprocess.run(["chattr", "-R", "-i", str(self.r)], check=False, capture_output=True)
        shutil.rmtree(self.r, ignore_errors=True)

    # -- the fake panel ----------------------------------------------------------------------------------

    def put(self, path: str, data: bytes | str) -> Path:
        p = self.r / path.lstrip("/")
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(data.encode() if isinstance(data, str) else data)
        return p

    def partition(self, index: int, name: str, image: bytes) -> None:
        self.put(f"/sys/class/block/mmcblk0p{index}/uevent", f"MAJOR=179\nMINOR={index}\nDEVNAME=mmcblk0p{index}\nDEVTYPE=partition\nPARTNAME={name}\n")
        self.put(f"/dev/mmcblk0p{index}", image)

    def panel(self, running: str, recovery: bytes, boot: bytes) -> None:
        self.put("/etc/panelos-version", running + "\n")
        self.partition(6, "boot", boot)
        self.partition(7, "recovery", recovery)

    def set(self, top: str, version: str, size: int = 300 << 10, lock: bool = True) -> Path:
        d = self.r / top.lstrip("/") / version
        for name in ("panelos-ui.squashfs", "panelos-web.squashfs", "manifest.json"):
            self.put(f"{top}/{version}/{name}", os.urandom(size if name.endswith("squashfs") else 200))
        if lock:
            # as the updater locks them: every file and the folder
            subprocess.run(["chattr", "-R", "+i", str(d)], check=True)
        return d

    def mounted(self, *files: str) -> None:
        for n, f in enumerate(files):
            self.put(f"/sys/block/loop{n}/loop/backing_file", f + "\n")

    def run_sets(self, *args: str, lib: bool = False) -> list[str]:
        env = {**os.environ, "R": str(self.r)}
        if lib:
            # taken into another script, as install_bundles.sh does: that script's own arguments are not these
            script = "BUNDLE_SETS_LIB=1\n" + SCRIPT + "\nbundle_sets_list\n"
            out = subprocess.run([SH, "-s", *args], input=script, env=env, capture_output=True, text=True, check=True)
        else:
            out = subprocess.run([SH, "-c", SCRIPT, "bundle_sets.sh", *args], env=env, capture_output=True, text=True, check=True)
        self.assertEqual(out.stderr, "")
        return out.stdout.splitlines()

    def roles(self) -> dict[str, tuple[str, str, str]]:
        """Each set listed: (version, role, mounted)."""
        out = {}
        for line in self.run_sets("list"):
            kind, path, kb, version, role, mounted = line.split()
            self.assertEqual(kind, "set")
            self.assertGreater(int(kb), 0)
            out[path] = (version, role, mounted)
        return out

    def locked(self, d: Path) -> bool:
        return "i" in subprocess.run(["lsattr", "-d", str(d)], capture_output=True, text=True, check=True).stdout.split()[0]

    # -- the cases ----------------------------------------------------------------------------------------

    def test_after_android_and_a_new_install(self) -> None:
        # the stock Android in boot, a new install of 0.1.2 in recovery; the set of 0.1.0 that ran before Android
        # (locked) and the new install's own set, mounted
        self.panel("0.1.2", boot_image("0.1.2", PANELOS), boot_image("", ANDROID))
        old = self.set(SETS, "0.1.0")
        own = self.set(SETS, "0.1.2")
        self.mounted(f"{SETS}/0.1.2/panelos-ui.squashfs", f"{SETS}/0.1.2/panelos-web.squashfs")
        self.assertTrue(self.locked(old))
        self.assertEqual(self.roles(), {f"{SETS}/0.1.0": ("0.1.0", "none", "0"), f"{SETS}/0.1.2": ("0.1.2", "running", "1")})
        # the unused one goes, locked as it was; the mounted one is never touched, whatever it is asked
        out = self.run_sets("remove", f"{SETS}/0.1.0", f"{SETS}/0.1.2")
        self.assertRegex(out[0], rf"^freed {SETS}/0\.1\.0 \d+$")
        self.assertGreaterEqual(int(out[0].split()[2]), 600)
        self.assertEqual(out[1], f"kept {SETS}/0.1.2 mounted")
        self.assertFalse(old.exists())
        self.assertTrue(own.exists() and self.locked(own) and len(list(own.iterdir())) == 3)
        # once unmounted (install_bundles.sh's swap), the running version's set can go too
        shutil.rmtree(self.r / "sys/block")
        out = self.run_sets("remove", f"{SETS}/0.1.2", f"{SETS}/0.1.0")
        self.assertRegex(out[0], rf"^freed {SETS}/0\.1\.2 \d+$")
        self.assertEqual(out[1], f"gone {SETS}/0.1.0")
        self.assertFalse(own.exists())
        self.assertEqual(self.roles(), {})

    def test_the_versions_in_the_partitions_stay(self) -> None:
        # without the stock Android: 0.1.2 runs from recovery, 0.1.1 in boot (Roll back starts it); 0.1.0 is in neither
        self.panel("0.1.2", boot_image("0.1.2", PANELOS), boot_image("0.1.1", PANELOS))
        for v in ("0.1.0", "0.1.1", "0.1.2"):
            self.set(SETS, v)
        roles = self.roles()
        self.assertEqual({p.rsplit("/", 1)[1]: r[1] for p, r in roles.items()}, {"0.1.0": "none", "0.1.1": "slot", "0.1.2": "running"})
        # an image from before 0.1.0 has no version in its header: no set is its own
        self.partition(6, "boot", boot_image("", PANELOS))
        self.assertEqual(self.roles()[f"{SETS}/0.1.1"][1], "none")
        # another system's image of the same name counts for nothing
        self.partition(6, "boot", boot_image("0.1.1", ANDROID))
        self.assertEqual(self.roles()[f"{SETS}/0.1.1"][1], "none")

    def test_an_update_under_way_keeps_every_set(self) -> None:
        self.panel("0.1.2", boot_image("0.1.2", PANELOS), boot_image("", ANDROID))
        self.set(SETS, "0.1.0")
        self.put("/mnt/persist/nspanel/update/trying.json", '{"version": "0.1.3"}')
        self.assertEqual(self.roles(), {f"{SETS}/0.1.0": ("0.1.0", "update", "0")})

    def test_only_sets_are_removed(self) -> None:
        self.panel("0.1.2", boot_image("0.1.2", PANELOS), boot_image("", ANDROID))
        keep = self.put("/mnt/persist/panelos-web.squashfs", b"web from the command-line install")
        staging = self.put("/mnt/persist/panelos/staging/0.1.3/kernel.bin", b"k")
        odd = [f"{SETS}/../staging", f"{SETS}/", f"{SETS}/0.1.0/panelos-ui.squashfs", "/mnt/persist/panelos-web.squashfs", "/etc"]
        self.assertEqual(self.run_sets("remove", *odd), [f"failed {p}" for p in odd])
        self.assertTrue(keep.exists() and staging.exists() and (self.r / "etc/panelos-version").exists())
        self.assertEqual(self.run_sets("remove", f"{SETS}/0.0.9"), [f"gone {SETS}/0.0.9"])

    def test_the_data_partition_only_while_mounted(self) -> None:
        self.panel("0.1.2", boot_image("0.1.2", PANELOS), boot_image("0.1.2", PANELOS))
        data_sets = "/mnt/data/panelos/system"
        d = self.r / "mnt/data"
        d.mkdir(parents=True)
        self.assertEqual(self.roles(), {})
        subprocess.run(["mount", "-t", "tmpfs", "-o", "size=8m", "tmpfs", str(d)], check=True)
        self.mounts.append(d)
        self.set(data_sets, "0.1.0", lock=False)
        self.set(SETS, "0.1.1")
        self.assertEqual(self.roles(), {f"{SETS}/0.1.1": ("0.1.1", "none", "0"), f"{data_sets}/0.1.0": ("0.1.0", "none", "0")})
        out = self.run_sets("remove", f"{data_sets}/0.1.0", f"{SETS}/0.1.1")
        self.assertEqual([line.split()[0] for line in out], ["freed", "freed"])
        self.assertEqual(self.roles(), {})

    def test_taken_into_another_script(self) -> None:
        self.panel("0.1.2", boot_image("0.1.2", PANELOS), boot_image("", ANDROID))
        self.set(SETS, "0.1.0")
        # the panel's part of install_bundles.sh runs with its own arguments ("clear <log>"); "remove …" must not act
        out = self.run_sets("remove", f"{SETS}/0.1.0", lib=True)
        self.assertEqual(len(out), 1)
        self.assertTrue(out[0].startswith(f"set {SETS}/0.1.0 "))
        self.assertTrue((self.r / SETS.lstrip("/") / "0.1.0").exists())


if __name__ == "__main__":
    unittest.main()
