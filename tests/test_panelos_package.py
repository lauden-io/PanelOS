"""Update packages (tools/panelos_package.py): build, keys, signing, checks.

Runs with python3 -m unittest discover -s tests; needs the Python package `cryptography` (skipped without it).

Every key here is a throwaway made in the test (fixed seeds, never a real signing key). The fixture in
app/src/testdata/update is a package's manifest and signature made with the seed-7 key: the panel's own tests
(app/src/update_pkg.rs) read it, so the Python builder and the panel agree on the format and the signature.
"""

from __future__ import annotations

import importlib.util
import io
import json
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("panelos_package", ROOT / "tools" / "panelos_package.py")
pp = importlib.util.module_from_spec(_spec)
sys.modules["panelos_package"] = pp
_spec.loader.exec_module(pp)

try:
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric import ed25519
except ImportError:  # pragma: no cover
    ed25519 = None

FIXTURE = ROOT / "app" / "src" / "testdata" / "update"
CMDLINE = "console=ttyS2,1500000n8 panic=10 gpt rdinit=/init"


def seed_key(seed: int):
    return ed25519.Ed25519PrivateKey.from_private_bytes(bytes([seed]) * 32)


def write_parts(d: Path, tag: bytes = b"") -> dict[str, Path]:
    files = {}
    for name, file, _ in pp.PARTS:
        p = d / f"src-{file}"
        p.write_bytes(name.encode() + tag)
        files[name] = p
    return files


@unittest.skipIf(ed25519 is None, "needs cryptography")
class PackageTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.d = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def build(self, version="0.1.1", tag=b""):
        files = write_parts(self.d, tag)
        return pp.build(self.d / "out", version, files, CMDLINE, "0.1.0", "0.1.0", "2026-12-01")

    def test_build_lists_every_part(self):
        tar = self.build()
        self.assertEqual(tar.name, "panelos-0.1.1-nspanel-pro-86.tar")
        manifest, sig, members = pp.read_package(tar)
        self.assertIsNone(sig)
        m = pp.check_manifest(manifest)
        pp.check_parts(m, members)
        self.assertEqual([p["file"] for p in m["parts"]], ["kernel.bin", "ramdisk.cpio.xz", "panelos-ui.squashfs", "panelos-web.squashfs"])
        ident = pp.boot_id(m["parts"][0]["sha256"], m["parts"][1]["sha256"])
        self.assertEqual(m["boot"]["cmdline"], f"{CMDLINE} panelos.id={ident}")
        self.assertEqual(m["boot"]["page_size"], 2048)
        with tarfile.open(tar) as t:
            # Home Assistant reads the manifest from the tar's first 256 KiB (a Range request)
            first = t.getmembers()[0]
            self.assertEqual(first.name, "manifest.json")
            self.assertLess(first.offset_data + first.size, 256 * 1024)

    def test_boot_id_matches_the_panel(self):
        # the same vector as app/src/update_pkg.rs boot_ids()
        self.assertEqual(pp.boot_id("a" * 64, "b" * 64), "fa0dafbf43f1f551")

    def test_an_old_id_on_the_command_line_is_replaced(self):
        self.assertEqual(pp.with_boot_id("a panelos.id=0000000000000000 b", "1111111111111111"), "a b panelos.id=1111111111111111")

    def test_refused_inputs(self):
        files = write_parts(self.d)
        for version in ("0.1", "v0.1.0", "0.1.0-a-very-long-pre"):
            with self.assertRaises(pp.PackageError):
                pp.build(self.d / "o", version, files, CMDLINE, "0.1.0", "0.1.0", "x")
        with self.assertRaises(pp.PackageError):
            pp.build(self.d / "o", "0.1.1", files, "console=ttyS2", "0.1.0", "0.1.0", "x")
        files["kernel"].write_bytes(b"")
        with self.assertRaises(pp.PackageError):
            pp.build(self.d / "o", "0.1.1", files, CMDLINE, "0.1.0", "0.1.0", "x")

    def test_sign_and_verify(self):
        tar = self.build()
        release, backup, other = seed_key(1), seed_key(2), seed_key(3)
        keys = {}
        for name, k in (("release", release), ("backup", backup)):
            p = self.d / f"{name}.pem"
            p.write_bytes(k.public_key().public_bytes(serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo))
            keys[name] = p
        manifest, _, _ = pp.read_package(tar)
        pp.add_signature(tar, pp.sign_bytes(manifest, backup))
        m, name = pp.verify(tar, [keys["release"], keys["backup"]])
        self.assertEqual((m["version"], name), ("0.1.1", "backup"))
        self.assertEqual((tar.parent / "manifest.sig").read_bytes(), pp.read_package(tar)[1])
        with self.assertRaises(pp.PackageError):
            pp.add_signature(tar, b"\0" * 64)
        # another key only
        with self.assertRaises(pp.PackageError):
            pp.verify(tar, [keys["release"]])
        # signed by a key nobody trusts
        tar2 = self.build("0.1.2", b"2")
        pp.add_signature(tar2, pp.sign_bytes(pp.read_package(tar2)[0], other))
        with self.assertRaises(pp.PackageError):
            pp.verify(tar2, list(keys.values()))

    def test_a_changed_part_or_manifest_is_caught(self):
        tar = self.build()
        manifest, _, members = pp.read_package(tar)
        m = json.loads(manifest)
        members["panelos-ui.squashfs"] = (members["panelos-ui.squashfs"][0], "0" * 64)
        with self.assertRaises(pp.PackageError):
            pp.check_parts(m, members)
        members.pop("panelos-ui.squashfs")
        with self.assertRaises(pp.PackageError):
            pp.check_parts(m, members)
        key = seed_key(1)
        sig = pp.sign_bytes(manifest, key)
        changed = manifest.replace(b'"0.1.1"', b'"0.1.9"')
        with self.assertRaises(pp.PackageError):
            pp.verify_signature(changed, sig, {"release": key.public_key()})
        self.assertEqual(pp.verify_signature(manifest, sig, {"release": key.public_key()}), "release")

    def test_keygen_writes_a_protected_private_key(self):
        priv, pub = pp.keygen(self.d / "keys", "test", b"a throwaway passphrase")
        self.assertIn(b"ENCRYPTED PRIVATE KEY", priv.read_bytes())
        self.assertEqual(priv.stat().st_mode & 0o777, 0o600)
        key = pp.load_private(priv, b"a throwaway passphrase")
        self.assertEqual(pp.key_id(key.public_key()), pp.key_id(pp.load_public(pub)))
        with self.assertRaises(pp.PackageError):
            pp.load_private(priv, b"wrong")
        with self.assertRaises(pp.PackageError):
            pp.keygen(self.d / "keys", "test", b"again")
        with self.assertRaises(pp.PackageError):
            pp.keygen(self.d / "keys", "Bad Name", b"x")

    def test_the_passphrase_only_from_a_terminal(self):
        with mock.patch.object(sys, "stdin", io.StringIO("secret\n")):
            with self.assertRaises(pp.PackageError):
                pp._ask_passphrase(twice=False)

    def test_the_panel_fixture_is_current(self):
        """app/src/testdata/update/manifest.json: the parts below, built and signed with the seed-7 key."""
        d = self.d / "fixture"
        d.mkdir()
        files = {}
        for name, file, _ in pp.PARTS:
            p = d / file
            p.write_bytes(f"{name} of 0.1.1\n".encode())
            files[name] = p
        tar = pp.build(d / "out", "0.1.1", files, CMDLINE, "0.1.0", "0.1.0", "2026-12-01")
        manifest, _, _ = pp.read_package(tar)
        sig = pp.sign_bytes(manifest, seed_key(7))
        self.assertEqual((FIXTURE / "manifest.json").read_bytes(), manifest, "regenerate: python3 tests/test_panelos_package.py --fixture")
        self.assertEqual((FIXTURE / "manifest.sig").read_bytes(), sig)


def write_fixture() -> None:
    """Writes app/src/testdata/update (the panel's tests read it)."""
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        files = {}
        for name, file, _ in pp.PARTS:
            p = d / file
            p.write_bytes(f"{name} of 0.1.1\n".encode())
            files[name] = p
        tar = pp.build(d / "out", "0.1.1", files, CMDLINE, "0.1.0", "0.1.0", "2026-12-01")
        manifest, _, _ = pp.read_package(tar)
        FIXTURE.mkdir(parents=True, exist_ok=True)
        (FIXTURE / "manifest.json").write_bytes(manifest)
        (FIXTURE / "manifest.sig").write_bytes(pp.sign_bytes(manifest, seed_key(7)))
        for name, file, _ in pp.PARTS:
            (FIXTURE / file).write_bytes(files[name].read_bytes())


if __name__ == "__main__":
    if sys.argv[1:] == ["--fixture"]:
        write_fixture()
    else:
        unittest.main()
