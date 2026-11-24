"""Update packages as the integration checks them (custom_components/panelos/update_package.py): versions, the
manifest, the signature (good, bad, another key), unpacking with every part checked, the manifest from a package's
first bytes, what a panel may be offered, and a panel's update report.

Runs with the standard library: python3 -m unittest discover -s tests
The signature tests need the cryptography package (as in Home Assistant); without it they are skipped. They use
throwaway keys made here, never the release keys.

update_package.py imports nothing from Home Assistant, so it is loaded by its path, outside the package.
"""

from __future__ import annotations

import base64
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

MODULE = Path(__file__).resolve().parents[1] / "custom_components" / "panelos" / "update_package.py"
_spec = importlib.util.spec_from_file_location("panelos_update_package_under_test", MODULE)
pkg = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = pkg
_write_bytecode = sys.dont_write_bytecode
sys.dont_write_bytecode = True
try:
    _spec.loader.exec_module(pkg)
finally:
    sys.dont_write_bytecode = _write_bytecode

try:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
except ImportError:  # pragma: no cover - a PC without cryptography
    Ed25519PrivateKey = None

needs_crypto = unittest.skipIf(Ed25519PrivateKey is None, "cryptography is not installed")

# the parts as tools/panelos_package.py names them (part name: file)
FILES = {"kernel": "kernel.bin", "ramdisk": "ramdisk.cpio.xz", "ui": "panelos-ui.squashfs", "web": "panelos-web.squashfs"}
PARTS = {"kernel.bin": b"K" * 3000, "ramdisk.cpio.xz": b"R" * 1500, "panelos-ui.squashfs": b"U" * 70000, "panelos-web.squashfs": b"W" * 20000}
NAMES = {file: name for name, file in FILES.items()}


def manifest_bytes(version: str = "0.1.1", parts: dict[str, bytes] = PARTS, **extra: object) -> bytes:
    data = {
        "format": 1,
        "version": version,
        "model": "nspanel-pro-86",
        "min_from": "0.1.0",
        "min_integration": "0.1.0",
        "released": "2026-12-01",
        "boot": {"cmdline": "console=ttyFIQ0 gpt rdinit=/init", "page_size": 2048},
        "parts": [{"name": NAMES.get(file, file), "file": file, "size": len(body), "sha256": hashlib.sha256(body).hexdigest()} for file, body in parts.items()],
    }
    data.update(extra)
    return json.dumps(data, indent=1).encode()


def new_key():
    private = Ed25519PrivateKey.generate()
    public = private.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)
    return private, public.hex()


def tar_bytes(members: list[tuple[str, bytes]]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, body in members:
            info = tarfile.TarInfo(name)
            info.size = len(body)
            tar.addfile(info, io.BytesIO(body))
    return buf.getvalue()


def package(private=None, raw: bytes | None = None, parts: dict[str, bytes] = PARTS, manifest_first: bool = True, signature: bytes | None = None,
            sig_last: bool = False) -> bytes:
    """A package; with sig_last as tools/panelos_package.py signs it (the signature appended at the end)."""
    raw = raw if raw is not None else manifest_bytes(parts=parts)
    sig = signature if signature is not None else (private.sign(raw) if private is not None else b"\0" * 64)
    if sig_last:
        return tar_bytes([("manifest.json", raw), *parts.items(), ("manifest.sig", sig)])
    head = [("manifest.json", raw), ("manifest.sig", sig)]
    body = list(parts.items())
    return tar_bytes(head + body if manifest_first else body + head)


class Versions(unittest.TestCase):
    def test_order(self) -> None:
        order = ["0.0.9", "0.1.0-dev", "0.1.0-rc.1", "0.1.0-rc.2", "0.1.0-rc.10", "0.1.0", "0.1.1", "0.10.0", "1.0.0"]
        self.assertEqual(sorted(reversed(order), key=pkg.version_key), order)

    def test_newer(self) -> None:
        self.assertTrue(pkg.is_newer("0.1.1", "0.1.0"))
        self.assertFalse(pkg.is_newer("0.1.0", "0.1.0"))
        self.assertTrue(pkg.is_newer("0.1.0", "0.1.0-dev"))
        self.assertTrue(pkg.is_newer("0.1.0", None))
        self.assertTrue(pkg.is_newer("0.1.0", "development"))
        self.assertFalse(pkg.is_newer("v0.1.0", "0.0.1"))

    def test_package_names(self) -> None:
        self.assertEqual(pkg.package_name("0.1.0"), "panelos-0.1.0-nspanel-pro-86.tar")
        self.assertEqual(pkg.name_version("panelos-0.1.0-rc.1-nspanel-pro-86.tar"), "0.1.0-rc.1")
        self.assertEqual(pkg.name_version("/x/panelos-0.1.7-nspanel-pro-86.tar"), "0.1.7")
        self.assertIsNone(pkg.name_version("panelos-0.1.0-other-model.tar"))
        self.assertIsNone(pkg.name_version("panelos.zip"))


class Manifests(unittest.TestCase):
    def test_parsed(self) -> None:
        m = pkg.parse_manifest(manifest_bytes())
        self.assertEqual((m.version, m.model, m.min_from, m.min_integration), ("0.1.1", "nspanel-pro-86", "0.1.0", "0.1.0"))
        self.assertEqual(set(m.files()), {*PARTS, "manifest.json", "manifest.sig"})
        self.assertEqual(m.size, sum(len(b) for b in PARTS.values()))
        self.assertEqual(m.info()["version"], "0.1.1")

    def test_refused(self) -> None:
        bad = [
            b"not json",
            b"[]",
            manifest_bytes(format=2),
            manifest_bytes(version="latest"),
            manifest_bytes(model=""),
            manifest_bytes(min_from="old"),
            manifest_bytes(parts={}),
            json.dumps({"format": 1, "version": "0.1.1", "model": "nspanel-pro-86", "parts": [{"file": "../etc/passwd", "size": 1, "sha256": "0" * 64}]}).encode(),
            json.dumps({"format": 1, "version": "0.1.1", "model": "nspanel-pro-86", "parts": [{"file": "manifest.json", "size": 1, "sha256": "0" * 64}]}).encode(),
            json.dumps({"format": 1, "version": "0.1.1", "model": "nspanel-pro-86", "parts": [{"file": "kernel", "size": 1, "sha256": "xyz"}]}).encode(),
            json.dumps({"format": 1, "version": "0.1.1", "model": "nspanel-pro-86", "parts": [{"file": "kernel", "size": 0, "sha256": "0" * 64}]}).encode(),
            json.dumps({"format": 1, "version": "0.1.1", "model": "nspanel-pro-86", "parts": [{"file": "k", "size": 1, "sha256": "0" * 64}] * 2}).encode(),
        ]
        for raw in bad:
            with self.subTest(raw=raw[:60]):
                with self.assertRaises(pkg.PackageError):
                    pkg.parse_manifest(raw)

    def test_offer_reasons(self) -> None:
        info = pkg.parse_manifest(manifest_bytes()).info()
        self.assertIsNone(pkg.offer_reason(info, "0.1.0", "0.1.0"))
        self.assertIn("integration 0.1.0 or later", pkg.offer_reason(info, "0.1.0", "0.0.9"))
        self.assertIn("Install 0.1.0 first", pkg.offer_reason(info, "0.0.9", "0.1.0"))
        # min_from compares only the numbers, as the panel does: a pre-release of 0.1.0 may have it too
        self.assertIsNone(pkg.offer_reason(info, "0.1.0-rc.1", "0.1.0"))
        self.assertIn("Install 0.1.0 first", pkg.offer_reason(info, "0.0.9-rc.1", "0.1.0"))
        self.assertIn("another panel model", pkg.offer_reason({**info, "model": "other"}, "0.1.0", "0.1.0"))
        # an integration or panel version that is not a version (a development build) does not block
        self.assertIsNone(pkg.offer_reason(info, "dev", "dev"))


@needs_crypto
class Signatures(unittest.TestCase):
    def test_good_bad_other(self) -> None:
        private, public = new_key()
        _other_private, other = new_key()
        raw = manifest_bytes()
        sig = private.sign(raw)
        self.assertEqual(pkg.signer(raw, sig, {"release": public}), "release")
        self.assertEqual(pkg.signer(raw, sig, {"other": other, "release": public}), "release")
        # base64 keys work as well as hex
        self.assertEqual(pkg.signer(raw, sig, {"b64": base64.b64encode(bytes.fromhex(public)).decode()}), "b64")
        # a changed manifest, another key, a short signature, a broken key
        self.assertIsNone(pkg.signer(raw + b" ", sig, {"release": public}))
        self.assertIsNone(pkg.signer(raw, sig, {"other": other}))
        self.assertIsNone(pkg.signer(raw, sig[:63], {"release": public}))
        self.assertIsNone(pkg.signer(raw, sig, {"broken": "nothex"}))
        self.assertIsNone(pkg.signer(raw, sig, {}))


class Unpacking(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def write(self, data: bytes) -> str:
        path = os.path.join(self.tmp.name, "p.tar")
        with open(path, "wb") as f:
            f.write(data)
        return path

    def dest(self) -> str:
        return os.path.join(self.tmp.name, "out")

    def test_unpacked(self) -> None:
        m = pkg.unpack(self.write(package()), self.dest())
        self.assertEqual(m.version, "0.1.1")
        for name, body in PARTS.items():
            self.assertEqual(Path(self.dest(), name).read_bytes(), body)
        self.assertEqual(Path(self.dest(), "manifest.json").read_bytes(), manifest_bytes())
        self.assertEqual(pkg.read_unpacked(self.dest()).version, "0.1.1")
        self.assertFalse(os.path.exists(self.dest() + ".partial"))

    def test_dot_slash_names_and_folders(self) -> None:
        raw = manifest_bytes()
        members = [("./manifest.json", raw), ("./manifest.sig", b"\0" * 64), ("docs/readme.txt", b"ignored")]
        members += [(f"./{n}", b) for n, b in PARTS.items()]
        pkg.unpack(self.write(tar_bytes(members)), self.dest())
        self.assertFalse(os.path.exists(os.path.join(self.dest(), "readme.txt")))

    def test_damaged_part(self) -> None:
        parts = dict(PARTS)
        raw = manifest_bytes(parts=parts)
        parts["kernel.bin"] = b"X" * len(parts["kernel.bin"])
        with self.assertRaisesRegex(pkg.PackageError, "kernel.bin .*damaged"):
            pkg.unpack(self.write(package(raw=raw, parts=parts)), self.dest())
        self.assertFalse(os.path.exists(self.dest()))
        self.assertFalse(os.path.exists(self.dest() + ".partial"))

    def test_missing_and_resized(self) -> None:
        raw = manifest_bytes()
        short = {k: v for k, v in PARTS.items() if k != "ramdisk.cpio.xz"}
        with self.assertRaisesRegex(pkg.PackageError, "lacks ramdisk.cpio.xz"):
            pkg.unpack(self.write(package(raw=raw, parts=short)), self.dest())
        resized = {**PARTS, "ramdisk.cpio.xz": b"R" * 10}
        with self.assertRaisesRegex(pkg.PackageError, "another size"):
            pkg.unpack(self.write(package(raw=raw, parts=resized)), self.dest())

    def test_not_a_package(self) -> None:
        with self.assertRaisesRegex(pkg.PackageError, "not a plain tar"):
            pkg.unpack(self.write(b"PK\x03\x04 a zip"), self.dest())
        with self.assertRaisesRegex(pkg.PackageError, "manifest.json is missing"):
            pkg.unpack(self.write(tar_bytes(list(PARTS.items()))), self.dest())
        with self.assertRaisesRegex(pkg.PackageError, "64 bytes"):
            pkg.unpack(self.write(package(signature=b"short")), self.dest())
        twice = tar_bytes([("manifest.json", manifest_bytes()), ("manifest.json", manifest_bytes())])
        with self.assertRaisesRegex(pkg.PackageError, "twice"):
            pkg.unpack(self.write(twice), self.dest())
        gz = io.BytesIO()
        with tarfile.open(fileobj=gz, mode="w:gz") as tar:
            info = tarfile.TarInfo("manifest.json")
            info.size = 2
            tar.addfile(info, io.BytesIO(b"{}"))
        with self.assertRaisesRegex(pkg.PackageError, "not a plain tar"):
            pkg.unpack(self.write(gz.getvalue()), self.dest())

    def test_check_refuses_before_any_part(self) -> None:
        def refuse(_m: object, _s: bytes) -> None:
            raise pkg.PackageError("no")

        with self.assertRaisesRegex(pkg.PackageError, "no"):
            pkg.unpack(self.write(package()), self.dest(), refuse)
        self.assertFalse(os.path.exists(self.dest()))
        self.assertFalse(os.path.exists(self.dest() + ".partial"))

    @needs_crypto
    def test_check_with_signature(self) -> None:
        private, public = new_key()
        _other, other = new_key()

        def trusted(keys: dict[str, str]):
            def check(m: object, sig: bytes) -> None:
                if pkg.signer(m.raw, sig, keys) is None:
                    raise pkg.PackageError("not signed with a trusted key")

            return check

        path = self.write(package(private))
        with self.assertRaisesRegex(pkg.PackageError, "trusted"):
            pkg.unpack(path, self.dest(), trusted({"other": other}))
        self.assertEqual(pkg.unpack(path, self.dest(), trusted({"release": public})).version, "0.1.1")

    def test_read_unpacked_checks_sizes(self) -> None:
        pkg.unpack(self.write(package()), self.dest())
        with open(os.path.join(self.dest(), "kernel.bin"), "ab") as f:
            f.write(b"!")
        self.assertIsNone(pkg.read_unpacked(self.dest()))
        self.assertIsNone(pkg.read_unpacked(os.path.join(self.tmp.name, "nothing")))


class Heads(unittest.TestCase):
    def test_first_members(self) -> None:
        found = pkg.head_files(package()[:4096])
        self.assertEqual(found, {"manifest.json": manifest_bytes(), "manifest.sig": b"\0" * 64})

    def test_signed_by_the_tool(self) -> None:
        # the signature comes last: only the manifest is in the first bytes, and the whole package unpacks
        data = package(sig_last=True)
        self.assertEqual(pkg.head_files(data[:4096]), {"manifest.json": manifest_bytes()})
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "p.tar")
            with open(path, "wb") as f:
                f.write(data)
            self.assertEqual(pkg.unpack(path, os.path.join(tmp, "out")).version, "0.1.1")

    def test_not_first_or_cut(self) -> None:
        self.assertEqual(pkg.head_files(package(manifest_first=False)[:4096]), {})
        # cut inside the manifest
        self.assertEqual(pkg.head_files(package()[:700]), {})
        self.assertEqual(pkg.head_files(b""), {})
        self.assertEqual(pkg.head_files(b"x" * 1024), {})


class Reports(unittest.TestCase):
    def test_cleaned(self) -> None:
        key = "ab" * 32
        r = pkg.clean_report({
            "installed": "0.1.0", "slot": "recovery", "slots": {"recovery": "0.1.0", "boot": "0.0.9", "other": "x"},
            "android_kept": False, "state": "downloading", "target": "0.1.1", "progress": 140.7, "error": None,
            "rollback_available": True, "free_bytes": 123,
            "keys": [{"name": "release", "ed25519": base64.b64encode(bytes.fromhex(key)).decode()}, key, key.upper(), "junk", 5, {"name": "x"}],
        })
        self.assertEqual(r["slots"], {"recovery": "0.1.0", "boot": "0.0.9"})
        self.assertEqual(r["progress"], 100)
        self.assertEqual(r["keys"], [key])
        self.assertTrue(r["rollback_available"])

    def test_odd_values(self) -> None:
        r = pkg.clean_report({"state": "exploding", "slot": "system", "slots": None, "progress": True, "free_bytes": -1, "rollback_available": "yes", "keys": "x"})
        self.assertEqual((r["state"], r["slot"], r["slots"], r["progress"], r["free_bytes"], r["rollback_available"], r["keys"]),
                         ("idle", None, None, None, None, False, []))


if __name__ == "__main__":
    unittest.main()
