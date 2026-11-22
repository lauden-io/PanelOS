"""The on-panel half of the repartitioning (tools/repartition_panel.sh), run on a disk image.

Runs with the standard library only: python3 -m unittest discover -s tests

Needs Linux, root and loop devices, so it runs only with PANELOS_DISK_TESTS=1 (otherwise skipped). A sparse file
the size of the eMMC gets the synthetic stock table (tools/gpt_layout.py fixture) and is attached with partition
scanning; the old data partition holds a file system with test files, mounted read-only like /mnt/data before
the switch. Then prepare and switch run as they would on the panel, and the result is read the way the next
start reads it: a fresh partition scan, the data partition mounted, grown online with resize2fs.

PANELOS_BUSYBOX_DIR=<folder>: the script runs with that folder's sh and first in PATH, for a folder of links to a
busybox built with the image's busybox config (the panel's shell and tools; e2fsprogs come from the host then).
"""

from __future__ import annotations

import hashlib
import importlib.util
import os
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("gpt_layout", ROOT / "tools" / "gpt_layout.py")
gl = importlib.util.module_from_spec(_spec)
sys.modules["gpt_layout"] = gl
_spec.loader.exec_module(gl)

DISK = 15269888
S = 512
TOOLS = ("losetup", "mke2fs", "dumpe2fs", "resize2fs", "mount", "umount", "flock", "md5sum", "dd", "sh")
ENABLED = (sys.platform.startswith("linux") and os.environ.get("PANELOS_DISK_TESTS") == "1"
           and hasattr(os, "geteuid") and os.geteuid() == 0 and all(shutil.which(t) for t in TOOLS))
BUSYBOX_DIR = os.environ.get("PANELOS_BUSYBOX_DIR")
# stock entry numbers of the partitions the script works with
STOCK_INDEX = {"KERNEL": 5, "BOOT": 6, "SYSTEM": 11, "KEYPART": 17, "STSN": 18, "STBACK": 19, "USERDATA": 20}


def sh(*cmd, check=True, **kw):
    return subprocess.run(cmd, check=check, capture_output=True, text=True, **kw)


def md5(data: bytes) -> str:
    return hashlib.md5(data).hexdigest()


def read_at(path, lba, count):
    with open(path, "rb") as f:
        f.seek(lba * S)
        return f.read(count * S)


def write_at(path, offset, data):
    with open(path, "r+b") as f:
        f.seek(offset)
        f.write(data)
        f.flush()
        os.fsync(f.fileno())


def boot_image() -> bytes:
    page, ks, rs, ss = 2048, 1000000, 500000, 300000
    hdr = bytearray(page)
    hdr[0:8] = b"ANDROID!"
    struct.pack_into("<10I", hdr, 8, ks, 0x10008000, rs, 0x11000000, ss, 0x10f00000, 0x10000100, page, 0, 0)
    hdr[64:76] = b"rdinit=/init"
    up = lambda n: -(-n // page) * page  # noqa: E731
    body = os.urandom(up(ks) + up(rs) + up(ss))
    return bytes(hdr) + body


@unittest.skipUnless(ENABLED, "needs Linux, root, loop devices and PANELOS_DISK_TESTS=1")
class PrepareAndSwitch(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="panelos-repart-", dir=os.environ.get("PANELOS_DISK_TEST_DIR"))
        self.img = os.path.join(self.tmp, "disk.img")
        self.work = os.path.join(self.tmp, "work")
        self.data = os.path.join(self.tmp, "data")
        os.makedirs(self.work)
        os.makedirs(self.data)
        with open(self.img, "wb") as f:
            f.truncate(DISK * S)
        head, tail = gl.fixture(DISK, "garbled")
        write_at(self.img, 0, head)
        write_at(self.img, (DISK - 33) * S, tail)
        self.loops = []
        self.mounts = []
        self.attach()
        self.dev = {k: f"{self.loop}p{i}" for k, i in STOCK_INDEX.items()}
        # contents: keypart/STSN/stback start random, a boot image in the boot slot, data on the old userdata
        self.keypart, self.stsn = os.urandom(512 * S), os.urandom(512 * S)
        self.boot = boot_image()
        self.put(self.dev["KEYPART"], self.keypart)
        self.put(self.dev["STSN"], self.stsn)
        self.put(self.dev["STBACK"], os.urandom(4 << 20))
        self.put(self.dev["BOOT"], self.boot)
        sh("mke2fs", "-q", "-F", "-t", "ext4", "-E", "nodiscard", "-L", "panelos-data", "-m", "0", self.dev["USERDATA"])
        self.mount(self.dev["USERDATA"], self.data, "rw")
        os.makedirs(os.path.join(self.data, "panelos-log", "deep dir"))
        self.files = {
            "panelos-ui.squashfs": os.urandom(3 << 20),
            "panelos-log/panel.log": b"line\n" * 1000,
            "panelos-log/deep dir/a file with spaces": os.urandom(5000),
            "empty": b"",
        }
        for name, content in self.files.items():
            with open(os.path.join(self.data, name), "wb") as f:
                f.write(content)
        os.symlink("panelos-ui.squashfs", os.path.join(self.data, "link"))
        sh("mount", "-o", "remount,ro", self.data)
        shutil.copy(ROOT / "tools" / "repartition_panel.sh", self.work)
        script = Path(self.work) / "repartition_panel.sh"
        script.write_bytes(script.read_bytes().replace(b"\r\n", b"\n"))
        Path(self.work, "old-head.bin").write_bytes(read_at(self.img, 0, 34))
        t, problems = gl.check_stock(gl.Disk(DISK, read_at(self.img, 0, 34)))
        self.assertEqual(problems, [])
        self.plan = gl.plan_vars(t, DISK)
        nh, nt = gl.make_images(gl.Disk(DISK, read_at(self.img, 0, 34)), gl.derive_panelos(t), t.header)
        Path(self.work, "new-head.bin").write_bytes(nh)
        Path(self.work, "new-tail.bin").write_bytes(nt)
        self.new_head, self.new_tail = nh, nt
        self.write_plan()

    def tearDown(self):
        for m in reversed(self.mounts):
            sh("umount", m, check=False)
        for loop in reversed(self.loops):
            sh("losetup", "-d", loop, check=False)
        shutil.rmtree(self.tmp, ignore_errors=True)

    def attach(self):
        self.loop = sh("losetup", "-fP", "--show", self.img).stdout.strip()
        self.loops.append(self.loop)
        if shutil.which("udevadm"):
            sh("udevadm", "settle", check=False)
        # the partition nodes must be there before anything writes to them (or a write makes a plain file)
        base = os.path.basename(self.loop)
        for _ in range(100):
            parts = [p for p in os.listdir("/sys/class/block") if p.startswith(base + "p")]
            if parts and all(os.path.exists(f"/dev/{p}") and stat.S_ISBLK(os.stat(f"/dev/{p}").st_mode) for p in parts):
                break
            time.sleep(0.1)
        else:
            self.fail("no partition nodes for " + self.loop)

    def detach(self):
        for m in reversed(self.mounts):
            sh("umount", m, check=False)
        self.mounts = []
        sh("losetup", "-d", self.loop)
        self.loops.remove(self.loop)

    def mount(self, dev, where, mode):
        os.makedirs(where, exist_ok=True)
        sh("mount", "-t", "ext4", "-o", mode, dev, where)
        self.mounts.append(where)

    def put(self, dev, data):
        write_at(dev, 0, data)

    def write_plan(self, extra=None):
        v = dict(self.plan)
        v.update({f"{k}_DEV": d for k, d in self.dev.items()})
        v.update(DISK=self.loop, DATA_SRC=self.data, BOOT_IMAGE_LEN=len(self.boot), BOOT_IMAGE_MD5=md5(self.boot),
                 OLD_HEAD_MD5=md5(read_at(self.img, 0, 34)), NEW_HEAD_MD5=md5(self.new_head),
                 NEW_TAIL_MD5=md5(self.new_tail))
        v.update(extra or {})
        Path(self.work, "plan.env").write_text("".join(f"{k}={val}\n" for k, val in v.items()))

    def run_step(self, step):
        shell, env = "sh", None
        if BUSYBOX_DIR:
            shell = os.path.join(BUSYBOX_DIR, "sh")
            env = dict(os.environ, PATH=BUSYBOX_DIR + os.pathsep + os.environ["PATH"])
        r = sh(shell, os.path.join(self.work, "repartition_panel.sh"), step, self.work, check=False, timeout=900,
               env=env)
        status = Path(self.work, f"{step}.status").read_text().strip()
        return r.returncode, status, r.stdout + r.stderr

    def disk_state(self):
        return md5(read_at(self.img, 0, 34)), md5(read_at(self.img, DISK - 33, 33))

    def test_prepare_switch_and_the_next_start(self):
        code, status, out = self.run_step("prepare")
        self.assertEqual((code, status), (0, "ok"), out)
        self.assertIn("read back from the eMMC: e2fsck -fn clean, every name and md5 equal", out)
        self.assertIn("unchanged: both copies of the table", out)
        # the pieces are where the new table will have them
        self.assertEqual(read_at(self.img, 1359872, 512), self.keypart)
        self.assertEqual(read_at(self.img, 1360384, 512), self.stsn)
        self.assertEqual(read_at(self.img, 73728, len(self.boot) // S), self.boot)
        # the old ones are untouched, and so is the table
        self.assertEqual(read_at(self.img, 5882880, 512), self.keypart)
        self.assertEqual(read_at(self.img, 0, 34), Path(self.work, "old-head.bin").read_bytes())

        code, status, out = self.run_step("switch")
        self.assertEqual((code, status), (0, "ok"), out)
        self.assertEqual(self.disk_state(), (md5(self.new_head), md5(self.new_tail)))
        problems, _ = gl.verify(gl.Disk(DISK, read_at(self.img, 0, 34), read_at(self.img, DISK - 33, 33)), "panelos")
        self.assertEqual(problems, [])
        # a second run finds everything done and changes nothing
        code, status, out = self.run_step("switch")
        self.assertEqual((code, status), (0, "ok"), out)
        self.assertIn("primary header new, primary entries new, backup new", out)

        # the next start: a fresh partition scan
        self.detach()
        self.attach()
        parts = sorted((p for p in os.listdir("/sys/class/block") if p.startswith(os.path.basename(self.loop) + "p")),
                       key=lambda p: int(p.rsplit("p", 1)[1]))
        self.assertEqual(len(parts), 12)
        got = []
        for p in parts:
            name = [x.split("=", 1)[1] for x in Path(f"/sys/class/block/{p}/uevent").read_text().split()
                    if x.startswith("PARTNAME=")][0]
            start = int(Path(f"/sys/class/block/{p}/start").read_text())
            size = int(Path(f"/sys/class/block/{p}/size").read_text())
            got.append((name, start, start + size - 1))
        self.assertEqual(got, gl.layout_rows(gl.PANELOS, DISK - 34))
        data = f"{self.loop}p12"
        self.assertIn('LABEL="panelos-data"', sh("blkid", data).stdout)
        self.assertEqual(read_at(f"{self.loop}p5", 0, len(self.boot) // S), self.boot)
        self.assertEqual(read_at(f"{self.loop}p10", 0, 512), self.keypart)
        self.assertEqual(read_at(f"{self.loop}p11", 0, 512), self.stsn)
        if shutil.which("e2fsck"):
            sh("e2fsck", "-p", data)
        new =os.path.join(self.tmp, "new")
        self.mount(data, new, "rw,noatime")
        for name, content in self.files.items():
            self.assertEqual(Path(new, name).read_bytes(), content, name)
        self.assertEqual(os.readlink(os.path.join(new, "link")), "panelos-ui.squashfs")
        # grown online over the old Android area
        before = int(sh("dumpe2fs", "-h", data).stdout.split("Block count:")[1].split()[0])
        self.assertEqual(before, self.plan["PREP_DATA_BLOCKS"])
        sh("resize2fs", data)
        after = int(sh("dumpe2fs", "-h", data).stdout.split("Block count:")[1].split()[0])
        self.assertGreater(after, before)
        self.assertLessEqual(after, (DISK - 34 - 1361920 + 1) // 8)
        self.assertGreater(after, (DISK - 34 - 1361920 + 1) // 8 - 32768)  # less than one block group short
        for name, content in self.files.items():
            self.assertEqual(Path(new, name).read_bytes(), content, name)

    def test_switch_goes_on_from_a_half_done_run(self):
        code, status, out = self.run_step("prepare")
        self.assertEqual(status, "ok", out)
        # the backup and the primary entries written, the header not (a run that stopped there)
        write_at(self.img, (DISK - 33) * S, self.new_tail)
        write_at(self.img, 2 * S, self.new_head[2 * S:34 * S])
        code, status, out = self.run_step("switch")
        self.assertEqual((code, status), (0, "ok"), out)
        self.assertIn("primary header old, primary entries new, backup new", out)
        self.assertEqual(self.disk_state(), (md5(self.new_head), md5(self.new_tail)))

    def test_switch_finishes_a_write_cut_short_in_the_entries(self):
        # a power cut during the entries write: the new backup is complete, the entries are half new
        write_at(self.img, (DISK - 33) * S, self.new_tail)
        write_at(self.img, 2 * S, self.new_head[2 * S:2 * S + 3 * S + 256])
        code, status, out = self.run_step("switch")
        self.assertEqual((code, status), (0, "ok"), out)
        self.assertIn("primary header old, primary entries other, backup new", out)
        self.assertEqual(self.disk_state(), (md5(self.new_head), md5(self.new_tail)))

    def test_switch_takes_a_header_the_idbloader_rewrote(self):
        # a primary rewritten from the backup, but not byte for byte the planned one
        write_at(self.img, (DISK - 33) * S, self.new_tail)
        write_at(self.img, 2 * S, self.new_head[2 * S:34 * S])
        hdr = bytearray(self.new_head[S:2 * S])
        hdr[200] = 1
        write_at(self.img, S, bytes(hdr))
        code, status, out = self.run_step("switch")
        self.assertEqual((code, status), (0, "ok"), out)
        self.assertIn("primary header other, primary entries new, backup new", out)
        self.assertEqual(self.disk_state(), (md5(self.new_head), md5(self.new_tail)))

    def test_switch_refuses_to_rewrite_the_backup_without_a_valid_primary(self):
        # old header with new entries (the primary is not valid) and a backup that is not the new one
        write_at(self.img, 2 * S, self.new_head[2 * S:34 * S])
        before = self.disk_state()
        code, status, out = self.run_step("switch")
        self.assertNotEqual(code, 0)
        self.assertIn("not a valid table", status)
        self.assertEqual(self.disk_state(), before)

    def test_switch_refuses_an_unknown_primary_and_writes_nothing(self):
        raw = bytearray(read_at(self.img, 2, 1))
        raw[100] ^= 0xFF
        write_at(self.img, 2 * S, bytes(raw))
        before = self.disk_state()
        code, status, out = self.run_step("switch")
        self.assertNotEqual(code, 0)
        self.assertIn("not a valid table", status)
        self.assertEqual(self.disk_state(), before)

    def test_prepare_refuses_writable_data(self):
        sh("mount", "-o", "remount,rw", self.data)
        before = md5(read_at(self.img, 73728, 2048))
        code, status, out = self.run_step("prepare")
        self.assertNotEqual(code, 0)
        self.assertIn("not mounted read-only", status)
        self.assertEqual(md5(read_at(self.img, 73728, 2048)), before)

    def test_prepare_refuses_a_bad_plan_line(self):
        with open(os.path.join(self.work, "plan.env"), "a") as f:
            f.write("X=$(reboot)\n")
        code, status, _ = self.run_step("prepare")
        self.assertNotEqual(code, 0)
        self.assertIn("not NAME=value", status)

    def test_prepare_refuses_a_partition_that_moved(self):
        self.write_plan({"OLD_SYSTEM_START": self.plan["OLD_SYSTEM_START"] + 2048})
        code, status, _ = self.run_step("prepare")
        self.assertNotEqual(code, 0)
        self.assertIn("is not at", status)


if __name__ == "__main__":
    unittest.main()
