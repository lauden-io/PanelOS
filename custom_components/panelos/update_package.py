"""PanelOS update packages: the manifest, its signature and the parts.

Nothing from Home Assistant here, so the tests on a PC run it (``tests/test_update_package.py``).

A package is a plain tar, ``panelos-<version>-<model>.tar``, holding ``manifest.json`` (its first member),
``manifest.sig`` and the parts the manifest lists (``tools/panelos_package.py`` builds and signs them).
``manifest.sig`` is an ed25519 signature (64 bytes, raw) over the exact bytes of ``manifest.json``.
The manifest: ``format`` 1, ``version``, ``model``, ``min_from`` (the oldest version that may update to it),
``min_integration`` (the oldest PanelOS integration that may offer it), ``released`` and per part ``name``, ``file``,
``size`` and ``sha256``; the boot image fields the panel needs are passed on untouched.

The integration checks a package only to refuse a bad one early; the panel checks it again and is the authority.
A panel's update report (``update`` in ``panelos/report``) is cleaned here too (``clean_report``).
"""

from __future__ import annotations

import base64
import binascii
from collections.abc import Callable, Mapping
from dataclasses import dataclass
import hashlib
import io
import json
import os
import re
import shutil
import tarfile

MODEL = "nspanel-pro-86"
MANIFEST = "manifest.json"
SIGNATURE = "manifest.sig"
FORMAT = 1
SIGNATURE_BYTES = 64
MANIFEST_MAX = 64 * 1024
PARTS_MAX = 16
PART_MAX = 512 * 1024 * 1024

_VERSION = re.compile(r"^(\d{1,4})\.(\d{1,4})\.(\d{1,4})(?:-([0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*))?$")
_FILE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
_SHA256 = re.compile(r"^[0-9a-f]{64}$")
_CHUNK = 1024 * 1024


class PackageError(Exception):
    """A package that cannot be used; the message says why, in plain words."""


def valid_version(value: object) -> bool:
    return isinstance(value, str) and len(value) <= 32 and _VERSION.match(value) is not None


def version_key(value: str) -> tuple:
    """A version as something to compare: x.y.z, and a version with a suffix (0.1.0-rc.1, 0.1.0-dev) before the
    version without it; the suffix's parts compare as numbers when they are numbers, numbers before words."""
    m = _VERSION.match(value or "")
    if m is None:
        raise ValueError(f"not a version: {value!r}")
    core = (int(m[1]), int(m[2]), int(m[3]))
    if m[4] is None:
        return (core, 1, ())
    parts = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in re.split(r"[.-]", m[4]))
    return (core, 0, parts)


def is_newer(version: str, than: str | None) -> bool:
    """Whether `version` is newer than `than` (any version is newer than none or than one that is not a version)."""
    if not valid_version(than):
        return valid_version(version)
    return valid_version(version) and version_key(version) > version_key(than)


def is_prerelease(version: str) -> bool:
    """Whether a version is a pre-release: one with a suffix (0.1.0-rc.1)."""
    m = _VERSION.match(version or "")
    return m is not None and m[4] is not None


def package_name(version: str, model: str = MODEL) -> str:
    return f"panelos-{version}-{model}.tar"


def name_version(name: str, model: str = MODEL) -> str | None:
    """The version in a package's file name, None when the name is not one of a package for this model."""
    base, prefix, suffix = os.path.basename(name or ""), "panelos-", f"-{model}.tar"
    if not base.startswith(prefix) or not base.endswith(suffix):
        return None
    version = base[len(prefix) : -len(suffix)]
    return version if valid_version(version) else None


@dataclass(frozen=True)
class Part:
    name: str
    file: str
    size: int
    sha256: str


@dataclass(frozen=True)
class Manifest:
    version: str
    model: str
    min_from: str | None
    min_integration: str | None
    released: str
    parts: tuple[Part, ...]
    raw: bytes

    def files(self) -> dict[str, int]:
        """Every file a panel may fetch of this package (name → size), the manifest and its signature too."""
        files = {part.file: part.size for part in self.parts}
        files[MANIFEST] = len(self.raw)
        files[SIGNATURE] = SIGNATURE_BYTES
        return files

    @property
    def size(self) -> int:
        return sum(part.size for part in self.parts)

    def info(self) -> dict[str, object]:
        """What the integration keeps of it (to tell whether a panel may have it, and to show it)."""
        return {
            "version": self.version,
            "model": self.model,
            "min_from": self.min_from,
            "min_integration": self.min_integration,
            "released": self.released,
            "size": self.size,
        }


def parse_manifest(raw: bytes) -> Manifest:
    """The manifest from its bytes; PackageError when it is not one this integration can use."""
    if len(raw) > MANIFEST_MAX:
        raise PackageError("The package's manifest is too large.")
    try:
        data = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as err:
        raise PackageError("The package's manifest is not valid JSON.") from err
    if not isinstance(data, dict):
        raise PackageError("The package's manifest is not valid.")
    if data.get("format") != FORMAT:
        raise PackageError(f"The package's manifest has format {data.get('format')!r}; this integration reads format {FORMAT}. Update the integration.")
    version = data.get("version")
    if not valid_version(version):
        raise PackageError("The package's manifest has no valid version.")
    model = data.get("model")
    if not isinstance(model, str) or not model or len(model) > 40:
        raise PackageError("The package's manifest names no panel model.")
    limits: dict[str, str | None] = {}
    for key in ("min_from", "min_integration"):
        value = data.get(key)
        if value is not None and not valid_version(value):
            raise PackageError(f"The package's manifest has an invalid {key}.")
        limits[key] = value
    released = data.get("released")
    released = released[:32] if isinstance(released, str) else ""
    parts_in = data.get("parts")
    if not isinstance(parts_in, list) or not 1 <= len(parts_in) <= PARTS_MAX:
        raise PackageError("The package's manifest lists no parts.")
    parts: list[Part] = []
    for item in parts_in:
        if not isinstance(item, dict):
            raise PackageError("The package's manifest has an invalid part.")
        file, size, digest = item.get("file"), item.get("size"), item.get("sha256")
        name = item.get("name") if isinstance(item.get("name"), str) else file
        if not isinstance(file, str) or not _FILE.match(file) or file in (MANIFEST, SIGNATURE):
            raise PackageError("The package's manifest has a part with an invalid file name.")
        if isinstance(size, bool) or not isinstance(size, int) or not 0 < size <= PART_MAX:
            raise PackageError(f"The package's manifest has an invalid size for {file}.")
        if not isinstance(digest, str) or not _SHA256.match(digest.lower()):
            raise PackageError(f"The package's manifest has an invalid checksum for {file}.")
        if any(p.file == file for p in parts):
            raise PackageError(f"The package's manifest lists {file} twice.")
        parts.append(Part(str(name)[:40], file, size, digest.lower()))
    return Manifest(version, model, limits["min_from"], limits["min_integration"], released, tuple(parts), bytes(raw))


def public_key(text: str) -> bytes:
    """A raw ed25519 public key (32 bytes) from 64 hex digits or base64; ValueError when it is neither."""
    text = (text or "").strip()
    if re.fullmatch(r"[0-9a-fA-F]{64}", text):
        return bytes.fromhex(text)
    try:
        raw = base64.b64decode(text, validate=True)
    except (binascii.Error, ValueError) as err:
        raise ValueError("not a public key") from err
    if len(raw) != 32:
        raise ValueError("not a public key")
    return raw


def signer(raw: bytes, signature: bytes, keys: Mapping[str, str]) -> str | None:
    """The name of the key (of `keys`, name → public key) whose signature `signature` is over `raw`; None for none."""
    from cryptography.exceptions import InvalidSignature  # noqa: PLC0415
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey  # noqa: PLC0415

    if len(signature) != SIGNATURE_BYTES:
        return None
    for name, text in keys.items():
        try:
            key = Ed25519PublicKey.from_public_bytes(public_key(text))
        except ValueError:
            continue
        try:
            key.verify(signature, raw)
        except InvalidSignature:
            continue
        return name
    return None


def integration_reason(info: Mapping[str, object], integration: str | None) -> str | None:
    """Why this integration may not offer the package (`Manifest.info()`): it needs a newer one. None when it may."""
    least, version = info.get("min_integration"), info.get("version")
    if isinstance(least, str) and valid_version(least) and valid_version(integration) and version_key(integration) < version_key(least):
        return f"PanelOS {version} needs the PanelOS integration {least} or later (this one is {integration}). Update the integration first."
    return None


def offer_reason(info: Mapping[str, object], installed: str | None, integration: str | None, model: str = MODEL) -> str | None:
    """Why the package (`Manifest.info()`) may not be offered to a panel running `installed` with this integration
    version; None when it may (whether it is newer is not asked here)."""
    version = info.get("version")
    if info.get("model") != model:
        return f"PanelOS {version} is for another panel model ({info.get('model')})."
    if reason := integration_reason(info, integration):
        return reason
    # only the numbers count, as on the panel: a pre-release of a version (0.1.0-rc.1) updates where the version may
    least = info.get("min_from")
    if isinstance(least, str) and valid_version(least) and valid_version(installed) and version_key(installed)[0] < version_key(least)[0]:
        return f"PanelOS {version} updates PanelOS {least} or later; this panel runs {installed}. Install {least} first."
    return None


def _flat(name: str) -> str | None:
    """A member's name in a flat package ("./x" is "x"); None for anything in a folder."""
    while name.startswith("./"):
        name = name[2:]
    return name if name and "/" not in name and name not in (".", "..") else None


def head_files(data: bytes) -> dict[str, bytes]:
    """The manifest and its signature as far as they lie wholly in the first bytes of a package (the manifest is its
    first member; the signature, added last when the package is signed, mostly is not there)."""
    found: dict[str, bytes] = {}
    try:
        tar = tarfile.open(fileobj=io.BytesIO(data), mode="r:")  # noqa: SIM115
    except (tarfile.TarError, EOFError, OSError):
        return found
    try:
        while len(found) < 2:
            try:
                member = tar.next()
            except (tarfile.TarError, EOFError, OSError):
                break
            if member is None:
                break
            name = _flat(member.name)
            if name not in (MANIFEST, SIGNATURE) or not member.isfile():
                continue
            end = member.offset_data + member.size
            if end > len(data) or member.size > MANIFEST_MAX:
                break
            found[name] = data[member.offset_data:end]
    finally:
        tar.close()
    return found


def unpack(tar_path: str, dest: str, check: Callable[[Manifest, bytes], None] | None = None) -> Manifest:
    """Unpack a package into the folder `dest` (made here; it must not exist): the manifest, its signature and every
    part it lists, each checked against its size and checksum. `check(manifest, signature)` may refuse the package
    (PackageError) before any part is written. Blocking."""
    partial = f"{dest}.partial"
    shutil.rmtree(partial, ignore_errors=True)
    try:
        tar = tarfile.open(tar_path, mode="r:")  # noqa: SIM115
    except (tarfile.TarError, OSError) as err:
        raise PackageError("This is not a PanelOS package (not a plain tar file).") from err
    try:
        members: dict[str, tarfile.TarInfo] = {}
        try:
            for member in tar:
                name = _flat(member.name)
                if name is None or not member.isfile():
                    continue
                if name in members:
                    raise PackageError(f"The package holds {name} twice.")
                members[name] = member
        except (tarfile.TarError, OSError) as err:
            raise PackageError("The package is damaged (the tar file ends early or is not valid).") from err

        def read_small(name: str) -> bytes:
            member = members.get(name)
            if member is None:
                raise PackageError(f"This is not a PanelOS package ({name} is missing).")
            if member.size > MANIFEST_MAX:
                raise PackageError(f"The package's {name} is too large.")
            handle = tar.extractfile(member)
            return handle.read() if handle else b""

        manifest = parse_manifest(read_small(MANIFEST))
        signature = read_small(SIGNATURE)
        if len(signature) != SIGNATURE_BYTES:
            raise PackageError("The package's signature is not an ed25519 signature (64 bytes).")
        if check is not None:
            check(manifest, signature)
        os.makedirs(partial)
        for part in manifest.parts:
            member = members.get(part.file)
            if member is None:
                raise PackageError(f"The package lacks {part.file}, which its manifest lists.")
            if member.size != part.size:
                raise PackageError(f"{part.file} in the package has another size than its manifest says.")
            digest = hashlib.sha256()
            source = tar.extractfile(member)
            if source is None:
                raise PackageError(f"{part.file} in the package cannot be read.")
            with open(os.path.join(partial, part.file), "wb") as target:
                while chunk := source.read(_CHUNK):
                    digest.update(chunk)
                    target.write(chunk)
            if digest.hexdigest() != part.sha256:
                raise PackageError(f"{part.file} in the package is damaged (its checksum does not match the manifest).")
        with open(os.path.join(partial, MANIFEST), "wb") as f:
            f.write(manifest.raw)
        with open(os.path.join(partial, SIGNATURE), "wb") as f:
            f.write(signature)
        if os.path.exists(dest):
            raise PackageError(f"PanelOS {manifest.version} is unpacked already.")
        os.replace(partial, dest)
        return manifest
    except BaseException:
        shutil.rmtree(partial, ignore_errors=True)
        raise
    finally:
        tar.close()


# What a panel reports of its updates (`update` in panelos/report).
STATES = ("idle", "downloading", "verifying", "writing", "ready_to_restart", "restarting", "testing", "installed", "failed", "repairing")
SLOTS = ("recovery", "boot")
_KEYS_MAX = 8


def _short(value: object, most: int) -> str | None:
    return value[:most] if isinstance(value, str) and value else None


def clean_report(value: dict) -> dict:
    """A panel's update report with only the fields the integration uses, each checked (an unknown state is idle)."""
    slots = value.get("slots")
    progress = value.get("progress")
    free = value.get("free_bytes")
    keys: list[str] = []
    reported = value.get("keys") if isinstance(value.get("keys"), list) else []
    for item in reported[: _KEYS_MAX * 2]:
        # {"name": "release", "ed25519": "<base64 of the 32 raw bytes>"}, or the key alone
        text = item.get("ed25519") if isinstance(item, dict) else item
        try:
            key = public_key(text).hex() if isinstance(text, str) else None
        except ValueError:
            key = None
        if key and key not in keys:
            keys.append(key)
    return {
        "installed": _short(value.get("installed"), 32),
        "slot": value.get("slot") if value.get("slot") in SLOTS else None,
        "slots": {slot: _short(slots.get(slot), 32) for slot in SLOTS} if isinstance(slots, dict) else None,
        "android_kept": value.get("android_kept") is True,
        "state": value.get("state") if value.get("state") in STATES else "idle",
        "target": _short(value.get("target"), 32),
        "progress": max(0, min(100, int(progress))) if isinstance(progress, (int, float)) and not isinstance(progress, bool) else None,
        "error": _short(value.get("error"), 300),
        "rollback_available": value.get("rollback_available") is True,
        "free_bytes": int(free) if isinstance(free, (int, float)) and not isinstance(free, bool) and free >= 0 else None,
        # the public keys the panel trusts (optional): a package built by its user is checked against them
        "keys": keys[:_KEYS_MAX],
        # how the update that waits restarts, and the latest choice on the panel (optional, PanelOS 0.1.0 and later)
        "restart": _restart(value.get("restart")),
        "choice": _choice(value.get("choice")),
        # the last stage found the version's system running already: nothing was installed (optional, 0.1.0 and later)
        "same_image": _same_image(value.get("same_image")),
        # how often the app crashed and started again since an update's restart (optional, 0.1.0 and later): a problem
        # the panel reports while the update is under way
        "crashes": _count(value.get("crashes")),
    }


CARDS = ("countdown", "ask")
CHOICES = ("now", "later", "timeout", "set", "time", "unasked")


def _epoch(value: object) -> int | None:
    return int(value) if isinstance(value, (int, float)) and not isinstance(value, bool) and 0 < value < 2**40 else None


def _restart(value: object) -> dict | None:
    """The panel's plan for the restart: its card, a picked time (seconds since the epoch, and where it was picked), a
    postponement ("off": only Home Assistant restarts it; "window": the next window)."""
    if not isinstance(value, dict):
        return None
    return {
        "card": value.get("card") if value.get("card") in CARDS else None,
        "at": _epoch(value.get("at")),
        "picked": value.get("picked") if value.get("picked") in ("panel", "ha") else None,
        "postponed": value.get("postponed") if value.get("postponed") in ("off", "window") else None,
    }


def _count(value: object) -> int | None:
    return min(int(value), 9999) if isinstance(value, int) and not isinstance(value, bool) and value >= 0 else None


def _same_image(value: object) -> dict | None:
    """The version whose system the panel found running already when it was to install it, and when (seconds since
    the epoch): each such stage once in the update history."""
    if not isinstance(value, dict):
        return None
    version = _short(value.get("version"), 32)
    when = _epoch(value.get("time"))
    return {"version": version, "time": when} if version and when else None


def _choice(value: object) -> dict | None:
    """The latest choice on the panel (numbered per update), for the update history."""
    if not isinstance(value, dict) or value.get("what") not in CHOICES:
        return None
    number = value.get("id")
    if not isinstance(number, int) or isinstance(number, bool) or number < 0:
        return None
    return {
        "id": number,
        "what": value["what"],
        "card": value.get("card") if value.get("card") in CARDS else None,
        "at": _epoch(value.get("at")),
        "time": _epoch(value.get("time")),
    }


def read_unpacked(folder: str) -> Manifest | None:
    """The manifest of an unpacked package, None when the folder does not hold one with every part at its size."""
    try:
        with open(os.path.join(folder, MANIFEST), "rb") as f:
            manifest = parse_manifest(f.read())
        if os.path.getsize(os.path.join(folder, SIGNATURE)) != SIGNATURE_BYTES:
            return None
        for part in manifest.parts:
            if os.path.getsize(os.path.join(folder, part.file)) != part.size:
                return None
    except (OSError, PackageError):
        return None
    return manifest
