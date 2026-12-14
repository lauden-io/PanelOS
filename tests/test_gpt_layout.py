"""The GPT tool behind the PanelOS partition table of 0.1.0 (tools/gpt_layout.py).

Runs with the standard library only: python3 -m unittest discover -s tests

Every table here is synthetic: the stock LBAs of docs/devices/nspanel-pro-86/hardware.md with made-up GUIDs. The tests cover the stock
check (it refuses any other table), the new table (LBAs, entries copied byte for byte, headers and CRCs, both
copies), the stock U-Boot's rules (the name lookup stops at the first empty entry, a backup header with a wrong
my_lba is rejected), and a power cut at every point of the switch's write order.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import itertools
import os
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("gpt_layout", ROOT / "tools" / "gpt_layout.py")
gl = importlib.util.module_from_spec(_spec)
sys.modules["gpt_layout"] = gl
_spec.loader.exec_module(gl)

DISK = 15269888  # the documented eMMC size; the tool never assumes it
S = 512

# The new table, written out here on its own (not taken from the tool): name, first, last.
EXPECTED_NEW = [
    ("uboot", 16384, 24575),
    ("trust", 24576, 32767),
    ("misc", 32768, 40959),
    ("resource", 40960, 73727),
    ("boot", 73728, 204799),
    ("recovery", 204800, 335871),
    ("backup", 335872, 565247),
    ("security", 565248, 573439),
    ("cache", 573440, 1359871),
    ("keypart", 1359872, 1360383),
    ("STSN", 1360384, 1360895),
    ("userdata", 1361920, 15269854),
]


def stock(disk=DISK, backup="valid"):
    return gl.fixture(disk, backup)


def new_images(head, tail=None, disk=DISK):
    d = gl.Disk(disk, head, tail)
    t, problems = gl.check_stock(d)
    assert not problems, problems
    return gl.make_images(d, gl.derive_panelos(t), t.header)


def entries_of(head):
    return gl.parse_entries(head[2 * S:34 * S])


def with_entries(head, mutate, disk=DISK):
    """The head with its entry array changed by mutate(list of 128 bytearrays) and valid CRCs again."""
    arr = [bytearray(head[2 * S + i * 128:2 * S + (i + 1) * 128]) for i in range(128)]
    mutate(arr)
    array = b"".join(bytes(e) for e in arr)
    hdr = bytearray(head[S:2 * S])
    struct.pack_into("<I", hdr, 88, zlib.crc32(array))
    struct.pack_into("<I", hdr, 16, 0)
    struct.pack_into("<I", hdr, 16, zlib.crc32(bytes(hdr[:92])))
    return head[:S] + bytes(hdr) + array + head[34 * S:]


def set_lbas(e: bytearray, first, last):
    struct.pack_into("<QQ", e, 32, first, last)


def set_name(e: bytearray, name):
    e[56:128] = bytes(72)
    enc = name.encode("utf-16le")
    e[56:56 + len(enc)] = enc


def tail_disk(head, tail, disk=DISK):
    return gl.Disk(disk, head, tail)


class StockCheck(unittest.TestCase):
    def test_synthetic_stock_table_passes(self):
        for disk in (DISK, 30535680):
            head, tail = stock(disk)
            t, problems = gl.check_stock(gl.Disk(disk, head))
            self.assertEqual(problems, [], disk)
            self.assertEqual(len([e for e in t.entries if not gl.is_empty(e)]), 20)

    def test_disk_size_comes_from_the_caller(self):
        head, _ = stock(DISK)
        _, problems = gl.check_stock(gl.Disk(DISK + 2048, head))
        self.assertTrue(any("alternate LBA" in p for p in problems), problems)
        self.assertTrue(any("last usable" in p for p in problems), problems)

    def assertRefused(self, head, words):
        _, problems = gl.check_stock(gl.Disk(DISK, head))
        self.assertTrue(problems, "accepted")
        self.assertTrue(any(words in p for p in problems), problems)

    def test_a_moved_partition_is_refused(self):
        def m(arr):
            set_lbas(arr[5], 139264 + 2048, 204799)  # boot
        self.assertRefused(with_entries(stock()[0], m), "not the stock table")

    def test_a_renamed_partition_is_refused(self):
        self.assertRefused(with_entries(stock()[0], lambda arr: set_name(arr[4], "kernel2")), "not the stock table")

    def test_an_extra_entry_is_refused(self):
        def m(arr):
            arr[20][:] = arr[19]
            arr[20][16] ^= 0xFF  # its own unique GUID
            set_name(arr[20], "extra")
        self.assertRefused(with_entries(stock()[0], m), "not the stock table")

    def test_a_missing_entry_is_refused(self):
        def m(arr):
            arr[19][:] = bytes(128)  # userdata
        self.assertRefused(with_entries(stock()[0], m), "not the stock table")

    def test_swapped_entries_are_refused(self):
        def m(arr):
            arr[0][:], arr[1][:] = bytes(arr[1]), bytes(arr[0])
        self.assertRefused(with_entries(stock()[0], m), "not the stock table")

    def test_userdata_short_of_the_end_is_refused(self):
        def m(arr):
            set_lbas(arr[19], 7981056, 15269854 - 2048)
        self.assertRefused(with_entries(stock()[0], m), "not the stock table")

    def test_a_wrong_header_crc_is_refused(self):
        head = bytearray(stock()[0])
        head[S + 16] ^= 1
        self.assertRefused(bytes(head), "header CRC")

    def test_a_wrong_entries_crc_is_refused(self):
        head = bytearray(stock()[0])
        head[2 * S + 60] ^= 1  # a byte of the first name
        self.assertRefused(bytes(head), "entries CRC")

    def test_the_panelos_table_is_not_stock(self):
        new_head, _ = new_images(stock()[0])
        self.assertRefused(new_head, "not the stock table")

    def test_a_short_head_file_is_an_error(self):
        with self.assertRaises(gl.GptError):
            gl.Disk(DISK, stock()[0][:33 * S])


class NewTable(unittest.TestCase):
    def setUp(self):
        self.head, self.tail = stock(backup="garbled")
        self.new_head, self.new_tail = new_images(self.head)

    def test_the_layout_is_the_planned_one(self):
        got = [(e.name, e.first, e.last) for e in entries_of(self.new_head) if not gl.is_empty(e)]
        self.assertEqual(got, EXPECTED_NEW)
        self.assertEqual(EXPECTED_NEW[4][2] - EXPECTED_NEW[4][1] + 1, 64 * 2048)  # boot: 64 MiB

    def test_unchanged_partitions_keep_their_lbas(self):
        old = {e.name: (e.first, e.last) for e in entries_of(self.head) if not gl.is_empty(e)}
        new = {e.name: (e.first, e.last) for e in entries_of(self.new_head) if not gl.is_empty(e)}
        for name in ("uboot", "trust", "misc", "resource", "recovery", "backup", "security", "cache"):
            self.assertEqual(new[name], old[name], name)
        self.assertEqual(new["boot"], (old["kernel"][0], old["boot"][1]))

    def test_entries_are_copied_byte_for_byte_but_the_lbas(self):
        old = {e.name: e.raw for e in entries_of(self.head) if not gl.is_empty(e)}
        for e in entries_of(self.new_head):
            if gl.is_empty(e):
                self.assertEqual(e.raw, bytes(128))
                continue
            self.assertEqual(e.raw[:32], old[e.name][:32], e.name)
            self.assertEqual(e.raw[48:], old[e.name][48:], e.name)

    def test_entries_are_contiguous_from_one(self):
        used = [e.index for e in entries_of(self.new_head) if not gl.is_empty(e)]
        self.assertEqual(used, list(range(1, 13)))

    def test_lba0_is_copied_unchanged_and_sizes(self):
        self.assertEqual(self.new_head[:S], self.head[:S])
        self.assertEqual(len(self.new_head), 34 * S)
        self.assertEqual(len(self.new_tail), 33 * S)

    def test_headers_and_crcs(self):
        array = self.new_head[2 * S:34 * S]
        self.assertEqual(self.new_tail[:32 * S], array)
        crc = zlib.crc32(array)
        for sector, my, alt, pe in ((self.new_head[S:2 * S], 1, DISK - 1, 2),
                                    (self.new_tail[32 * S:], DISK - 1, 1, DISK - 33)):
            sig, rev, hsize, hcrc, res, f_my, f_alt, fu, lu = struct.unpack_from("<8sIIIIQQQQ", sector)
            f_pe, n, esz, pcrc = struct.unpack_from("<QIII", sector, 72)
            self.assertEqual((sig, rev, hsize, res), (b"EFI PART", 0x10000, 92, 0))
            self.assertEqual((f_my, f_alt, fu, lu, f_pe), (my, alt, 34, DISK - 34, pe))
            self.assertEqual((n, esz, pcrc), (128, 128, crc))
            h = bytearray(sector[:92])
            h[16:20] = bytes(4)
            self.assertEqual(hcrc, zlib.crc32(bytes(h)))
            self.assertEqual(sector[56:72], self.head[S + 56:S + 72])  # disk GUID kept
            self.assertFalse(any(sector[92:]))

    def test_both_copies_verify_for_uboot_and_the_kernel(self):
        problems, notes = gl.verify(tail_disk(self.new_head, self.new_tail), "panelos")
        self.assertEqual(problems, [])
        self.assertEqual(len(notes), 2)

    def test_uboot_finds_every_needed_name_in_both_copies(self):
        d = tail_disk(self.new_head, self.new_tail)
        expected = {n: (i, f, l - f + 1) for i, (n, f, l) in enumerate(EXPECTED_NEW, 1)}
        for lba in (1, DISK - 1):
            t, why = gl.uboot_read_gpt(d, lba)
            self.assertIsNotNone(t, why)
            for name in gl.NEEDED:
                self.assertEqual(gl.uboot_lookup(t, name), expected[name], name)
            self.assertIsNone(gl.uboot_lookup(t, "kernel"))

    def test_a_bigger_disk_gets_a_bigger_userdata(self):
        disk = 30535680
        h, _ = stock(disk)
        nh, nt = new_images(h, disk=disk)
        last = [e for e in entries_of(nh) if not gl.is_empty(e)][-1]
        self.assertEqual((last.name, last.first, last.last), ("userdata", 1361920, disk - 34))
        self.assertEqual(gl.verify(gl.Disk(disk, nh, nt), "panelos")[0], [])

    def test_plan_variables(self):
        t, _ = gl.check_stock(gl.Disk(DISK, self.head))
        v = gl.plan_vars(t, DISK)
        self.assertEqual(v["NEW_BOOT_START"], 73728)
        self.assertEqual(v["NEW_BOOT_SECTORS"], 131072)
        self.assertEqual(v["OLD_KERNEL_START"], 73728)
        self.assertEqual(v["OLD_BOOT_SECTORS"], 65536)
        self.assertEqual((v["NEW_KEYPART_START"], v["NEW_STSN_START"]), (1359872, 1360384))
        self.assertEqual(v["OLD_SYSTEM_START"], 1359872)
        self.assertEqual(v["NEW_USERDATA_START"], 1361920)
        self.assertEqual(v["NEW_USERDATA_SECTORS"], DISK - 34 - 1361920 + 1)
        # the file system made before the switch stays in front of the old keypart
        self.assertEqual(v["PREP_DATA_BLOCKS"], (5882880 - 1361920) // 8)
        self.assertLessEqual(1361920 + v["PREP_DATA_SECTORS"], v["OLD_KEYPART_START"])


class UbootRules(unittest.TestCase):
    def setUp(self):
        self.head, self.tail = stock()
        self.new_head, self.new_tail = new_images(self.head)

    def test_the_name_lookup_stops_at_the_first_empty_entry(self):
        def hole(arr):
            arr[4][:] = bytes(128)  # boot, entry 5
        h = with_entries(self.new_head, hole)
        t, why = gl.uboot_read_gpt(gl.Disk(DISK, h), 1)
        self.assertIsNotNone(t, why)
        self.assertIsNotNone(gl.uboot_lookup(t, "resource"))
        self.assertIsNone(gl.uboot_lookup(t, "recovery"))  # entry 6, behind the hole
        problems = gl.table_problems(t, DISK, "primary")
        self.assertTrue(any("not contiguous" in p for p in problems), problems)
        self.assertTrue(any("does not find 'recovery'" in p for p in problems), problems)

    def test_a_backup_header_with_nonsense_lbas_is_rejected(self):
        head, tail = stock(backup="garbled")
        d = tail_disk(head, tail)
        t, why = gl.uboot_read_gpt(d, DISK - 1)
        self.assertIsNone(t)
        self.assertIn("my_lba", why)
        problems, _ = gl.verify(d, "stock")
        self.assertTrue(any("backup GPT not valid" in p for p in problems), problems)
        self.assertEqual(gl.uboot_boot(d)[1], "primary")

    def test_a_damaged_primary_falls_back_to_the_backup(self):
        h = bytearray(self.new_head)
        h[S + 30] ^= 0x40
        t, where = gl.uboot_boot(tail_disk(bytes(h), self.new_tail))
        self.assertTrue(where.startswith("backup"), where)
        self.assertEqual(gl.uboot_lookup(t, "boot"), (5, 73728, 131072))

    def test_uboot_reads_names_by_their_low_bytes(self):
        def m(arr):
            set_name(arr[2], "miœc")  # a unit with a high byte
        t, _ = gl.uboot_read_gpt(gl.Disk(DISK, with_entries(self.new_head, m)), 1)
        self.assertEqual(gl.uboot_name(t.entries[2].raw), "miSc")
        self.assertIsNone(gl.uboot_lookup(t, "misc"))

    def test_overlap_and_the_reserved_area_are_found(self):
        def overlap(arr):
            set_lbas(arr[9], 1359000, 1360383)  # keypart into cache
        t, _ = gl.uboot_read_gpt(gl.Disk(DISK, with_entries(self.new_head, overlap)), 1)
        self.assertTrue(any("overlap" in p for p in gl.table_problems(t, DISK, "primary")))

        def reserved(arr):
            set_lbas(arr[0], 7168, 24575)  # uboot over the vendor storage
        t, _ = gl.uboot_read_gpt(gl.Disk(DISK, with_entries(self.new_head, reserved)), 1)
        problems = gl.table_problems(t, DISK, "primary")
        self.assertTrue(any("vendor storage" in p for p in problems), problems)
        self.assertTrue(any("miniloader" in p for p in problems), problems)

    def test_usable_range_beyond_the_disk_is_rejected(self):
        # the same table read as if the disk were smaller than its last usable LBA
        t, why = gl.uboot_read_gpt(gl.Disk(DISK - 2000000, self.new_head), 1)
        self.assertIsNone(t)
        self.assertIn("usable", why)


class PowerCut(unittest.TestCase):
    """The switch writes the backup (33 sectors), then the primary entries (LBA 2..33), then the primary header
    (LBA 1), each with fsync. Whatever part reached the eMMC, a valid table must be found that has the
    unchanged uboot, trust, misc, recovery and cache, and it must be exactly the old or the new table."""

    FIXED = {"uboot": 16384, "trust": 24576, "misc": 32768, "recovery": 204800, "cache": 573440}

    def setUp(self):
        self.head, self.tail = stock(backup="garbled")
        self.new_head, self.new_tail = new_images(self.head)

    def state(self, primary, backup):
        return gl.Disk(DISK, primary, backup)

    def assertBoots(self, d, label):
        t, where = gl.uboot_boot(d)
        self.assertIsNotNone(t, f"{label}: {where}")
        for name, lba in self.FIXED.items():
            hit = gl.uboot_lookup(t, name)
            self.assertIsNotNone(hit, f"{label}: {name}")
            self.assertEqual(hit[1], lba, f"{label}: {name}")
        got = [(e.name, e.first, e.last) for e in t.entries if not gl.is_empty(e)]
        old = [(e.name, e.first, e.last) for e in entries_of(self.head) if not gl.is_empty(e)]
        self.assertIn(got, (old, EXPECTED_NEW), label)
        # the kernel with "gpt" on its command line ends up with the same table as U-Boot
        k, kwhere = gl.kernel_boot(d, force_gpt=True)
        self.assertIsNotNone(k, f"{label}: kernel: {kwhere}")
        self.assertEqual(k.array, t.array, label)
        return where

    def way_back(self, old_tail):
        """From the new table back to the stock one in the switch's order; yields each state's U-Boot result."""
        writes = [("tail", i) for i in range(33)] + [("head", i) for i in range(2, 34)] + [("head", 1)]
        for k in range(len(writes) + 1):
            head = bytearray(self.new_head)
            tail = bytearray(self.new_tail)
            for region, i in writes[:k]:
                src, dst = (self.head, head) if region == "head" else (old_tail, tail)
                dst[i * S:(i + 1) * S] = src[i * S:(i + 1) * S]
            yield k, self.state(bytes(head), bytes(tail))

    def test_the_way_back_needs_a_valid_backup_of_the_stock_table(self):
        d = gl.Disk(DISK, self.head)
        stock_t, _ = gl.check_stock(d)
        valid_tail = gl.stock_tail(d, stock_t)
        self.assertEqual(gl.verify(gl.Disk(DISK, self.head, valid_tail), "stock")[0], [])
        for k, state in self.way_back(valid_tail):
            self.assertBoots(state, f"way back, {k} sectors")
        # with the stock backup as it was found there is a moment with no valid table at all
        gaps = [k for k, state in self.way_back(self.tail) if gl.uboot_boot(state)[0] is None]
        self.assertTrue(gaps)

    def test_the_kernel_needs_the_gpt_parameter_for_the_backup(self):
        # new backup written, new entries written, header not yet: the primary's CRC no longer matches
        head = bytearray(self.new_head)
        head[S:2 * S] = self.head[S:2 * S]
        d = self.state(bytes(head), self.new_tail)
        self.assertTrue(gl.uboot_boot(d)[1].startswith("backup"))
        t, why = gl.kernel_boot(d, force_gpt=False)
        self.assertIsNone(t)
        self.assertIn("no partitions", why)
        t, why = gl.kernel_boot(d, force_gpt=True)
        self.assertEqual(why, "backup")
        # with a valid primary both read the primary, with or without the parameter
        for force in (False, True):
            self.assertEqual(gl.kernel_boot(self.state(self.new_head, self.new_tail), force)[1], "primary")

    def test_every_prefix_of_the_write_order(self):
        writes = []  # (region, sector index in the region file)
        writes += [("tail", i) for i in range(33)]
        writes += [("head", i) for i in range(2, 34)]
        writes += [("head", 1)]
        for k in range(len(writes) + 1):
            head = bytearray(self.head[:34 * S])
            tail = bytearray(self.tail)
            for region, i in writes[:k]:
                src, dst = (self.new_head, head) if region == "head" else (self.new_tail, tail)
                dst[i * S:(i + 1) * S] = src[i * S:(i + 1) * S]
            self.assertBoots(self.state(bytes(head), bytes(tail)), f"after {k} sectors")

    def test_torn_sectors(self):
        # a sector half written (the new first half, the old second half) at every point
        writes = [("tail", i) for i in range(33)] + [("head", i) for i in range(2, 34)] + [("head", 1)]
        for k, (region, i) in enumerate(writes):
            head = bytearray(self.head[:34 * S])
            tail = bytearray(self.tail)
            for r, j in writes[:k]:
                src, dst = (self.new_head, head) if r == "head" else (self.new_tail, tail)
                dst[j * S:(j + 1) * S] = src[j * S:(j + 1) * S]
            src, dst = (self.new_head, head) if region == "head" else (self.new_tail, tail)
            dst[i * S:i * S + 256] = src[i * S:i * S + 256]
            self.assertBoots(self.state(bytes(head), bytes(tail)), f"torn sector {k}")

    def test_any_order_inside_one_region(self):
        # the eMMC may have stored any subset of one region's sectors when the power went
        diff_tail = [i for i in range(33) if self.tail[i * S:(i + 1) * S] != self.new_tail[i * S:(i + 1) * S]]
        diff_ent = [i for i in range(2, 34) if self.head[i * S:(i + 1) * S] != self.new_head[i * S:(i + 1) * S]]
        self.assertLessEqual(len(diff_tail), 8)
        self.assertLessEqual(len(diff_ent), 8)
        for n in range(len(diff_tail) + 1):
            for subset in itertools.combinations(diff_tail, n):
                tail = bytearray(self.tail)
                for i in subset:
                    tail[i * S:(i + 1) * S] = self.new_tail[i * S:(i + 1) * S]
                self.assertEqual(self.assertBoots(self.state(self.head[:34 * S], bytes(tail)), f"tail {subset}"),
                                 "primary")
        for n in range(len(diff_ent) + 1):
            for subset in itertools.combinations(diff_ent, n):
                head = bytearray(self.head[:34 * S])
                for i in subset:
                    head[i * S:(i + 1) * S] = self.new_head[i * S:(i + 1) * S]
                self.assertBoots(self.state(bytes(head), self.new_tail), f"entries {subset}")


class CommandLine(unittest.TestCase):
    def run_tool(self, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = gl.main(list(args))
        return code, out.getvalue()

    def test_fixture_check_make_verify_plan(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = lambda name: os.path.join(tmp, name)  # noqa: E731
            ds = f"--disk-sectors={DISK}"
            self.assertEqual(self.run_tool("fixture", p("head"), p("tail"), ds, "--backup=garbled")[0], 0)
            self.assertEqual(self.run_tool("check-stock", p("head"), ds)[0], 0)
            code, out = self.run_tool("verify", p("head"), p("tail"), ds, "--expect=stock")
            self.assertEqual(code, 1)
            self.assertIn("my_lba", out)
            self.assertEqual(self.run_tool("make", p("head"), p("nh"), p("nt"), ds)[0], 0)
            self.assertEqual(self.run_tool("verify", p("nh"), p("nt"), ds, "--expect=panelos")[0], 0)
            self.assertEqual(self.run_tool("verify", p("nh"), p("nt"), ds, "--expect=stock")[0], 1)
            self.assertEqual(self.run_tool("check-stock", p("nh"), ds)[0], 1)
            code, out = self.run_tool("plan", p("head"), ds, "--sh")
            self.assertEqual(code, 0)
            v = dict(line.split("=") for line in out.split())
            self.assertEqual(v["NEW_USERDATA_START"], "1361920")
            self.assertEqual(v["DISK_SECTORS"], str(DISK))
            code, out = self.run_tool("plan", p("head"), ds)
            self.assertIn("dropped: kernel system metadata vendor oem frp smatek stback", out)
            code, out = self.run_tool("show", p("nh"), p("nt"), ds)
            self.assertEqual(code, 0)
            self.assertIn("userdata", out)
            # one copy at a time: the stock primary with the new backup (a switch that wrote only the backup)
            self.assertEqual(self.run_tool("verify", p("head"), p("nt"), ds, "--expect=panelos", "--copy=backup")[0], 0)
            self.assertEqual(self.run_tool("verify", p("head"), p("nt"), ds, "--expect=panelos", "--copy=primary")[0], 1)
            self.assertEqual(self.run_tool("verify", p("head"), p("nt"), ds, "--expect=panelos")[0], 1)
            # the disk GUID: the same in the stock and the new table, from the backup when the primary is damaged
            code, guid = self.run_tool("disk-id", p("head"), p("tail"), ds)
            self.assertEqual(code, 0)
            self.assertEqual(self.run_tool("disk-id", p("nh"), p("nt"), ds)[1], guid)
            bad = bytearray(open(p("nh"), "rb").read())
            bad[S + 20] ^= 1
            with open(p("bad"), "wb") as f:
                f.write(bytes(bad))
            self.assertEqual(self.run_tool("disk-id", p("bad"), p("nt"), ds)[1], guid)
            self.assertEqual(self.run_tool("disk-id", p("bad"), p("tail"), ds)[0], 1)  # garbled backup: none valid
            # make refuses a table that is not the stock one
            self.assertEqual(self.run_tool("make", p("nh"), p("x"), p("y"), ds)[0], 1)
            self.assertFalse(os.path.exists(p("x")))
            # wrong file sizes
            with open(p("short"), "wb") as f:
                f.write(bytes(33 * S))
            self.assertEqual(self.run_tool("check-stock", p("short"), ds)[0], 2)
            self.assertEqual(self.run_tool("verify", p("nh"), p("head"), ds)[0], 2)  # 34 sectors, not 33


if __name__ == "__main__":
    unittest.main()
