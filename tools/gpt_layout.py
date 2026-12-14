#!/usr/bin/env python3
"""The GPT of the NSPanel Pro 86 eMMC: the stock table and the PanelOS table (0.1.0).

Works on files only, never on a device: tools/repartition.sh reads the sectors from the panel and
writes what this tool made. Standard library only.

Files:
  head   the first 34 sectors (LBA 0..33: protective MBR, primary header, entries); longer files
         (e.g. sectors 0..16383) are fine, only the first 34 sectors are used
  tail   the last 33 sectors of the disk (backup entries, then the backup header at the last LBA)

  gpt_layout.py show        <head> [<tail>] --disk-sectors N
  gpt_layout.py check-stock <head> --disk-sectors N
        exit 0 only when the primary GPT is exactly the stock 20-entry table
  gpt_layout.py plan        <head> --disk-sectors N [--sh]
        the PanelOS table this stock table becomes (--sh: as shell variables for repartition.sh)
  gpt_layout.py make        <head> <new-head> <new-tail> --disk-sectors N
        writes the PanelOS table: new-head = LBA 0..33 (LBA 0 copied unchanged), new-tail = the last
        33 sectors; both with correct CRCs
  gpt_layout.py stock-tail  <head> <tail-out> --disk-sectors N
        a valid backup GPT for the stock table in <head> (the stock one is not valid): the way back to
        the stock table writes it before the primary, in the same order as the switch
  gpt_layout.py rows        <head> --disk-sectors N
        "index name first sectors" of each entry of the primary GPT, the way the running kernel lists them in
        /sys/class/block/mmcblk0p*
  gpt_layout.py verify      <head> <tail> --disk-sectors N [--expect stock|panelos] [--copy primary|backup]
        checks both copies (or only one) the way the stock U-Boot reads them (header, CRCs, my_lba, the name
        lookup that stops at the first empty entry) plus the kernel's and this layout's own rules
  gpt_layout.py disk-id     <head> <tail> --disk-sectors N
        the disk GUID of the valid primary GPT, else of the valid backup (the same in the stock and the new
        table): tools/repartition.sh ties its folder to the disk with it
  gpt_layout.py fixture     <head> <tail> --disk-sectors N [--backup valid|garbled]
        a synthetic stock table for tests (made-up GUIDs; garbled = a backup header like the one
        found on a panel: valid CRC, nonsense LBAs)

The disk size always comes from the caller (/sys/class/block/mmcblk0/size on the panel).
"""

from __future__ import annotations

import argparse
import struct
import sys
import uuid
import zlib
from dataclasses import dataclass

SECTOR = 512
SIGNATURE = b"EFI PART"
REVISION = 0x00010000
HEADER_SIZE = 92
ENTRY_COUNT = 128
ENTRY_SIZE = 128
ENTRIES_SECTORS = ENTRY_COUNT * ENTRY_SIZE // SECTOR  # 32
FIRST_USABLE = 2 + ENTRIES_SECTORS  # 34
HEAD_SECTORS = 2 + ENTRIES_SECTORS  # LBA 0..33
TAIL_SECTORS = ENTRIES_SECTORS + 1  # the last 33 LBAs
# LBA 0..16383 hold the GPT, the idbloader (LBA 64 on) and the Rockchip vendor storage (LBA 7168..7679):
# no partition may start there.
RESERVED_END = 16384
ALIGN = 2048  # 1 MiB
# U-Boot's part_get_info_by_name asks the EFI driver for entries 1 .. max_entries - 1 and stops at the
# first one it cannot get (an entry with an empty type GUID).
UBOOT_MAX_ENTRIES = 128

# Stock firmware 3.0.0 (docs/devices/nspanel-pro-86/hardware.md): name, first LBA, sectors (None: to the last usable LBA).
STOCK = (
    ("uboot", 16384, 8192),
    ("trust", 24576, 8192),
    ("misc", 32768, 8192),
    ("resource", 40960, 32768),
    ("kernel", 73728, 65536),
    ("boot", 139264, 65536),
    ("recovery", 204800, 131072),
    ("backup", 335872, 229376),
    ("security", 565248, 8192),
    ("cache", 573440, 786432),
    ("system", 1359872, 3145728),
    ("metadata", 4505600, 32768),
    ("vendor", 4538368, 786432),
    ("oem", 5324800, 524288),
    ("frp", 5849088, 1024),
    ("smatek", 5850112, 32768),
    ("keypart", 5882880, 512),
    ("STSN", 5883392, 512),
    ("stback", 5883904, 2097152),
    ("userdata", 7981056, None),
)

# The PanelOS table (0.1.0): boot grows backwards over the unused kernel partition to 64 MiB;
# uboot, trust, misc, resource, recovery, backup, security and cache stay where they are; keypart and
# STSN move behind cache; one userdata partition runs over the old Android area to the end.
PANELOS = (
    ("uboot", 16384, 8192),
    ("trust", 24576, 8192),
    ("misc", 32768, 8192),
    ("resource", 40960, 32768),
    ("boot", 73728, 131072),
    ("recovery", 204800, 131072),
    ("backup", 335872, 229376),
    ("security", 565248, 8192),
    ("cache", 573440, 786432),
    ("keypart", 1359872, 512),
    ("STSN", 1360384, 512),
    ("userdata", 1361920, None),
)

# Looked up by name: the miniloader uboot and trust, the stock U-Boot the others; cache is /mnt/persist.
NEEDED = ("uboot", "trust", "misc", "resource", "boot", "recovery", "security", "keypart", "STSN", "cache",
          "userdata")


class GptError(Exception):
    """Input that cannot be read as asked (wrong file size, missing sectors)."""


@dataclass
class Entry:
    index: int  # 1-based
    raw: bytes
    type_guid: bytes
    unique_guid: bytes
    first: int
    last: int
    attrs: int
    name: str  # as the kernel reads it (UTF-16LE up to the first NUL)

    @property
    def size(self) -> int:
        return self.last - self.first + 1


@dataclass
class Header:
    lba: int  # where it was read
    raw: bytes  # the whole sector
    signature: bytes
    revision: int
    header_size: int
    crc: int
    reserved: int
    my_lba: int
    alternate_lba: int
    first_usable: int
    last_usable: int
    disk_guid: bytes
    entries_lba: int
    entry_count: int
    entry_size: int
    entries_crc: int


def parse_header(sector: bytes, lba: int) -> Header:
    sig, rev, hsize, crc, res, my, alt, fu, lu = struct.unpack_from("<8sIIIIQQQQ", sector, 0)
    pe, n, esz, pcrc = struct.unpack_from("<QIII", sector, 72)
    return Header(lba, bytes(sector), sig, rev, hsize, crc, res, my, alt, fu, lu, bytes(sector[56:72]), pe, n, esz,
                  pcrc)


def header_crc(sector: bytes, size: int) -> int:
    h = bytearray(sector[:size])
    h[16:20] = b"\0\0\0\0"
    return zlib.crc32(bytes(h))


def uboot_name(raw: bytes) -> str:
    """print_efiname(): the low byte of each of the 36 UTF-16 units, '.' for an unprintable one, up to NUL."""
    out = []
    for k in range(36):
        c = raw[56 + 2 * k]
        if c == 0:
            break
        out.append(chr(c) if 0x20 <= c < 0x7F else ".")
    return "".join(out)


def kernel_name(raw: bytes) -> str:
    name = raw[56:128].decode("utf-16le", errors="replace")
    return name.split("\0", 1)[0]


def parse_entries(array: bytes, size: int = ENTRY_SIZE) -> list[Entry]:
    """Every entry of the array, empty ones included (type GUID all zero)."""
    out = []
    for i in range(len(array) // size):
        e = array[i * size:(i + 1) * size]
        first, last, attrs = struct.unpack_from("<QQQ", e, 32)
        out.append(Entry(i + 1, bytes(e), bytes(e[0:16]), bytes(e[16:32]), first, last, attrs, kernel_name(e)))
    return out


def is_empty(e: Entry) -> bool:
    return e.type_guid == bytes(16)


class Disk:
    """The sectors we have of a disk: LBA 0..33 from the head file, the last 33 from the tail file."""

    def __init__(self, disk_sectors: int, head: bytes | None = None, tail: bytes | None = None):
        if disk_sectors < RESERVED_END + HEAD_SECTORS + TAIL_SECTORS:
            raise GptError(f"disk of {disk_sectors} sectors is too small for this layout")
        self.sectors = disk_sectors
        self.map: dict[int, bytes] = {}
        if head is not None:
            if len(head) < HEAD_SECTORS * SECTOR:
                raise GptError(f"head file has {len(head)} bytes, needs at least {HEAD_SECTORS * SECTOR} (LBA 0..33)")
            for i in range(HEAD_SECTORS):
                self.map[i] = head[i * SECTOR:(i + 1) * SECTOR]
        if tail is not None:
            if len(tail) != TAIL_SECTORS * SECTOR:
                raise GptError(f"tail file has {len(tail)} bytes, needs exactly {TAIL_SECTORS * SECTOR} (last 33 LBAs)")
            base = disk_sectors - TAIL_SECTORS
            for i in range(TAIL_SECTORS):
                self.map[base + i] = tail[i * SECTOR:(i + 1) * SECTOR]

    def has(self, lba: int, count: int) -> bool:
        return all((lba + i) in self.map for i in range(count))

    def read(self, lba: int, count: int) -> bytes:
        if not self.has(lba, count):
            raise GptError(f"sectors {lba}..{lba + count - 1} are not in the files given")
        return b"".join(self.map[lba + i] for i in range(count))

    def head_bytes(self) -> bytes:
        return self.read(0, HEAD_SECTORS)

    def tail_bytes(self) -> bytes:
        return self.read(self.sectors - TAIL_SECTORS, TAIL_SECTORS)


@dataclass
class Table:
    header: Header
    array: bytes  # the raw entry array (entry_count * entry_size bytes)
    entries: list[Entry]


def uboot_read_gpt(disk: Disk, lba: int) -> tuple[Table | None, str]:
    """is_gpt_valid() of the stock U-Boot (2017.09, Rockchip next-dev): header, CRCs, my_lba, usable range.

    dev_desc->lba, the value the usable LBAs are compared with, is the number of sectors.
    """
    if not disk.has(lba, 1):
        return None, f"sector {lba} not read"
    sector = disk.read(lba, 1)
    h = parse_header(sector, lba)
    if h.signature != SIGNATURE:
        return None, "signature is wrong"
    if not 0 < h.header_size <= SECTOR:
        return None, f"header size {h.header_size}"
    if header_crc(sector, h.header_size) != h.crc:
        return None, "header CRC is wrong"
    if h.my_lba != lba:
        return None, f"my_lba {h.my_lba:#x} != {lba:#x}"
    if h.first_usable > disk.sectors:
        return None, "first usable LBA beyond the disk"
    if h.last_usable > disk.sectors:
        return None, "last usable LBA beyond the disk"
    count = h.entry_count * h.entry_size
    if count == 0:
        return None, "no partition entries"
    nsec = -(-count // SECTOR)
    if not disk.has(h.entries_lba, nsec):
        return None, f"entries at LBA {h.entries_lba}, outside the sectors read"
    array = disk.read(h.entries_lba, nsec)[:count]
    if zlib.crc32(array) != h.entries_crc:
        return None, "entries CRC is wrong"
    return Table(h, array, parse_entries(array, h.entry_size)), "ok"


def uboot_lookup(table: Table, name: str) -> tuple[int, int, int] | None:
    """part_get_info_by_name(): entries 1, 2, ... until the first empty one; returns (index, start, sectors)."""
    for i in range(1, UBOOT_MAX_ENTRIES):
        if i > table.header.entry_count:
            return None
        e = table.entries[i - 1]
        if is_empty(e):
            return None
        if uboot_name(e.raw) == name:
            return i, e.first, e.last + 1 - e.first
    return None


def uboot_boot(disk: Disk) -> tuple[Table | None, str]:
    """The table U-Boot (and, by its log strings, the miniloader) ends up with: primary, else backup."""
    t, why = uboot_read_gpt(disk, 1)
    if t:
        return t, "primary"
    t2, why2 = uboot_read_gpt(disk, disk.sectors - 1)
    if t2:
        return t2, f"backup (primary: {why})"
    return None, f"no valid GPT (primary: {why}; backup: {why2})"


def kernel_read_gpt(disk: Disk, lba: int) -> tuple[Table | None, str]:
    """is_gpt_valid() of the kernel (block/partitions/efi.c, 7.3): lastlba is the last sector, not the count."""
    if not disk.has(lba, 1):
        return None, f"sector {lba} not read"
    sector = disk.read(lba, 1)
    h = parse_header(sector, lba)
    if h.signature != SIGNATURE:
        return None, "signature is wrong"
    if not HEADER_SIZE <= h.header_size <= SECTOR:
        return None, f"header size {h.header_size}"
    if header_crc(sector, h.header_size) != h.crc:
        return None, "header CRC is wrong"
    if h.my_lba != lba:
        return None, "my_lba is wrong"
    last = disk.sectors - 1
    if h.first_usable > last or h.last_usable > last or h.last_usable < h.first_usable:
        return None, "usable range"
    if h.entry_size != ENTRY_SIZE or h.entry_count == 0:
        return None, "entry size"
    count = h.entry_count * h.entry_size
    nsec = -(-count // SECTOR)
    if not disk.has(h.entries_lba, nsec):
        return None, f"entries at LBA {h.entries_lba}, outside the sectors read"
    array = disk.read(h.entries_lba, nsec)[:count]
    if zlib.crc32(array) != h.entries_crc:
        return None, "entries CRC is wrong"
    return Table(h, array, parse_entries(array, h.entry_size)), "ok"


def kernel_boot(disk: Disk, force_gpt: bool) -> tuple[Table | None, str]:
    """find_valid_gpt(): without the "gpt" boot parameter the kernel reads the backup only behind a valid
    primary, so a damaged primary leaves it with no partitions at all."""
    if not force_gpt and pmbr_problems(disk):
        return None, "no protective MBR"
    p, why = kernel_read_gpt(disk, 1)
    a = None
    if p:
        a, _ = kernel_read_gpt(disk, p.header.alternate_lba)
    if not a and force_gpt:
        a, _ = kernel_read_gpt(disk, disk.sectors - 1)
    if p:
        return p, "primary"
    if a:
        return a, "backup"
    return None, f"no partitions (primary: {why})"


def pmbr_problems(disk: Disk) -> list[str]:
    """The kernel only reads a GPT behind a valid protective MBR (block/partitions/efi.c)."""
    if not disk.has(0, 1):
        return ["LBA 0 not read"]
    mbr = disk.read(0, 1)
    if mbr[510:512] != b"\x55\xaa":
        return ["protective MBR: no 55AA signature"]
    for k in range(4):
        rec = mbr[446 + 16 * k:446 + 16 * (k + 1)]
        if rec[4] == 0xEE and struct.unpack_from("<I", rec, 8)[0] == 1:
            return []
    return ["protective MBR: no 0xEE record starting at LBA 1"]


def table_problems(t: Table, disk_sectors: int, which: str) -> list[str]:
    """The kernel's header rules, this layout's fixed fields, and the entry rules (contiguous from 1)."""
    p = []
    h = t.header
    last_lba = disk_sectors - 1
    want = {
        "primary": dict(my=1, alt=last_lba, entries=2),
        "backup": dict(my=last_lba, alt=1, entries=disk_sectors - TAIL_SECTORS),
    }[which]
    if h.revision != REVISION:
        p.append(f"{which}: revision {h.revision:#x}")
    if h.header_size != HEADER_SIZE:
        p.append(f"{which}: header size {h.header_size}")
    if h.reserved != 0:
        p.append(f"{which}: reserved field not zero")
    if any(h.raw[HEADER_SIZE:]):
        p.append(f"{which}: header sector not zero after the header")
    if h.alternate_lba != want["alt"]:
        p.append(f"{which}: alternate LBA {h.alternate_lba}, expected {want['alt']}")
    if h.entries_lba != want["entries"]:
        p.append(f"{which}: entries LBA {h.entries_lba}, expected {want['entries']}")
    if h.first_usable != FIRST_USABLE:
        p.append(f"{which}: first usable LBA {h.first_usable}, expected {FIRST_USABLE}")
    if h.last_usable != disk_sectors - TAIL_SECTORS - 1:
        p.append(f"{which}: last usable LBA {h.last_usable}, expected {disk_sectors - TAIL_SECTORS - 1}")
    if h.last_usable < h.first_usable:
        p.append(f"{which}: last usable LBA before the first")
    if h.entry_count != ENTRY_COUNT or h.entry_size != ENTRY_SIZE:
        p.append(f"{which}: {h.entry_count} entries of {h.entry_size} bytes, expected {ENTRY_COUNT} of {ENTRY_SIZE}")
        return p
    if h.disk_guid == bytes(16):
        p.append(f"{which}: disk GUID is zero")
    used = [e for e in t.entries if not is_empty(e)]
    n = len(used)
    if [e.index for e in used] != list(range(1, n + 1)):
        p.append(f"{which}: entries not contiguous from 1 (used: {[e.index for e in used]}); "
                 "U-Boot stops at the first empty entry")
    for e in t.entries[n:]:
        if any(e.raw):
            p.append(f"{which}: entry {e.index} is not all zero")
            break
    names = set()
    guids = set()
    for e in used:
        ub = uboot_name(e.raw)
        if not e.name or not e.name.isascii() or ub != e.name:
            p.append(f"{which}: entry {e.index}: name {e.name!r} reads as {ub!r} in U-Boot")
        if any(e.raw[56 + 2 * len(e.name):128]):
            p.append(f"{which}: entry {e.index}: bytes after the name")
        if e.name in names:
            p.append(f"{which}: name {e.name!r} twice")
        names.add(e.name)
        if e.unique_guid == bytes(16) or e.unique_guid in guids:
            p.append(f"{which}: entry {e.index}: unique GUID zero or twice")
        guids.add(e.unique_guid)
        if e.first > e.last:
            p.append(f"{which}: {e.name}: ends before it starts")
        if e.first < max(FIRST_USABLE, RESERVED_END):
            p.append(f"{which}: {e.name}: starts at {e.first}, inside LBA 0..{RESERVED_END - 1} "
                     "(GPT, idbloader, vendor storage)")
        if e.last > h.last_usable:
            p.append(f"{which}: {e.name}: ends at {e.last}, after the last usable LBA {h.last_usable}")
    ordered = sorted(used, key=lambda e: e.first)
    for a, b in zip(ordered, ordered[1:]):
        if b.first <= a.last:
            p.append(f"{which}: {a.name} and {b.name} overlap")
    for name in NEEDED:
        hit = uboot_lookup(t, name)
        if hit is None:
            p.append(f"{which}: U-Boot does not find {name!r}")
    for name, index, lba in (("uboot", 1, 16384), ("trust", 2, 24576)):
        hit = uboot_lookup(t, name)
        if hit and (hit[0] != index or hit[1] != lba):
            p.append(f"{which}: {name} is entry {hit[0]} at LBA {hit[1]}; the miniloader's fallback needs "
                     f"entry {index} at LBA {lba}")
    return p


def layout_rows(spec, last_usable: int) -> list[tuple[str, int, int]]:
    return [(name, first, last_usable if size is None else first + size - 1) for name, first, size in spec]


def layout_problems(t: Table, spec, label: str) -> list[str]:
    used = [e for e in t.entries if not is_empty(e)]
    want = layout_rows(spec, t.header.last_usable)
    got = [(e.name, e.first, e.last) for e in used]
    if got == want:
        return []
    p = [f"not the {label} table ({len(got)} entries, expected {len(want)})"]
    for i in range(max(len(got), len(want))):
        g = got[i] if i < len(got) else None
        w = want[i] if i < len(want) else None
        if g != w:
            p.append(f"  entry {i + 1}: {fmt_row(g)}, expected {fmt_row(w)}")
    return p


def fmt_row(r) -> str:
    if r is None:
        return "none"
    return f"{r[0]} {r[1]}..{r[2]}"


def check_stock(disk: Disk) -> tuple[Table | None, list[str]]:
    """The primary GPT must be valid and exactly the stock table; the backup is not looked at."""
    t, why = uboot_read_gpt(disk, 1)
    if not t:
        return None, [f"primary GPT not valid: {why}"]
    p = pmbr_problems(disk) + table_problems(t, disk.sectors, "primary") + layout_problems(t, STOCK, "stock")
    return (t if not p else None), p


def derive_panelos(stock: Table) -> list[tuple[str, int, int, bytes]]:
    """The PanelOS table from a stock one: (name, first, last, entry bytes to copy).

    Every kept entry is copied byte for byte (type GUID, unique GUID, attributes, name); only its LBAs change.
    """
    old = {e.name: e for e in stock.entries if not is_empty(e)}
    last_usable = stock.header.last_usable
    rows = []

    def keep(name):
        rows.append((name, old[name].first, old[name].last, old[name].raw))

    for name in ("uboot", "trust", "misc", "resource"):
        keep(name)
    # boot grows backwards over kernel: kernel is exactly the space in front of it
    assert old["kernel"].last + 1 == old["boot"].first
    rows.append(("boot", old["kernel"].first, old["boot"].last, old["boot"].raw))
    for name in ("recovery", "backup", "security", "cache"):
        keep(name)
    nxt = old["cache"].last + 1
    for name in ("keypart", "STSN"):
        rows.append((name, nxt, nxt + old[name].size - 1, old[name].raw))
        nxt += old[name].size
    start = -(-nxt // ALIGN) * ALIGN
    rows.append(("userdata", start, last_usable, old["userdata"].raw))
    want = layout_rows(PANELOS, last_usable)
    if [(n, f, l) for n, f, l, _ in rows] != want:
        raise GptError("derived table differs from the PanelOS table")
    return rows


def build_array(rows) -> bytes:
    array = bytearray(ENTRY_COUNT * ENTRY_SIZE)
    for i, (_name, first, last, raw) in enumerate(rows):
        e = bytearray(raw)
        struct.pack_into("<QQ", e, 32, first, last)
        array[i * ENTRY_SIZE:(i + 1) * ENTRY_SIZE] = e
    return bytes(array)


def build_header(template: Header, disk_sectors: int, my_lba: int, alt_lba: int, entries_lba: int,
                 entries_crc: int) -> bytes:
    h = bytearray(SECTOR)
    struct.pack_into("<8sIIII", h, 0, SIGNATURE, REVISION, HEADER_SIZE, 0, 0)
    struct.pack_into("<QQQQ", h, 24, my_lba, alt_lba, FIRST_USABLE, disk_sectors - TAIL_SECTORS - 1)
    h[56:72] = template.disk_guid
    struct.pack_into("<QIII", h, 72, entries_lba, ENTRY_COUNT, ENTRY_SIZE, entries_crc)
    struct.pack_into("<I", h, 16, header_crc(bytes(h), HEADER_SIZE))
    return bytes(h)


def make_images(disk: Disk, rows, template: Header) -> tuple[bytes, bytes]:
    """(new head = LBA 0..33 with LBA 0 unchanged, new tail = the last 33 LBAs)."""
    array = build_array(rows)
    crc = zlib.crc32(array)
    last = disk.sectors - 1
    head = disk.read(0, 1) + build_header(template, disk.sectors, 1, last, 2, crc) + array
    tail = array + build_header(template, disk.sectors, last, 1, disk.sectors - TAIL_SECTORS, crc)
    assert len(head) == HEAD_SECTORS * SECTOR and len(tail) == TAIL_SECTORS * SECTOR
    return head, tail


def stock_tail(disk: Disk, stock: Table) -> bytes:
    """A valid backup GPT (the last 33 LBAs) for a stock table: its entries as they are, a correct header."""
    tail = stock.array + build_header(stock.header, disk.sectors, disk.sectors - 1, 1, disk.sectors - TAIL_SECTORS,
                                      zlib.crc32(stock.array))
    problems, _ = verify(Disk(disk.sectors, disk.head_bytes(), tail), "stock")
    if problems:
        raise GptError("the backup GPT made for the stock table does not verify: " + "; ".join(problems))
    return tail


def verify(disk: Disk, expect: str | None = None, copy: str = "both") -> tuple[list[str], list[str]]:
    """(problems, notes) for both copies (or one: copy="primary"/"backup"); no problems = what U-Boot, the
    miniloader and the kernel need."""
    p = pmbr_problems(disk) if copy != "backup" else []
    notes = []
    tables = {}
    for which, lba in (("primary", 1), ("backup", disk.sectors - 1)):
        if copy not in ("both", which):
            continue
        t, why = uboot_read_gpt(disk, lba)
        if not t:
            p.append(f"{which} GPT not valid for U-Boot: {why}")
            continue
        tables[which] = t
        p += table_problems(t, disk.sectors, which)
        found = []
        for name in NEEDED:
            hit = uboot_lookup(t, name)
            if hit:
                found.append(f"{name}={hit[0]}@{hit[1]}+{hit[2]}")
        notes.append(f"{which}: U-Boot finds " + " ".join(found))
        if expect:
            spec, label = {"stock": (STOCK, "stock"), "panelos": (PANELOS, "PanelOS")}[expect]
            p += [f"{which}: {x}" for x in layout_problems(t, spec, label)]
    if len(tables) == 2:
        a, b = tables["primary"], tables["backup"]
        if a.array != b.array:
            p.append("primary and backup entries differ")
        if a.header.disk_guid != b.header.disk_guid:
            p.append("primary and backup disk GUIDs differ")
        if (a.header.first_usable, a.header.last_usable) != (b.header.first_usable, b.header.last_usable):
            p.append("primary and backup usable ranges differ")
    return p, notes


def show(disk: Disk) -> list[str]:
    out = [f"disk: {disk.sectors} sectors ({disk.sectors * SECTOR / 2**30:.2f} GiB)"]
    out += [f"note: {x}" for x in pmbr_problems(disk)]
    for which, lba in (("primary", 1), ("backup", disk.sectors - 1)):
        if not disk.has(lba, 1):
            continue
        t, why = uboot_read_gpt(disk, lba)
        if not t:
            out.append(f"{which} (LBA {lba}): not valid: {why}")
            continue
        h = t.header
        out.append(f"{which} (LBA {lba}): valid; usable {h.first_usable}..{h.last_usable}, alternate {h.alternate_lba},"
                   f" entries at {h.entries_lba}")
        out.append(f"  {'#':>3} {'name':<10} {'first':>10} {'last':>10} {'sectors':>10} {'MiB':>9}")
        for e in t.entries:
            if not is_empty(e):
                out.append(f"  {e.index:>3} {e.name:<10} {e.first:>10} {e.last:>10} {e.size:>10} "
                           f"{e.size * SECTOR / 2**20:>9.1f}")
    return out


def plan_vars(stock: Table, disk_sectors: int) -> dict[str, int]:
    """What tools/repartition.sh needs, all from the tables (never assumed there)."""
    rows = {n: (f, l) for n, f, l, _ in derive_panelos(stock)}
    old = {e.name: e for e in stock.entries if not is_empty(e)}
    v = {"DISK_SECTORS": disk_sectors, "LAST_USABLE": stock.header.last_usable}
    for name in ("kernel", "boot", "system", "frp", "smatek", "keypart", "STSN", "stback", "metadata", "userdata"):
        key = name.upper()
        v[f"OLD_{key}_START"] = old[name].first
        v[f"OLD_{key}_SECTORS"] = old[name].size
    for name in ("boot", "keypart", "STSN", "userdata"):
        key = name.upper()
        v[f"NEW_{key}_START"] = rows[name][0]
        v[f"NEW_{key}_SECTORS"] = rows[name][1] - rows[name][0] + 1
    # The file system made before the switch ends in front of the old keypart: until the switch the stock
    # U-Boot still reads the old keypart and STSN into its boot arguments, so they stay as they are.
    prep_end = old["keypart"].first
    blocks = (prep_end - rows["userdata"][0]) // 8
    v["PREP_DATA_BLOCKS"] = blocks  # 4 KiB blocks
    v["PREP_DATA_SECTORS"] = blocks * 8
    # where the new pieces go must be space the running (stock) layout does not use
    assert rows["boot"][0] == old["kernel"].first and rows["boot"][0] + old["boot"].size - 1 <= old["kernel"].last
    assert old["system"].first <= rows["keypart"][0] and rows["STSN"][1] <= old["system"].last
    assert rows["userdata"][0] > rows["STSN"][1]
    assert rows["userdata"][0] + v["PREP_DATA_SECTORS"] <= old["keypart"].first
    return v


def fixture(disk_sectors: int, backup: str = "valid") -> tuple[bytes, bytes]:
    """A synthetic stock table: the stock LBAs, made-up GUIDs, a protective MBR like the stock one."""
    ns = uuid.UUID("00000000-0000-4000-8000-0000000000aa")
    mbr = bytearray(SECTOR)
    mbr[446:462] = bytes([0, 0, 0, 0, 0xEE, 0, 0, 0]) + struct.pack("<II", 1, 0xFFFFFFFF)
    mbr[510:512] = b"\x55\xaa"
    last_usable = disk_sectors - TAIL_SECTORS - 1
    rows = []
    for name, first, size in STOCK:
        e = bytearray(ENTRY_SIZE)
        e[0:16] = uuid.uuid5(ns, "type-" + name).bytes_le
        e[16:32] = uuid.uuid5(ns, "part-" + name).bytes_le
        enc = name.encode("utf-16le")
        e[56:56 + len(enc)] = enc
        last = last_usable if size is None else first + size - 1
        rows.append((name, first, last, bytes(e)))
    array = build_array(rows)
    crc = zlib.crc32(array)
    disk_guid = uuid.uuid5(ns, "disk").bytes_le
    template = parse_header(bytes(56) + disk_guid + bytes(SECTOR - 72), 1)
    last = disk_sectors - 1
    head = bytes(mbr) + build_header(template, disk_sectors, 1, last, 2, crc) + array
    if backup == "valid":
        bh = build_header(template, disk_sectors, last, 1, disk_sectors - TAIL_SECTORS, crc)
    else:
        # valid CRC over nonsense LBAs, the way a panel's backup header looked
        h = bytearray(build_header(template, disk_sectors, last, 1, disk_sectors - TAIL_SECTORS, crc))
        h[24:40] = b"@0x00000000x0000"
        h[72:80] = b"(xxxx),0"
        struct.pack_into("<I", h, 16, header_crc(bytes(h), HEADER_SIZE))
        bh = bytes(h)
    return head, array + bh


def read_file(path: str) -> bytes:
    with open(path, "rb") as f:
        return f.read()


def write_file(path: str, data: bytes) -> None:
    with open(path, "wb") as f:
        f.write(data)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("command", choices=("show", "check-stock", "plan", "make", "stock-tail", "rows", "verify",
                                        "disk-id", "fixture"))
    ap.add_argument("files", nargs="*")
    ap.add_argument("--disk-sectors", type=int, required=True, help="the disk size in 512-byte sectors")
    ap.add_argument("--expect", choices=("stock", "panelos"))
    ap.add_argument("--copy", choices=("both", "primary", "backup"), default="both")
    ap.add_argument("--sh", action="store_true", help="plan: print shell variables")
    ap.add_argument("--backup", choices=("valid", "garbled"), default="valid")
    a = ap.parse_args(argv)
    nfiles = {"show": (1, 2), "check-stock": (1, 1), "plan": (1, 1), "make": (3, 3), "stock-tail": (2, 2),
              "rows": (1, 1), "verify": (2, 2), "disk-id": (2, 2), "fixture": (2, 2)}[a.command]
    if not nfiles[0] <= len(a.files) <= nfiles[1]:
        ap.error(f"{a.command} takes {nfiles[0]}..{nfiles[1]} files")
    try:
        if a.command == "fixture":
            head, tail = fixture(a.disk_sectors, a.backup)
            write_file(a.files[0], head)
            write_file(a.files[1], tail)
            return 0
        head = read_file(a.files[0])
        tail = read_file(a.files[1]) if a.command in ("show", "verify", "disk-id") and len(a.files) > 1 else None
        disk = Disk(a.disk_sectors, head, tail)
        if a.command == "show":
            print("\n".join(show(disk)))
            return 0
        if a.command == "rows":
            t, why = uboot_read_gpt(disk, 1)
            if not t:
                print(f"PROBLEM: primary GPT not valid: {why}")
                return 1
            for e in t.entries:
                if not is_empty(e):
                    print(f"{e.index} {e.name} {e.first} {e.size}")
            return 0
        if a.command == "disk-id":
            for lba in (1, a.disk_sectors - 1):
                t, _why = uboot_read_gpt(disk, lba)
                if t:
                    print(uuid.UUID(bytes_le=t.header.disk_guid))
                    return 0
            print("PROBLEM: no valid GPT")
            return 1
        if a.command == "verify":
            problems, notes = verify(disk, a.expect, a.copy)
            print("\n".join(notes))
            for x in problems:
                print("PROBLEM:", x)
            print("verify: " + ("ok" if not problems else f"{len(problems)} problem(s)"))
            return 0 if not problems else 1
        stock, problems = check_stock(disk)
        if a.command == "check-stock" or problems:
            for x in problems:
                print("PROBLEM:", x)
            print("stock table: " + ("yes" if not problems else "no"))
            if problems:
                return 1
            if a.command == "check-stock":
                return 0
        if a.command == "stock-tail":
            tail = stock_tail(disk, stock)
            write_file(a.files[1], tail)
            print(f"written: {a.files[1]} (LBA {a.disk_sectors - TAIL_SECTORS}..{a.disk_sectors - 1}), "
                  "a valid backup GPT of the stock table")
            return 0
        rows = derive_panelos(stock)
        if a.command == "plan":
            if a.sh:
                for k, val in plan_vars(stock, a.disk_sectors).items():
                    print(f"{k}={val}")
            else:
                old = {e.name: e for e in stock.entries if not is_empty(e)}
                print(f"{'#':>3} {'name':<10} {'first':>10} {'last':>10} {'sectors':>10} {'MiB':>9}   was")
                for i, (name, first, last, _raw) in enumerate(rows, 1):
                    o = old[name]
                    size = last - first + 1
                    was = "same" if (o.first, o.last) == (first, last) else f"{o.first}..{o.last}"
                    print(f"{i:>3} {name:<10} {first:>10} {last:>10} {size:>10} {size * SECTOR / 2**20:>9.1f}   "
                          f"p{o.index} {was}")
                dropped = [e.name for e in stock.entries if not is_empty(e) and e.name not in dict(
                    (r[0], 1) for r in rows)]
                print("dropped:", " ".join(dropped))
            return 0
        new_head, new_tail = make_images(disk, rows, stock.header)
        check = Disk(a.disk_sectors, new_head, new_tail)
        problems, _notes = verify(check, "panelos")
        if problems:
            for x in problems:
                print("PROBLEM:", x)
            return 1
        write_file(a.files[1], new_head)
        write_file(a.files[2], new_tail)
        print(f"written: {a.files[1]} (LBA 0..33), {a.files[2]} (LBA {a.disk_sectors - TAIL_SECTORS}.."
              f"{a.disk_sectors - 1}); entries CRC {zlib.crc32(new_tail[:ENTRIES_SECTORS * SECTOR]):08x}")
        return 0
    except (GptError, OSError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
