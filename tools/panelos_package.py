#!/usr/bin/env python3
"""PanelOS update packages: build, sign and check them; make and keep the signing keys.

A package is one plain tar per release and model, panelos-<version>-nspanel-pro-86.tar:

  manifest.json          version, model, oldest version that may update to it, the boot image's header
                         fields, and size + SHA-256 of every part
  manifest.sig           Ed25519 signature (64 raw bytes) over the exact bytes of manifest.json
  kernel.bin             chain loader + device tree + kernel (tools/build_image.sh)
  ramdisk.cpio.xz        the root file system
  panelos-ui.squashfs    the UI bundle
  panelos-web.squashfs   the web bundle

There is no second stage in a package: it holds the stock device tree of each panel's own backup, so the panel
takes its own from the image it runs and puts the new boot image together itself (app/src/bootimg.rs), byte for
byte as tools/mkbootimg_v0.py would.

  panelos_package.py build --out DIR --version V --kernel F --ramdisk F --ui F --web F --cmdline "..."
                           [--min-from V] [--min-integration V] [--released YYYY-MM-DD]
        writes DIR/panelos-V-nspanel-pro-86.tar (no signature yet) and its parts beside it
  panelos_package.py keygen --out DIR --name NAME
        a new key: DIR/NAME.key.pem (private, PKCS#8 encrypted with a passphrase typed here, twice)
        and DIR/NAME.pem (public; the release keys' public halves go to tools/keys/)
  panelos_package.py sign PACKAGE.tar --key NAME.key.pem [--upload vVERSION]
        checks every part against the manifest first, asks for the passphrase, then adds manifest.sig to the
        tar and writes it beside the tar too; --upload attaches both to that GitHub release (gh release
        upload): Home Assistant reads manifest.sig as its own asset and the manifest from the start of the tar
  panelos_package.py verify PACKAGE.tar [--key NAME.pem ...]
        signature (by default against tools/keys/*.pem) and every part
  panelos_package.py id KERNEL RAMDISK
        the panelos.id word the image's kernel command line carries

The passphrase is only ever typed in a terminal: there is no option, file or environment variable for it.
Needs Python 3.9+ and `cryptography` (keygen, sign, verify).
"""

from __future__ import annotations

import argparse
import datetime
import getpass
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

MODEL = "nspanel-pro-86"
FORMAT = 1
# name, file, the most bytes it may have (the panel refuses more)
PARTS = [
    ("kernel", "kernel.bin", 32 << 20),
    ("ramdisk", "ramdisk.cpio.xz", 60 << 20),
    ("ui", "panelos-ui.squashfs", 1 << 30),
    ("web", "panelos-web.squashfs", 1 << 30),
]
# the stock images' addresses (tools/mkbootimg_v0.py's defaults)
BOOT_DEFAULTS = {
    "kernel_addr": 0x10008000,
    "ramdisk_addr": 0x11000000,
    "second_addr": 0x10F00000,
    "tags_addr": 0x10000100,
    "page_size": 2048,
}
CMDLINE_MAX = 512 + 1024 - 1
KEY_DIR = Path(__file__).resolve().parent / "keys"
VERSION_RE = re.compile(r"^\d{1,9}\.\d{1,9}\.\d{1,9}([-+][0-9A-Za-z.+-]*)?$")


class PackageError(Exception):
    pass


def version_ok(v: str) -> bool:
    return len(v.encode()) <= 16 and bool(VERSION_RE.match(v))


def os_version(version: str = "8.1.0", patch: str = "2019-07") -> int:
    """The header's os_version field (as tools/mkbootimg_v0.py packs it)."""
    a, b, c = (int(x) for x in (version.split(".") + ["0", "0"])[:3])
    year, month = (int(x) for x in patch.split("-")[:2])
    return (((a << 14) | (b << 7) | c) << 11) | (((year - 2000) << 4) | month)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def boot_id(kernel_sha256: str, ramdisk_sha256: str) -> str:
    """The `panelos.id=` on the image's kernel command line: the first 16 hex digits of the SHA-256 of the kernel's
    hex SHA-256 followed by the ramdisk's. The panel finds the slot it runs from by it."""
    return hashlib.sha256((kernel_sha256 + ramdisk_sha256).encode()).hexdigest()[:16]


def with_boot_id(cmdline: str, ident: str) -> str:
    words = [w for w in cmdline.split() if not w.startswith("panelos.id=")]
    return " ".join(words + [f"panelos.id={ident}"])


def package_name(version: str) -> str:
    return f"panelos-{version}-{MODEL}.tar"


def make_manifest(version: str, files: dict[str, Path], cmdline: str, min_from: str, min_integration: str,
                  released: str) -> bytes:
    if not version_ok(version) or not version_ok(min_from) or not version_ok(min_integration):
        raise PackageError("a version must be major.minor.patch[-pre], at most 16 bytes")
    parts = []
    for name, file, most in PARTS:
        path = files[name]
        size = path.stat().st_size
        if not 0 < size <= most:
            raise PackageError(f"{path}: {size} bytes; the panel takes 1..{most} for the {name}")
        parts.append({"name": name, "file": file, "size": size, "sha256": sha256_file(path)})
    sums = {p["name"]: p["sha256"] for p in parts}
    cmdline = with_boot_id(cmdline, boot_id(sums["kernel"], sums["ramdisk"]))
    if "rdinit=/init" not in cmdline.split():
        raise PackageError("the kernel command line must start PanelOS (rdinit=/init)")
    if len(cmdline) > CMDLINE_MAX or not all(0x20 <= ord(c) < 0x7F for c in cmdline):
        raise PackageError("the kernel command line is too long or not plain ASCII")
    manifest = {
        "format": FORMAT,
        "version": version,
        "model": MODEL,
        "min_from": min_from,
        "min_integration": min_integration,
        "released": released,
        "boot": {"cmdline": cmdline, **BOOT_DEFAULTS, "os_version": os_version()},
        "parts": parts,
    }
    return (json.dumps(manifest, indent=2) + "\n").encode()


def build(out: Path, version: str, files: dict[str, Path], cmdline: str, min_from: str, min_integration: str,
          released: str) -> Path:
    out.mkdir(parents=True, exist_ok=True)
    manifest = make_manifest(version, files, cmdline, min_from, min_integration, released)
    tar_path = out / package_name(version)
    tmp = tar_path.with_suffix(".tar.part")
    with tarfile.open(tmp, "w", format=tarfile.GNU_FORMAT) as tar:
        _add_bytes(tar, "manifest.json", manifest)
        for name, file, _ in PARTS:
            info = tar.gettarinfo(str(files[name]), arcname=file)
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.mode = 0o644
            info.mtime = 0
            with open(files[name], "rb") as f:
                tar.addfile(info, f)
    os.replace(tmp, tar_path)
    (out / "manifest.json").write_bytes(manifest)
    return tar_path


def _add_bytes(tar: tarfile.TarFile, name: str, data: bytes) -> None:
    info = tarfile.TarInfo(name)
    info.size = len(data)
    info.mode = 0o644
    tar.addfile(info, io.BytesIO(data))


def read_package(path: Path) -> tuple[bytes, bytes | None, dict[str, tuple[int, str]]]:
    """manifest bytes, signature bytes (None when unsigned), and the size + SHA-256 of every other member."""
    manifest = sig = None
    members: dict[str, tuple[int, str]] = {}
    with tarfile.open(path, "r:") as tar:
        for m in tar:
            if not m.isfile() or "/" in m.name or m.name in ("", ".", ".."):
                raise PackageError(f"{path}: unexpected member {m.name!r}")
            f = tar.extractfile(m)
            if m.name == "manifest.json":
                manifest = f.read()
            elif m.name == "manifest.sig":
                sig = f.read()
            else:
                h = hashlib.sha256()
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
                members[m.name] = (m.size, h.hexdigest())
    if manifest is None:
        raise PackageError(f"{path}: no manifest.json")
    return manifest, sig, members


def check_manifest(manifest: bytes) -> dict:
    """The panel's own checks (app/src/update_pkg.rs parse()), so a package it would refuse is caught here."""
    try:
        m = json.loads(manifest)
    except ValueError as e:
        raise PackageError(f"manifest.json cannot be read: {e}") from e
    if m.get("format") != FORMAT or m.get("model") != MODEL:
        raise PackageError("manifest.json: wrong format or model")
    for key in ("version", "min_from"):
        if not isinstance(m.get(key), str) or not version_ok(m[key]):
            raise PackageError(f"manifest.json: bad {key}")
    boot = m.get("boot") or {}
    if boot.get("page_size") not in (2048, 4096):
        raise PackageError("manifest.json: bad page size")
    parts = m.get("parts") or []
    if [p.get("name") for p in parts] != [n for n, _, _ in PARTS]:
        raise PackageError("manifest.json: the parts must be " + ", ".join(n for n, _, _ in PARTS))
    for p, (name, file, most) in zip(parts, PARTS):
        if p.get("file") != file or not 0 < p.get("size", 0) <= most or not re.fullmatch(r"[0-9a-f]{64}", p.get("sha256", "")):
            raise PackageError(f"manifest.json: bad entry for {name}")
    sums = {p["name"]: p["sha256"] for p in parts}
    want = boot_id(sums["kernel"], sums["ramdisk"])
    if f"panelos.id={want}" not in boot.get("cmdline", "").split():
        raise PackageError("manifest.json: the command line does not carry the kernel and ramdisk's id")
    return m


def check_parts(manifest: dict, members: dict[str, tuple[int, str]]) -> None:
    for p in manifest["parts"]:
        got = members.get(p["file"])
        if got is None:
            raise PackageError(f"{p['file']} is missing from the package")
        if got != (p["size"], p["sha256"]):
            raise PackageError(f"{p['file']} does not match the manifest (size or SHA-256)")
    extra = set(members) - {p["file"] for p in manifest["parts"]}
    if extra:
        raise PackageError("the package has files the manifest does not list: " + ", ".join(sorted(extra)))


def _crypto():
    try:
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric import ed25519
    except ImportError as e:  # pragma: no cover
        raise PackageError("this needs the Python package 'cryptography'") from e
    return serialization, ed25519


def load_public(path: Path):
    serialization, ed25519 = _crypto()
    key = serialization.load_pem_public_key(path.read_bytes())
    if not isinstance(key, ed25519.Ed25519PublicKey):
        raise PackageError(f"{path} is not an Ed25519 public key")
    return key


def key_id(public_key) -> str:
    serialization, _ = _crypto()
    raw = public_key.public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    return hashlib.sha256(raw).hexdigest()[:8]


def verify_signature(manifest: bytes, sig: bytes, keys: dict[str, object]) -> str:
    """The name of the key that signed the manifest."""
    from cryptography.exceptions import InvalidSignature

    if len(sig) != 64:
        raise PackageError("manifest.sig is not a 64-byte Ed25519 signature")
    for name, key in keys.items():
        try:
            key.verify(sig, manifest)
            return name
        except InvalidSignature:
            continue
    raise PackageError("manifest.sig: not signed by any of the given keys, or the manifest was changed")


def verify(path: Path, key_files: list[Path]) -> tuple[dict, str]:
    manifest, sig, members = read_package(path)
    m = check_manifest(manifest)
    check_parts(m, members)
    if sig is None:
        raise PackageError(f"{path} is not signed (no manifest.sig)")
    if not key_files:
        raise PackageError(f"no public keys given and none in {KEY_DIR}")
    keys = {p.name.removesuffix(".pem"): load_public(p) for p in key_files}
    return m, verify_signature(manifest, sig, keys)


def sign_bytes(manifest: bytes, private_key) -> bytes:
    return private_key.sign(manifest)


def add_signature(path: Path, sig: bytes) -> None:
    manifest, old, members = read_package(path)
    if old is not None:
        raise PackageError(f"{path} is signed already")
    with tarfile.open(path, "a:", format=tarfile.GNU_FORMAT) as tar:
        _add_bytes(tar, "manifest.sig", sig)
    path.with_name("manifest.sig").write_bytes(sig)


def _ask_passphrase(twice: bool) -> bytes:
    if not sys.stdin.isatty():
        raise PackageError("the passphrase is typed in a terminal (stdin is not one)")
    first = getpass.getpass("Passphrase for the signing key: ")
    if twice:
        if len(first) < 12:
            raise PackageError("use a passphrase of at least 12 characters")
        if getpass.getpass("The same passphrase again: ") != first:
            raise PackageError("the two passphrases differ; nothing written")
    return first.encode()


def keygen(out: Path, name: str, passphrase: bytes) -> tuple[Path, Path]:
    serialization, ed25519 = _crypto()
    if not re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,31}", name):
        raise PackageError("a key name is lower-case letters, digits, '-' and '_'")
    private_path, public_path = out / f"{name}.key.pem", out / f"{name}.pem"
    for p in (private_path, public_path):
        if p.exists():
            raise PackageError(f"{p} exists; never overwritten")
    out.mkdir(parents=True, exist_ok=True)
    key = ed25519.Ed25519PrivateKey.generate()
    private = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                serialization.BestAvailableEncryption(passphrase))
    public = key.public_key().public_bytes(serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo)
    fd = os.open(private_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(private)
    public_path.write_bytes(public)
    return private_path, public_path


def load_private(path: Path, passphrase: bytes):
    serialization, ed25519 = _crypto()
    data = path.read_bytes()
    if b"ENCRYPTED PRIVATE KEY" not in data:
        raise PackageError(f"{path} is not a passphrase-protected key")
    try:
        key = serialization.load_pem_private_key(data, password=passphrase)
    except ValueError as e:
        raise PackageError("wrong passphrase, or not a key") from e
    if not isinstance(key, ed25519.Ed25519PrivateKey):
        raise PackageError(f"{path} is not an Ed25519 key")
    return key


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("build")
    b.add_argument("--out", required=True, type=Path)
    b.add_argument("--version", required=True)
    for name, _, _ in PARTS:
        b.add_argument(f"--{name}", required=True, type=Path)
    b.add_argument("--cmdline", required=True)
    b.add_argument("--min-from", default="0.1.0")
    b.add_argument("--min-integration", default="0.1.0")
    b.add_argument("--released", default=datetime.date.today().isoformat())
    k = sub.add_parser("keygen")
    k.add_argument("--out", required=True, type=Path)
    k.add_argument("--name", required=True)
    s = sub.add_parser("sign")
    s.add_argument("package", type=Path)
    s.add_argument("--key", required=True, type=Path)
    s.add_argument("--upload", metavar="TAG", help="attach the signed package and manifest.sig to this GitHub release")
    v = sub.add_parser("verify")
    v.add_argument("package", type=Path)
    v.add_argument("--key", action="append", type=Path, default=[])
    i = sub.add_parser("id")
    i.add_argument("kernel", type=Path)
    i.add_argument("ramdisk", type=Path)
    a = p.parse_args(argv)
    try:
        if a.cmd == "build":
            files = {name: getattr(a, name) for name, _, _ in PARTS}
            tar = build(a.out, a.version, files, a.cmdline, a.min_from, a.min_integration, a.released)
            print(f"{tar}: {tar.stat().st_size} bytes, not signed yet")
        elif a.cmd == "keygen":
            priv, pub = keygen(a.out, a.name, _ask_passphrase(twice=True))
            print(f"private key (keep it, with its passphrase, never in the repository): {priv}")
            print(f"public key: {pub} (id {key_id(load_public(pub))})")
        elif a.cmd == "sign":
            manifest, sig, members = read_package(a.package)
            if sig is not None:
                raise PackageError(f"{a.package} is signed already")
            m = check_manifest(manifest)
            check_parts(m, members)
            print(f"{a.package}: PanelOS {m['version']}, every part matches the manifest")
            key = load_private(a.key, _ask_passphrase(twice=False))
            add_signature(a.package, sign_bytes(manifest, key))
            print(f"signed with key {key_id(key.public_key())}; manifest.sig added and written beside the package")
            if a.upload:
                if a.upload != f"v{m['version']}":
                    raise PackageError(f"the package is {m['version']}; its release is v{m['version']}, not {a.upload}")
                sig_path = a.package.with_name("manifest.sig")
                subprocess.run(["gh", "release", "upload", a.upload, str(a.package), str(sig_path), "--clobber"], check=True)
                print(f"attached to the release {a.upload}: {a.package.name}, manifest.sig")
        elif a.cmd == "verify":
            keys = a.key or sorted(KEY_DIR.glob("*.pem"))
            m, name = verify(a.package, keys)
            print(f"{a.package}: PanelOS {m['version']} for {m['model']}, signed by '{name}', every part matches")
        elif a.cmd == "id":
            print(boot_id(sha256_file(a.kernel), sha256_file(a.ramdisk)))
    except (PackageError, OSError, tarfile.TarError, subprocess.CalledProcessError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
