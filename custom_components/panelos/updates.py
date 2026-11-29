"""Updates of the panels' system from Home Assistant (PanelOS 0.1.0 and later).

Where the packages come from:

* the project's releases on GitHub (``GITHUB_REPO``): looked at every 6 hours and when asked, with Home Assistant's
  own web session and no login (GitHub allows 60 such requests an hour per address); pre-releases only while that
  option is on. A release's package (``panelos-<version>-nspanel-pro-86.tar``) is downloaded when a panel is to
  install it; its manifest is read from the package's first bytes beforehand when it lies there, so a package a panel
  may not have is not offered;
* a package built by its user: uploaded on the PanelOS page (``POST /api/panelos/update/upload``, administrators) or
  put into ``/config/panelos/updates/``, from where it is taken in (and removed once taken in).

Every package is checked (``update_package.py``) and unpacked into Home Assistant's cache folder
(``/config/.cache/panelos/updates/<version>/``), which Home Assistant's backups leave out. What no panel may need any
more goes: kept are each panel's running and previous version, the version it is installing and the newest one
offered to it, and the newest package of each source.

The panels fetch the parts with ``GET /api/panelos/update/<version>/<file>`` (their own login; Range requests resume).
Each panel reports ``update`` in ``panelos/report`` (its slots, state, progress, error, the keys it trusts, how the
update that waits restarts and the latest choice on its card); the commands go on its subscription as
``{"update": {"action": "stage" | "restart" | "rollback" | "cancel", "version": …, "files_url":
"/api/panelos/update/<version>/", "when": "now" | "quiet"}}``. A restart may carry ``card`` ("countdown": the panel's
15 s countdown card at a quiet moment, then the restart by itself; "ask": its question, whose "later" picks a day and a
time), ``within`` (the seconds left of a time window) or ``at`` (a restart time picked here, seconds since the epoch).
Home Assistant's Restart now is ``when: "now"``: at once, no card.

Reboot to Android (``{"update": {"action": "android"}}``, the PanelOS page, administrators) only for a panel that keeps
the stock Android and is not busy with an update: a copy of the panel's own settings is kept first (``panel.py``,
given back after a new install), then the panel clears its boot command and restarts into Android. The stock firmware
removes PanelOS from the panel when it starts.

Automatic updates per panel: off (an install started here restarts after the countdown card; its "later" leaves the
restart to Restart now here), at a time picked (downloaded by itself, then the panel asks), in a time window
(downloaded by itself, the countdown card at a quiet moment in the window; "later" waits for the next window). Each
panel's update history keeps what was offered, installed, chosen on the panel, restarted and failed (the last 100).
"""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from datetime import datetime, timedelta
import hashlib
import logging
import os
import secrets
import shutil
import time
from typing import Any

import aiohttp
from aiohttp import web
import voluptuous as vol

from homeassistant.components import persistent_notification, websocket_api
from homeassistant.components.http import HomeAssistantView
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import EVENT_HOMEASSISTANT_STOP
from homeassistant.core import CALLBACK_TYPE, HomeAssistant, callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.aiohttp_client import async_get_clientsession
from homeassistant.helpers.dispatcher import async_dispatcher_send
from homeassistant.helpers.event import async_call_later, async_track_time_interval
from homeassistant.helpers.storage import Store
from homeassistant.loader import async_get_integration
from homeassistant.util import dt as dt_util

from . import update_package as pkg
from .const import AUTO_UPDATE_MODES, CONF_AUTO_UPDATE, DEFAULT_AUTO_UPDATE, DOMAIN, SIGNAL_PAGE, SIGNAL_UPDATE_COMMAND, SIGNAL_UPDATES, update_notification_id
from .panel import Panel, panel_config, panel_user, reported_user
from .update_keys import RELEASE_KEYS

_LOGGER = logging.getLogger(__name__)

GITHUB_REPO = "lauden-io/PanelOS"
RELEASES_URL = f"https://api.github.com/repos/{GITHUB_REPO}/releases?per_page=20"
DOWNLOAD_PREFIX = f"https://github.com/{GITHUB_REPO}/releases/download/"
CHECK_EVERY = timedelta(hours=6)
# a check asked for within this many seconds of the last one asks GitHub nothing new (the folder is looked at again)
CHECK_AGAIN_AFTER = 60.0
# the bytes read from the start of a release's package for its manifest
PEEK_BYTES = 256 * 1024
RELEASES_KEPT = 10
PACKAGE_MAX = 1024 * 1024 * 1024
UPLOAD_MAX = 1024 * 1024 * 1024
# room kept free beside a package being downloaded or taken in
SPACE_MARGIN = 64 * 1024 * 1024
STORE_KEY = "panelos.updates"
STORE_VERSION = 1
REFUSED_KEPT = 10
# a stage command sent counts as an update on its way this long, until the panel reports it
REQUEST_GRACE = 30.0
# an automatic update that did not start is tried again after this long
AUTO_RETRY = 6 * 3600
# the entries of a panel's update history kept
HISTORY_KEPT = 100
_CHUNK = 1024 * 1024

BUSY_STATES = frozenset({"downloading", "verifying", "writing", "restarting", "testing", "repairing"})
CANCELLABLE = frozenset({"downloading", "verifying", "ready_to_restart"})
RESTING = frozenset({"idle", "installed", "failed"})
# The steps of an update after its restart (the panel restarts, starts the new version and checks it, or fetches its
# files): the panel may be away in between, and the update counts as under way until the panel reports its end, or a
# problem (its app crashing after the restart).
RESTART_STEPS = frozenset({"restarting", "testing", "repairing"})

NO_UPDATES = (
    "Install PanelOS 0.1.0 or later with the command-line tools first; after that it updates from Home Assistant."
)
FOREIGN_KEY = (
    "Signed with a key this panel does not trust: install your own build on it with the command-line tools first."
)


def _release_unsigned(version: str) -> str:
    return f"The package of PanelOS {version} on GitHub is not signed with a PanelOS release key."


def signed_by(candidate: dict[str, Any]) -> str | None:
    """Who signed a package: "release" (a PanelOS release key, as every release on GitHub), "panel" (a key a panel
    trusts: a build of its user), None (not known yet)."""
    if candidate.get("source") == "github":
        return "release"
    signer = candidate.get("signer")
    return "release" if signer in RELEASE_KEYS else ("panel" if signer else None)


def official_kind(candidate: dict[str, Any]) -> str | None:
    """What a package signed with a release key is ("official build" or "official pre-release"), whether it came from
    GitHub, an upload or the folder; None for a build of its user."""
    if signed_by(candidate) != "release":
        return None
    return "official pre-release" if candidate.get("prerelease") else "official build"


class UpdateCheckError(Exception):
    """GitHub could not be asked; the message says why."""


def auto_update_config(stored: Any) -> dict[str, str]:
    """A panel's automatic updates, with the defaults filled in."""
    s = stored if isinstance(stored, dict) else {}

    def hhmm(value: Any, default: str) -> str:
        return value if isinstance(value, str) and len(value) == 5 and value[2] == ":" else default

    # "ask" (the restart asked for), an earlier choice, is the closest one now: the panel asks with its card
    mode = "time" if s.get("mode") == "ask" else s.get("mode")
    return {
        "mode": mode if mode in AUTO_UPDATE_MODES else DEFAULT_AUTO_UPDATE["mode"],
        "from": hhmm(s.get("from"), DEFAULT_AUTO_UPDATE["from"]),
        "to": hhmm(s.get("to"), DEFAULT_AUTO_UPDATE["to"]),
    }


def window_now(now: datetime, start: str, end: str) -> tuple[datetime, datetime] | None:
    """The time window (start, end) `now` lies in, for a window from - to (over midnight when to is earlier);
    None outside it, and always for an empty window (from = to)."""
    sh, sm = (int(x) for x in start.split(":"))
    eh, em = (int(x) for x in end.split(":"))
    a = now.replace(hour=sh, minute=sm, second=0, microsecond=0)
    b = now.replace(hour=eh, minute=em, second=0, microsecond=0)
    if a == b:
        return None
    if a < b:
        return (a, b) if a <= now < b else None
    if now >= a:
        return (a, b + timedelta(days=1))
    if now < b:
        return (a - timedelta(days=1), b)
    return None


def next_time(now: datetime, hhmm: str) -> datetime:
    """The next time of day `hhmm` from now (today when still to come, else tomorrow)."""
    h, m = (int(x) for x in hhmm.split(":"))
    at = now.replace(hour=h, minute=m, second=0, microsecond=0)
    return at if at > now else at + timedelta(days=1)


def local_when(at: datetime) -> str:
    """A time in Home Assistant's time zone as the history writes it: "Wed 26 Nov, 03:00"."""
    d = dt_util.as_local(at)
    return f"{d:%a} {d.day} {d:%b}, {d:%H:%M}"


def is_panel_user(hass: HomeAssistant, user: Any) -> bool:
    """A user a panel logs in with (kept or reported), of any PanelOS entry."""
    if user is None:
        return False
    for entry in hass.config_entries.async_entries(DOMAIN):
        if (panel_user(entry) or {}).get("id") == user.id or reported_user(hass, entry) == user.id:
            return True
    return False


class Updates:
    """The update packages, the releases and every panel's update (one for the integration)."""

    def __init__(self, hass: HomeAssistant) -> None:
        self.hass = hass
        self._store: Store[dict[str, Any]] = Store(hass, STORE_VERSION, STORE_KEY)
        self.data: dict[str, Any] = {"prereleases": False, "releases": [], "checked": None, "error": "", "packages": {}, "refused": [], "panels": {}}
        cache = getattr(hass.config, "cache_path", None)
        # Home Assistant's cache folder: its backups leave it out (backup/const.py EXCLUDE_FROM_BACKUP ".cache/*")
        self.root = cache("panelos") if callable(cache) else hass.config.path(".cache", "panelos")
        self.dir = os.path.join(self.root, "updates")
        # where a package built by its user may be put (it is taken in from there)
        self.drop = hass.config.path("panelos", "updates")
        self.integration = ""
        self.checking = False
        # versions being downloaded from GitHub → percent (None while the size is unknown)
        self.fetching: dict[str, int | None] = {}
        self._fetch_tasks: dict[str, asyncio.Task[None]] = {}
        # entry id → the version made ready for it (downloaded) before the stage command goes
        self._installing: dict[str, str] = {}
        # entry id → (version, when) of the last stage command, until the panel reports it
        self._requested: dict[str, tuple[str, float]] = {}
        # entry id → why the last automatic update did not start
        self.errors: dict[str, str] = {}
        # when GitHub was last asked (monotonic seconds), None before the first time (the monotonic clock starts with
        # the machine, so 0 would turn away a check asked for in its first minute)
        self._last_check: float | None = None
        self._prune_later: CALLBACK_TYPE | None = None
        self._unsubs: list[Callable[[], None]] = []
        self._refused_files: dict[str, tuple[int, float]] = {}
        self._importing = False
        # checked once since this start (the first check comes with the first look, a minute after the start)
        self._started = False

    # -- store ------------------------------------------------------------------------------

    async def async_load(self) -> None:
        stored = await self._store.async_load()
        if isinstance(stored, dict):
            for key, default in self.data.items():
                value = stored.get(key)
                if isinstance(value, type(default)) or (default is None and isinstance(value, str)):
                    self.data[key] = value
        self.integration = (await async_get_integration(self.hass, DOMAIN)).version or ""
        present = await self.hass.async_add_executor_job(self._present)
        self.data["packages"] = {v: meta for v, meta in self.data["packages"].items() if v in present and isinstance(meta, dict)}

    def _present(self) -> set[str]:
        """The versions unpacked in the store with every part (blocking); leftovers of downloads are removed."""
        shutil.rmtree(os.path.join(self.root, "downloads"), ignore_errors=True)
        shutil.rmtree(os.path.join(self.root, "incoming"), ignore_errors=True)
        found: set[str] = set()
        try:
            names = os.listdir(self.dir)
        except OSError:
            return found
        for name in names:
            folder = os.path.join(self.dir, name)
            if name.startswith("."):
                shutil.rmtree(folder, ignore_errors=True)
                continue
            manifest = pkg.read_unpacked(folder)
            if manifest is not None and manifest.version == name:
                found.add(name)
        return found

    @callback
    def _save(self) -> None:
        self._store.async_delay_save(lambda: self.data, 1)

    def _pdata(self, entry_id: str) -> dict[str, Any]:
        return self.data["panels"].setdefault(entry_id, {})

    # -- start ------------------------------------------------------------------------------

    @callback
    def async_start(self) -> None:
        """A look every minute: the first check a minute after the start, then every 6 hours; restart times; automatic
        updates. Packages put into the folder are taken in with each check."""
        self._unsubs.append(async_track_time_interval(self.hass, self._tick, timedelta(minutes=1), cancel_on_shutdown=True))
        self._unsubs.append(self.hass.bus.async_listen_once(EVENT_HOMEASSISTANT_STOP, self._stop))

    @callback
    def _stop(self, _event: Any) -> None:
        if self._prune_later is not None:
            self._prune_later()
            self._prune_later = None

    @callback
    def _tick(self, at: datetime) -> None:
        now = dt_util.as_local(at)
        checked = dt_util.parse_datetime(self.data["checked"]) if self.data.get("checked") else None
        due = not self._started or checked is None or at - checked >= CHECK_EVERY
        if due and not self.checking:
            self._started = True
            self.hass.async_create_background_task(self._async_check_quietly(), "panelos update check")
        for panel in self._panels():
            self._timed_restart(panel, now)
            self._auto(panel)

    def _panels(self) -> list[Panel]:
        return [p for e in self.hass.config_entries.async_entries(DOMAIN) if (p := getattr(e, "runtime_data", None)) is not None]

    # -- what changed -------------------------------------------------------------------------

    @callback
    def _changed(self, panel: Panel | None = None) -> None:
        if panel is not None:
            async_dispatcher_send(self.hass, panel.signal, {"update"})
        else:
            async_dispatcher_send(self.hass, SIGNAL_UPDATES)
        async_dispatcher_send(self.hass, SIGNAL_PAGE)

    # -- releases on GitHub ------------------------------------------------------------------

    async def async_check(self, force: bool = False) -> None:
        """Ask GitHub for the releases (not again within a minute) and take in the packages put into the folder."""
        if self.checking:
            return
        self.checking = True
        self._changed()
        try:
            if not force or self._last_check is None or time.monotonic() - self._last_check >= CHECK_AGAIN_AFTER:
                self._last_check = time.monotonic()
                try:
                    self.data["releases"] = await self._async_releases()
                    self.data["error"] = ""
                except UpdateCheckError as err:
                    self.data["error"] = str(err)
                    _LOGGER.info("PanelOS releases not checked: %s", err)
                self.data["checked"] = dt_util.utcnow().isoformat()
                for release in self.data["releases"][:3]:
                    await self._async_peek(release)
            await self._async_scan_drop()
        finally:
            self.checking = False
            self._save()
            self._changed()
        for panel in self._panels():
            self._auto(panel)
        self._schedule_prune()

    async def _async_check_quietly(self) -> None:
        try:
            await self.async_check()
        except Exception as err:  # noqa: BLE001 - a check by itself never stops the next one
            _LOGGER.warning("PanelOS update check failed: %s", err)

    async def _async_releases(self) -> list[dict[str, Any]]:
        session = async_get_clientsession(self.hass)
        headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28"}
        try:
            async with session.get(RELEASES_URL, headers=headers, timeout=aiohttp.ClientTimeout(total=30)) as resp:
                if resp.status in (403, 429) and resp.headers.get("x-ratelimit-remaining") == "0":
                    reset = resp.headers.get("x-ratelimit-reset", "")
                    when = dt_util.as_local(dt_util.utc_from_timestamp(int(reset))).strftime("%H:%M") if reset.isdigit() else ""
                    raise UpdateCheckError(
                        f"GitHub's limit for checks without a login is used up{f'; it works again after {when}' if when else ''}."
                    )
                if resp.status != 200:
                    raise UpdateCheckError(f"GitHub answered HTTP {resp.status}.")
                data = await resp.json()
        except (aiohttp.ClientError, OSError, TimeoutError, ValueError) as err:
            raise UpdateCheckError(f"GitHub could not be reached ({err or type(err).__name__}).") from err
        old = {r.get("version"): r for r in self.data["releases"] if isinstance(r, dict)}
        found: list[dict[str, Any]] = []
        for item in data if isinstance(data, list) else []:
            if not isinstance(item, dict) or item.get("draft"):
                continue
            prerelease = bool(item.get("prerelease"))
            if prerelease and not self.data["prereleases"]:
                continue
            tag = item.get("tag_name") if isinstance(item.get("tag_name"), str) else ""
            version = tag[1:] if tag.startswith("v") else tag
            if not pkg.valid_version(version):
                continue
            name = pkg.package_name(version)
            asset = next((a for a in item.get("assets") or [] if isinstance(a, dict) and a.get("name") == name), None)
            url = asset.get("browser_download_url") if asset else None
            if not isinstance(url, str) or not url.startswith(DOWNLOAD_PREFIX):
                continue
            size = asset.get("size")
            digest = asset.get("digest")
            page = item.get("html_url")
            # the signature beside the package (signing adds it to the package's end and to the release): with the
            # manifest from the package's first bytes, a release is checked before its package is downloaded
            sig = next((a.get("browser_download_url") for a in item.get("assets") or []
                        if isinstance(a, dict) and a.get("name") in (pkg.SIGNATURE, f"{name}.sig")), None)
            release = {
                "version": version,
                "tag": tag,
                "prerelease": prerelease,
                "notes": (item.get("body") or "")[:20000] if isinstance(item.get("body"), str) else "",
                "url": page if isinstance(page, str) and page.startswith(f"https://github.com/{GITHUB_REPO}/") else None,
                "asset": url,
                "size": size if isinstance(size, int) and not isinstance(size, bool) and size > 0 else 0,
                "digest": digest if isinstance(digest, str) and digest.startswith("sha256:") else None,
                "sig": sig if isinstance(sig, str) and sig.startswith(DOWNLOAD_PREFIX) else None,
                "published": item.get("published_at") if isinstance(item.get("published_at"), str) else None,
            }
            before = old.get(version)
            if before and all(before.get(k) == release[k] for k in ("asset", "size", "digest", "sig")):
                for key in ("manifest", "refused"):
                    if key in before:
                        release[key] = before[key]
            found.append(release)
        found.sort(key=lambda r: pkg.version_key(r["version"]), reverse=True)
        return found[:RELEASES_KEPT]

    def _release(self, version: str) -> dict[str, Any] | None:
        return next((r for r in self.data["releases"] if r.get("version") == version), None)

    async def _async_get(self, url: str, most: int, headers: dict[str, str] | None = None) -> bytes | None:
        """At most `most` bytes of a download (None when it fails)."""
        session = async_get_clientsession(self.hass)
        data = b""
        try:
            async with session.get(url, headers=headers, timeout=aiohttp.ClientTimeout(total=60)) as resp:
                if resp.status not in (200, 206):
                    return None
                async for chunk in resp.content.iter_chunked(64 * 1024):
                    data += chunk
                    if len(data) >= most:
                        break
        except (aiohttp.ClientError, OSError, TimeoutError):
            return None
        return data[:most]

    async def _async_peek(self, release: dict[str, Any]) -> None:
        """The release's manifest from the first bytes of its package (a Range request), checked with the signature
        beside the package when the release has it; without one the manifest serves only to tell which panels may have
        the version (the signature is checked once the package is downloaded)."""
        if "manifest" in release or release.get("refused") or release["version"] in self.data["packages"]:
            return
        data = await self._async_get(release["asset"], PEEK_BYTES, {"Range": f"bytes=0-{PEEK_BYTES - 1}"})
        found = pkg.head_files(data or b"")
        raw = found.get(pkg.MANIFEST)
        if raw is None:
            return
        signature = found.get(pkg.SIGNATURE)
        if signature is None and release.get("sig"):
            signature = await self._async_get(release["sig"], 1024)
        try:
            manifest = pkg.parse_manifest(raw)
        except pkg.PackageError as err:
            release["refused"] = str(err)
            return
        if manifest.version != release["version"]:
            release["refused"] = f"The package of release {release['tag']} holds PanelOS {manifest.version}."
        elif signature is not None and pkg.signer(raw, signature, RELEASE_KEYS) is None:
            release["refused"] = _release_unsigned(manifest.version)
        else:
            release["manifest"] = manifest.info()
            release["verified"] = signature is not None

    async def async_set_prereleases(self, on: bool) -> None:
        self.data["prereleases"] = bool(on)
        self._save()
        self._last_check = None
        await self.async_check()

    # -- the store -------------------------------------------------------------------------------

    def files(self, version: str) -> dict[str, str] | None:
        """The files of an unpacked package a panel may fetch (name → path), None when there is no such package."""
        meta = self.data["packages"].get(version)
        if not isinstance(meta, dict):
            return None
        folder = os.path.join(self.dir, version)
        return {name: os.path.join(folder, name) for name in meta.get("files", [])}

    async def _async_space(self, needed: int) -> None:
        def free() -> int:
            os.makedirs(self.root, exist_ok=True)
            return shutil.disk_usage(self.root).free

        have = await self.hass.async_add_executor_job(free)
        if have < needed + SPACE_MARGIN:
            raise HomeAssistantError(
                f"Not enough free space for the package: {round((needed + SPACE_MARGIN) / 1e6)} MB needed, {round(have / 1e6)} MB free."
            )

    async def async_fetch(self, version: str) -> None:
        """The package of a GitHub release into the store (once, however many ask for it at the same time)."""
        if version in self.data["packages"]:
            return
        task = self._fetch_tasks.get(version)
        if task is None:
            task = self.hass.async_create_task(self._async_fetch(version), f"panelos fetch {version}")
            self._fetch_tasks[version] = task
            task.add_done_callback(lambda _t: self._fetch_tasks.pop(version, None))
        await asyncio.shield(task)

    async def _async_fetch(self, version: str) -> None:
        release = self._release(version)
        if release is None:
            await self.async_check(force=True)
            release = self._release(version)
        if release is None:
            raise HomeAssistantError(f"PanelOS {version} is not among the releases on GitHub.")
        if release.get("refused"):
            raise HomeAssistantError(release["refused"])
        await self._async_space(2 * (release["size"] or PEEK_BYTES))
        downloads = os.path.join(self.root, "downloads")
        part = os.path.join(downloads, f"{pkg.package_name(version)}.part")
        dest = os.path.join(self.dir, version)
        self.fetching[version] = 0
        self._changed()
        signed: dict[str, str | None] = {}

        def check(manifest: pkg.Manifest, signature: bytes) -> None:
            if manifest.version != version:
                raise pkg.PackageError(f"The package of release {release['tag']} holds PanelOS {manifest.version}.")
            signed["by"] = pkg.signer(manifest.raw, signature, RELEASE_KEYS)
            if signed["by"] is None:
                raise pkg.PackageError(_release_unsigned(version))

        try:
            await self.hass.async_add_executor_job(lambda: os.makedirs(downloads, exist_ok=True))
            await self._async_download(release, part)

            def unpack() -> pkg.Manifest:
                os.makedirs(self.dir, exist_ok=True)
                shutil.rmtree(dest, ignore_errors=True)
                return pkg.unpack(part, dest, check)

            manifest = await self.hass.async_add_executor_job(unpack)
        except pkg.PackageError as err:
            release["refused"] = str(err)
            self._save()
            raise HomeAssistantError(str(err)) from err
        finally:
            self.fetching.pop(version, None)
            await self.hass.async_add_executor_job(lambda: os.path.exists(part) and os.remove(part))
            self._changed()
        release["manifest"] = manifest.info()
        self.data["packages"][version] = {
            "source": "github",
            "manifest": manifest.info(),
            "files": sorted(manifest.files()),
            "signer": signed.get("by"),
            "key": None,
            "notes": release.get("notes", ""),
            "url": release.get("url"),
            "added": dt_util.utcnow().isoformat(),
        }
        self._save()
        self._changed()

    async def _async_download(self, release: dict[str, Any], path: str) -> None:
        version, total = release["version"], release["size"]
        session = async_get_clientsession(self.hass)
        digest = hashlib.sha256()
        size = 0

        def write(handle: Any, chunk: bytes) -> None:
            handle.write(chunk)
            digest.update(chunk)

        try:
            async with session.get(release["asset"], timeout=aiohttp.ClientTimeout(total=None, connect=30, sock_read=60)) as resp:
                if resp.status != 200:
                    raise HomeAssistantError(f"GitHub answered HTTP {resp.status} for the package of PanelOS {version}.")
                handle = await self.hass.async_add_executor_job(open, path, "wb")
                try:
                    async for chunk in resp.content.iter_chunked(_CHUNK):
                        size += len(chunk)
                        if size > (total or PACKAGE_MAX):
                            raise HomeAssistantError(f"The package of PanelOS {version} is larger than GitHub says.")
                        await self.hass.async_add_executor_job(write, handle, chunk)
                        percent = int(size * 100 / total) if total else None
                        if percent != self.fetching.get(version):
                            self.fetching[version] = percent
                            self._changed()
                finally:
                    await self.hass.async_add_executor_job(handle.close)
        except (aiohttp.ClientError, TimeoutError) as err:
            raise HomeAssistantError(f"The package of PanelOS {version} could not be downloaded from GitHub ({err or type(err).__name__}).") from err
        if total and size != total:
            raise HomeAssistantError(f"The download of PanelOS {version} ended early.")
        if release.get("digest") and digest.hexdigest() != release["digest"][7:]:
            raise HomeAssistantError(f"The package of PanelOS {version} from GitHub is damaged (its checksum does not match).")

    # -- packages built by their user -------------------------------------------------------------

    def _known_keys(self) -> dict[str, str]:
        """The release keys and every key a panel reports it trusts (name → key)."""
        keys = dict(RELEASE_KEYS)
        for panel in self._panels():
            for i, key in enumerate((panel.update or {}).get("keys") or []):
                keys.setdefault(f"panel:{panel.entry.entry_id}:{i}", key)
        return keys

    async def async_import(self, path: str, name: str, *, remove: bool) -> dict[str, Any]:
        """Take in a package built by its user (an upload, or a file of the folder): checked, unpacked into the store and
        offered. The file is removed afterwards when `remove` (always for an upload; a file of the folder only once it
        is taken in). The answer: {"ok", "version", "reason"}."""
        keys = self._known_keys()
        found: dict[str, Any] = {}
        token = f".import-{secrets.token_hex(4)}"

        def check(manifest: pkg.Manifest, signature: bytes) -> None:
            if manifest.model != pkg.MODEL:
                raise pkg.PackageError(f"PanelOS {manifest.version} is for another panel model ({manifest.model}).")
            if reason := pkg.integration_reason(manifest.info(), self.integration):
                raise pkg.PackageError(reason)
            existing = self.data["packages"].get(manifest.version)
            if (existing and existing.get("source") == "github") or self._release(manifest.version):
                raise pkg.PackageError(f"PanelOS {manifest.version} is a release on GitHub; a package you build needs a version of its own.")
            # only the newest package added is kept (besides what a panel runs or holds): an older one would go at once
            newer = [v for v, meta in self.data["packages"].items() if meta.get("source") == "local" and pkg.version_key(v) > pkg.version_key(manifest.version)]
            if newer and manifest.version not in self._on_panels():
                newest = max(newer, key=pkg.version_key)
                raise pkg.PackageError(f"PanelOS {newest}, added before, is newer than PanelOS {manifest.version}; only the newest package you add is kept.")
            found["signer"] = pkg.signer(manifest.raw, signature, keys)

        def unpack() -> pkg.Manifest:
            os.makedirs(self.dir, exist_ok=True)
            tmp = os.path.join(self.dir, token)
            try:
                manifest = pkg.unpack(path, tmp, check)
            finally:
                if remove:
                    try:
                        os.remove(path)
                    except OSError:
                        pass
            final = os.path.join(self.dir, manifest.version)
            shutil.rmtree(final, ignore_errors=True)
            os.replace(tmp, final)
            return manifest

        try:
            size = await self.hass.async_add_executor_job(os.path.getsize, path)
            await self._async_space(size)
            manifest = await self.hass.async_add_executor_job(unpack)
        except (pkg.PackageError, HomeAssistantError, OSError) as err:
            reason = str(err) if not isinstance(err, OSError) else f"The package could not be read ({err.strerror or err})."
            self.data["refused"] = [r for r in self.data["refused"] if r.get("name") != name][-(REFUSED_KEPT - 1):] + [
                {"name": name, "reason": reason, "at": dt_util.utcnow().isoformat()}
            ]
            self._save()
            self._changed()
            return {"ok": False, "version": None, "reason": reason}
        signer = found.get("signer")
        self.data["packages"][manifest.version] = {
            "source": "local",
            "manifest": manifest.info(),
            "files": sorted(manifest.files()),
            "signer": signer,
            "key": keys.get(signer) if signer else None,
            "notes": "",
            "url": None,
            "name": name,
            "added": dt_util.utcnow().isoformat(),
        }
        self.data["refused"] = [r for r in self.data["refused"] if r.get("name") != name]
        self._save()
        self._changed()
        for panel in self._panels():
            self._auto(panel)
        self._schedule_prune()
        return {"ok": True, "version": manifest.version, "reason": None}

    async def _async_scan_drop(self) -> None:
        """Take in the packages put into the folder (a refused one is tried again only once it changed)."""
        if self._importing:
            return

        def listing() -> list[tuple[str, int, float]]:
            try:
                names = sorted(os.listdir(self.drop))
            except OSError:
                return []
            out = []
            for name in names:
                path = os.path.join(self.drop, name)
                if name.endswith(".tar") and os.path.isfile(path):
                    st = os.stat(path)
                    out.append((name, st.st_size, st.st_mtime))
            return out

        self._importing = True
        try:
            for name, size, mtime in await self.hass.async_add_executor_job(listing):
                if self._refused_files.get(name) == (size, mtime):
                    continue
                result = await self.async_import(os.path.join(self.drop, name), name, remove=False)
                if result["ok"]:
                    self._refused_files.pop(name, None)
                    await self.hass.async_add_executor_job(_remove_file, os.path.join(self.drop, name))
                else:
                    self._refused_files[name] = (size, mtime)
        finally:
            self._importing = False

    @callback
    def forget_refused(self, name: str) -> None:
        self.data["refused"] = [r for r in self.data["refused"] if r.get("name") != name]
        self._save()
        self._changed()

    async def _async_reverify(self) -> None:
        """Packages built by their user whose key was not known: checked again with the keys the panels report now."""
        keys = self._known_keys()
        changed = False
        for version, meta in list(self.data["packages"].items()):
            if meta.get("source") != "local" or meta.get("signer"):
                continue
            folder = os.path.join(self.dir, version)

            def read(folder: str = folder) -> tuple[bytes, bytes] | None:
                try:
                    with open(os.path.join(folder, pkg.MANIFEST), "rb") as f:
                        raw = f.read()
                    with open(os.path.join(folder, pkg.SIGNATURE), "rb") as f:
                        return raw, f.read()
                except OSError:
                    return None

            found = await self.hass.async_add_executor_job(read)
            if found and (name := pkg.signer(found[0], found[1], keys)):
                meta["signer"], meta["key"] = name, keys[name]
                changed = True
        if changed:
            self._save()
            self._changed()

    # -- what a panel may install ----------------------------------------------------------

    def installed(self, panel: Panel) -> str | None:
        rep = panel.update
        if rep and rep.get("installed"):
            return rep["installed"]
        value = panel.states.get("app_version") or (panel.entry.data.get("device") or {}).get("sw_version")
        return value if isinstance(value, str) and value else None

    def _candidates(self) -> dict[str, dict[str, Any]]:
        """Every version there is (version → its source, manifest, notes …); a package in the store wins over the
        release it came from (its manifest is checked)."""
        out: dict[str, dict[str, Any]] = {}
        for release in self.data["releases"]:
            out[release["version"]] = {
                "version": release["version"],
                "source": "github",
                "manifest": release.get("manifest"),
                "refused": release.get("refused"),
                "notes": release.get("notes", ""),
                "url": release.get("url"),
                "size": release.get("size") or None,
                "prerelease": release.get("prerelease", False),
                "stored": False,
            }
        for version, meta in self.data["packages"].items():
            info = meta.get("manifest") or {}
            release = out.get(version)
            out[version] = {
                "version": version,
                "source": meta.get("source", "local"),
                "manifest": info,
                "refused": None,
                "notes": meta.get("notes", ""),
                "url": meta.get("url"),
                "size": info.get("size"),
                # as GitHub says; an official package from elsewhere by its version (a suffix: a pre-release)
                "prerelease": release.get("prerelease", False) if release else meta.get("signer") in RELEASE_KEYS and pkg.is_prerelease(version),
                "stored": True,
                "signer": meta.get("signer"),
                "key": meta.get("key"),
                "name": meta.get("name"),
            }
        return out

    def _reason(self, panel: Panel, candidate: dict[str, Any]) -> str | None:
        """Why this panel may not have this version; None when it may."""
        if candidate.get("refused"):
            return candidate["refused"]
        rep = panel.update
        if candidate.get("manifest"):
            if reason := pkg.offer_reason(candidate["manifest"], self.installed(panel), self.integration):
                return reason
        if rep is None:
            return NO_UPDATES
        if candidate["source"] == "local" and rep.get("keys"):
            if candidate.get("signer") not in RELEASE_KEYS and (candidate.get("key") or "") not in rep["keys"]:
                return FOREIGN_KEY
        return None

    def offer(self, panel: Panel) -> tuple[dict[str, Any] | None, tuple[dict[str, Any], str] | None]:
        """The newest version this panel may install (None when it runs the newest it may have), and a newer one it
        may not have yet with the reason (None when there is none)."""
        installed = self.installed(panel)
        blocked = None
        for candidate in sorted(self._candidates().values(), key=lambda c: pkg.version_key(c["version"]), reverse=True):
            if not pkg.is_newer(candidate["version"], installed):
                break
            reason = self._reason(panel, candidate)
            if reason is None:
                return candidate, blocked
            if blocked is None:
                blocked = (candidate, reason)
        return None, blocked

    def progress(self, panel: Panel) -> tuple[bool, int | None, str]:
        """Whether an update is on its way on the panel, its percent (None when not known) and its step."""
        entry_id = panel.entry.entry_id
        rep = panel.update
        version = self._installing.get(entry_id)
        if version is not None:
            return True, self.fetching.get(version), "fetching"
        if rep and rep["state"] in BUSY_STATES and self.crashing(panel) is None:
            return True, rep.get("progress"), rep["state"]
        request = self._requested.get(entry_id)
        if request and time.monotonic() - request[1] < REQUEST_GRACE and (rep is None or rep["state"] in RESTING):
            return True, None, "requested"
        return False, None, rep["state"] if rep else "idle"

    def crashing(self, panel: Panel) -> dict[str, Any] | None:
        """The panel reports its app crashing after an update's restart ({"version", "count", "step"}); None when not."""
        rep = panel.update
        if not rep or rep["state"] not in RESTART_STEPS or not rep.get("crashes"):
            return None
        return {"version": rep.get("target") or rep.get("installed"), "count": rep["crashes"], "step": rep["state"]}

    # -- commands ---------------------------------------------------------------------------------

    def _name(self, panel: Panel) -> str:
        return panel.entry.title or panel.panel_id

    @callback
    def _send(self, panel: Panel, action: str, version: str | None = None, **extra: Any) -> None:
        if not panel.connected:
            raise HomeAssistantError(f"The PanelOS panel '{panel.panel_id}' is not connected")
        request: dict[str, Any] = {"action": action}
        if version:
            request["version"] = version
            request["files_url"] = f"/api/panelos/update/{version}/"
        request.update(extra)
        async_dispatcher_send(self.hass, SIGNAL_UPDATE_COMMAND, panel_config(panel.entry)["panel_id"], request)

    async def async_install(self, panel: Panel, version: str | None = None, *, manual: bool = True) -> None:
        """Install a version on the panel (the newest it may have when None): its package made ready here (downloaded
        from GitHub when needed), then `stage` sent; the restart follows the panel's automatic update setting. A
        version that waits for its restart restarts now."""
        entry_id = panel.entry.entry_id
        rep = panel.update
        if rep is None:
            raise HomeAssistantError(NO_UPDATES)
        if rep["state"] == "ready_to_restart" and rep.get("target") and version in (None, rep["target"]):
            await self.async_restart(panel, "now")
            return
        # (an update whose app crashes after the restart is still under way: the panel reports how it ends)
        if self.progress(panel)[0] or self.crashing(panel):
            raise HomeAssistantError(f"{self._name(panel)} is already busy with an update.")
        if version is None:
            candidate, blocked = self.offer(panel)
            if candidate is None:
                raise HomeAssistantError(blocked[1] if blocked else f"{self._name(panel)} runs the newest PanelOS.")
        else:
            candidate = self._candidates().get(version)
            if candidate is None:
                raise HomeAssistantError(f"PanelOS {version} is not on GitHub or among the packages here.")
            if reason := self._reason(panel, candidate):
                raise HomeAssistantError(reason)
        if not panel.connected:
            raise HomeAssistantError(f"The PanelOS panel '{panel.panel_id}' is not connected")
        version = candidate["version"]
        self._installing[entry_id] = version
        self._changed(panel)
        try:
            if version not in self.data["packages"]:
                await self.async_fetch(version)
                if reason := self._reason(panel, self._candidates()[version]):
                    raise HomeAssistantError(reason)
            pdata = self._pdata(entry_id)
            pdata["manual"] = version if manual else None
            if manual and version in pdata.get("failed", []):
                pdata["failed"].remove(version)
            pdata.pop("restart_at", None)
            pdata.pop("sent", None)
            pdata.pop("choice", None)
            self._save()
            self._send(panel, "stage", version)
            self._log(panel, "Download started from Home Assistant." if manual else "Downloaded automatically.", version)
            self._requested[entry_id] = (version, time.monotonic())
            self.errors.pop(entry_id, None)
        finally:
            self._installing.pop(entry_id, None)
            self._changed(panel)

    async def async_restart(self, panel: Panel, when: str = "now", within: int | None = None) -> None:
        """Restart now (`when` "now": at once, without a quiet moment or a card on the panel)."""
        rep = panel.update
        if rep is None or rep["state"] != "ready_to_restart":
            raise HomeAssistantError(f"No update waits for its restart on {self._name(panel)}.")
        extra: dict[str, Any] = {"when": when}
        if within is not None:
            extra["within"] = within
        self._send(panel, "restart", rep.get("target"), **extra)
        if when == "now":
            self._log(panel, "Restarted from Home Assistant.", rep.get("target"))

    async def async_rollback(self, panel: Panel) -> None:
        rep = panel.update
        if rep is None or not rep.get("rollback_available"):
            raise HomeAssistantError(f"{self._name(panel)} has no previous version to go back to.")
        if self.progress(panel)[0] or self.crashing(panel):
            raise HomeAssistantError(f"{self._name(panel)} is busy with an update.")
        other = "boot" if rep.get("slot") == "recovery" else "recovery"
        back = (rep.get("slots") or {}).get(other)
        self._send(panel, "rollback", back)
        if back:
            self._pdata(panel.entry.entry_id)["rollback"] = back
            self._save()

    async def async_to_android(self, panel: Panel) -> None:
        """Reboot to Android: only a panel that keeps the stock Android, connected and not busy with an update. The
        panel's own settings are kept here first; the stock firmware removes PanelOS when it starts."""
        rep = panel.update
        if rep is None or not rep.get("android_kept"):
            raise HomeAssistantError(f"{self._name(panel)} does not keep the stock Android, so there is no Android to start.")
        if rep["state"] not in RESTING or self.progress(panel)[0] or self.crashing(panel):
            raise HomeAssistantError(f"{self._name(panel)} is busy with an update. Try again when it is done.")
        if not panel.connected:
            raise HomeAssistantError(f"The PanelOS panel '{panel.panel_id}' is not connected")
        await panel.async_keep_settings()
        self._send(panel, "android")
        self._log(panel, "Reboot to Android from Home Assistant. Its settings are kept here for a new install of PanelOS.")

    async def async_cancel(self, panel: Panel) -> None:
        rep = panel.update
        if rep is None or rep["state"] not in CANCELLABLE:
            raise HomeAssistantError(f"Nothing to cancel on {self._name(panel)}.")
        if rep["state"] == "ready_to_restart" and rep.get("android_kept"):
            # with the stock Android kept the new version is written over the running one: nothing to go back to
            raise HomeAssistantError(
                f"PanelOS {rep.get('target') or 'the new version'} is already written over the version {self._name(panel)} runs, "
                "so it cannot be cancelled; it starts with the next restart."
            )
        pdata = self._pdata(panel.entry.entry_id)
        pdata.pop("restart_at", None)
        pdata.pop("manual", None)
        self._save()
        self._send(panel, "cancel", rep.get("target"))
        self._log(panel, "Cancelled from Home Assistant.", rep.get("target"))
        self._dismiss(panel)

    async def async_set_restart_at(self, panel: Panel, hhmm: str | None) -> None:
        """The time an update that waits for its restart restarts (the next `hhmm`; None: not set, the panel asks
        again). The same value as a time picked on the panel: the later pick wins. The panel restarts by itself then,
        at the first quiet moment."""
        rep = panel.update
        if rep is None or rep["state"] != "ready_to_restart":
            raise HomeAssistantError(f"No update waits for its restart on {self._name(panel)}.")
        version = rep.get("target")
        pdata = self._pdata(panel.entry.entry_id)
        if hhmm is None:
            pdata.pop("restart_at", None)
            self._send(panel, "restart", version, when="quiet", card="ask")
            self._log(panel, "Restart time cleared in Home Assistant; the panel asks again.", version)
        else:
            at = next_time(dt_util.now(), hhmm)
            self._send(panel, "restart", version, when="quiet", at=int(at.timestamp()))
            pdata["restart_at"] = {"version": version, "at": at.isoformat(), "by": "ha"}
            self._log(panel, f"Restart time changed in Home Assistant to {local_when(at)}.", version)
        pdata["sent"] = {"version": version, "key": "picked"}
        self._save()
        self._changed(panel)

    # -- the panel's reports --------------------------------------------------------------------

    def _notify(self, panel: Panel, title: str, message: str) -> None:
        persistent_notification.async_create(self.hass, message, title=title, notification_id=update_notification_id(panel.entry.entry_id))

    def _dismiss(self, panel: Panel) -> None:
        persistent_notification.async_dismiss(self.hass, update_notification_id(panel.entry.entry_id))

    def _page_link(self, panel: Panel) -> str:
        return f"/panelos/p/{panel.entry.entry_id}/device"

    @callback
    def reported(self, panel: Panel, old: dict[str, Any] | None) -> None:
        """The panel reported its update (`old`: the report before)."""
        new = panel.update or {}
        entry_id = panel.entry.entry_id
        pdata = self._pdata(entry_id)
        state, was = new.get("state"), (old or {}).get("state")
        # the last stage found the version's system running already (its version and when): nothing was installed
        same = new.get("same_image") if isinstance(new.get("same_image"), dict) else None
        if old is None or was != state or old.get("target") != new.get("target") or (old or {}).get("same_image") != new.get("same_image"):
            # the panel took the stage command (or refused it): its report shows the update from now on
            self._requested.pop(entry_id, None)
        if state == "installed" and same:
            if pdata.get("same_image") != same:
                pdata["same_image"] = same
                version = same.get("version") or new.get("installed")
                pdata["result"] = {"version": version, "ok": True, "error": None, "at": dt_util.utcnow().isoformat(), "same": True}
                for key in ("manual", "restart_at", "sent"):
                    pdata.pop(key, None)
                self._save()
                self._dismiss(panel)
                self._log(panel, "Already running on the panel: nothing to install.", version)
        elif state == "failed":
            error = new.get("error") or "The update did not finish."
            last = pdata.get("result") or {}
            if (last.get("version"), last.get("ok"), last.get("error")) != (new.get("target"), False, error):
                pdata["result"] = {"version": new.get("target"), "ok": False, "error": error, "at": dt_util.utcnow().isoformat()}
                if new.get("target") and new["target"] not in pdata.setdefault("failed", []):
                    pdata["failed"] = [*pdata["failed"][-9:], new["target"]]
                pdata.pop("manual", None)
                pdata.pop("restart_at", None)
                self._save()
                # (another build of the same version failed: "it runs PanelOS x" after "the update to PanelOS x" reads as
                # nonsense; the panel's reason says what it runs)
                other = new.get("installed") and new.get("installed") != new.get("target")
                still = f" Still running PanelOS {new['installed']}." if other else ""
                self._log(panel, f"Failed: {error.rstrip('.')}.{still}", new.get("target"))
                runs = f" It runs PanelOS {new['installed']}." if other else ""
                self._notify(
                    panel,
                    f"PanelOS update failed on {self._name(panel)}",
                    f"The update to PanelOS {new.get('target') or 'the new version'} did not finish: {error}{runs} "
                    f"[Open PanelOS]({self._page_link(panel)})",
                )
        elif state == "installed" and was != "installed":
            last = pdata.get("result") or {}
            if not (last.get("ok") and last.get("version") == new.get("installed")):
                pdata["result"] = {"version": new.get("installed"), "ok": True, "error": None, "at": dt_util.utcnow().isoformat()}
                self._dismiss(panel)
                self._log_choice(panel, new)
                self._log(panel, "Installed; it started properly.", new.get("installed"))
            for key in ("manual", "restart_at", "sent"):
                pdata.pop(key, None)
            self._save()
        elif state == "ready_to_restart" and (was != "ready_to_restart" or (old or {}).get("target") != new.get("target")):
            # (once only for the first report after Home Assistant's start: the same state again, not a new update)
            self._log(panel, "Ready, waiting for the restart.", new.get("target"), once=old is None)
            self._ready(panel)
        # the update history: the choices on the panel's card (and what it did by itself)
        self._log_choice(panel, new)
        error = new.get("error") or ""
        if state == "ready_to_restart" and error.startswith("No quiet moment") and error != ((old or {}).get("error") or ""):
            mode = self._mode(panel)
            self._log(panel, f"No quiet moment in the {mode['from']}–{mode['to']} window; waiting for the next one.", new.get("target"), once=True)
        back = pdata.get("rollback")
        if back and new.get("installed") == back and (old or {}).get("installed") != back:
            pdata.pop("rollback", None)
            # the last update's result belongs to the version left: installing it again is a new update
            pdata.pop("result", None)
            self._save()
            self._log(panel, f"Rolled back to PanelOS {back}.", back)
        if old is None or old.get("keys") != new.get("keys"):
            if new.get("keys"):
                self.hass.async_create_task(self._async_reverify(), eager_start=False)
        crash = self.crashing(panel)
        if crash and not (old or {}).get("crashes"):
            self._log(panel, "Its app crashed after the restart.", crash["version"], once=True)
        if state == "repairing" and new.get("target") and new["target"] not in self.data["packages"] and self._release(new["target"]):
            self.hass.async_create_background_task(self._async_fetch_quietly(new["target"]), f"panelos fetch {new['target']}")
        if old is None or any(old.get(k) != new.get(k) for k in ("installed", "slots", "target")):
            self._schedule_prune()
        self._auto(panel)
        self._changed(panel)

    async def _async_fetch_quietly(self, version: str) -> None:
        try:
            await self.async_fetch(version)
        except HomeAssistantError as err:
            _LOGGER.warning("PanelOS %s could not be fetched for a panel that repairs it: %s", version, err)

    def _mode(self, panel: Panel) -> dict[str, str]:
        return auto_update_config({**panel.entry.data, **panel.entry.options}.get(CONF_AUTO_UPDATE))

    @callback
    def _log(self, panel: Panel, text: str, version: str | None = None, once: bool = False) -> None:
        """An entry of the panel's update history (the last HISTORY_KEPT kept). `once`: not again while it is among the
        last few entries (a state the panel reports again after Home Assistant's restart)."""
        history = self._pdata(panel.entry.entry_id).setdefault("history", [])
        if once and any(e.get("text") == text and e.get("version") == version for e in history[-5:]):
            return
        history.append({"at": dt_util.utcnow().isoformat(), "version": version, "text": text})
        del history[:-HISTORY_KEPT]
        self._save()
        self._changed(panel)

    @callback
    def _log_choice(self, panel: Panel, rep: dict[str, Any]) -> None:
        """The latest choice on the panel's card into the history, once (numbered per update; the new version reports
        the last one again after its restart). A time picked on the panel is the update's restart time from then on."""
        choice = rep.get("choice")
        version = rep.get("target") or rep.get("installed")
        if not choice or not version:
            return
        pdata = self._pdata(panel.entry.entry_id)
        key = {"version": version, "id": choice["id"]}
        if pdata.get("choice") == key:
            return
        pdata["choice"] = key
        what, card, at = choice["what"], choice.get("card"), choice.get("at")
        if what == "set" and at:
            pdata["restart_at"] = {"version": version, "at": dt_util.utc_from_timestamp(at).isoformat(), "by": "panel"}
        mode = self._mode(panel)
        in_window = str((pdata.get("sent") or {}).get("key", "")).startswith("window:") or (rep.get("restart") or {}).get("postponed") == "window"
        head = f"Countdown on the panel in the {mode['from']}–{mode['to']} window" if in_window else "Countdown on the panel"
        text = None
        if what == "unasked":
            text = "The panel restarted on its own (a power cut, for example) and started the new version."
        elif what == "time":
            text = "Restarted at the time picked."
        elif card == "ask":
            if what == "now":
                text = "Asked on the panel: restart now chosen."
            elif what == "set" and at:
                text = f"Asked on the panel: restart set for {local_when(dt_util.utc_from_timestamp(at))}."
        elif what == "now":
            text = f"{head}: restart now chosen."
        elif what == "timeout":
            text = f"{head}: no answer, restarted."
        elif what == "later":
            text = f"{head}: postponed to the next window." if in_window else f"{head}: postponed until a restart from Home Assistant."
        if text:
            self._log(panel, text, version)
        else:
            self._save()

    @callback
    def _ready(self, panel: Panel) -> None:
        """An update waits for its restart, as the panel's setting says: Off (an install started here): the panel's
        countdown card; at a time picked: the time picked here, else the panel asks with its card; in a time window: the
        countdown card in the window (_timed_restart). Nothing when the panel has its plan already (a reconnect)."""
        rep = panel.update or {}
        version = rep.get("target")
        if not version:
            return
        plan = rep.get("restart") or {}
        if plan.get("card") or plan.get("at") or plan.get("postponed"):
            return
        pdata = self._pdata(panel.entry.entry_id)
        mode = self._mode(panel)["mode"]
        if mode == "off":
            if pdata.get("manual") == version:
                self._restart_once(panel, version, "manual", "quiet", card="countdown")
            return
        if mode == "window":
            self._timed_restart(panel, dt_util.now())
            return
        picked = pdata.get("restart_at") or {}
        at = dt_util.parse_datetime(picked.get("at") or "") if picked.get("version") == version and picked.get("by") == "ha" else None
        if at is not None and at > dt_util.utcnow():
            self._restart_once(panel, version, f"at:{picked['at']}", "quiet", at=int(at.timestamp()))
        else:
            self._restart_once(panel, version, "ask", "quiet", card="ask")

    @callback
    def _restart_once(
        self, panel: Panel, version: str, key: str, when: str, within: int | None = None, card: str | None = None, at: int | None = None
    ) -> None:
        """Sends the restart for this version and reason once (a reason: manual, a window's start, the question, a picked
        time), with the panel's card or the time."""
        pdata = self._pdata(panel.entry.entry_id)
        sent = {"version": version, "key": key}
        if pdata.get("sent") == sent or not panel.connected:
            return
        extra: dict[str, Any] = {"when": when}
        if within is not None:
            extra["within"] = within
        if card is not None:
            extra["card"] = card
        if at is not None:
            extra["at"] = at
        try:
            self._send(panel, "restart", version, **extra)
        except HomeAssistantError:
            return
        pdata["sent"] = sent
        self._save()

    @callback
    def _timed_restart(self, panel: Panel, now: datetime) -> None:
        rep = panel.update
        if rep is None or rep["state"] != "ready_to_restart" or not rep.get("target"):
            return
        version = rep["target"]
        mode = self._mode(panel)
        # in a time window: the panel's countdown card at a quiet moment in it, once per window (a "later" there waits for
        # the next one); a picked time is the panel's own (it restarts by itself then)
        if mode["mode"] == "window":
            window = window_now(now, mode["from"], mode["to"])
            if window is not None:
                self._restart_once(
                    panel, version, f"window:{window[0].isoformat()}", "quiet", int((window[1] - now).total_seconds()), card="countdown"
                )

    @callback
    def _auto(self, panel: Panel) -> None:
        """Automatic updates: the newest version the panel may have is installed by itself (once per version; one that
        failed on the panel is not tried again by itself)."""
        if self._mode(panel)["mode"] == "off" or not panel.connected:
            return
        rep = panel.update
        if rep is None or rep["state"] not in RESTING or self.progress(panel)[0]:
            return
        candidate, _blocked = self.offer(panel)
        if candidate is None:
            return
        version = candidate["version"]
        pdata = self._pdata(panel.entry.entry_id)
        if version in pdata.get("failed", []):
            return
        tried = pdata.get("auto") or {}
        if tried.get("version") == version and time.time() - float(tried.get("at") or 0) < AUTO_RETRY:
            return
        pdata["auto"] = {"version": version, "at": time.time()}
        self._save()
        self.hass.async_create_background_task(self._async_auto_install(panel, version), f"panelos auto update {version}")

    async def _async_auto_install(self, panel: Panel, version: str) -> None:
        try:
            await self.async_install(panel, version, manual=False)
        except HomeAssistantError as err:
            self.errors[panel.entry.entry_id] = str(err)
            _LOGGER.warning("The automatic update of %s to PanelOS %s did not start: %s", self._name(panel), version, err)
            self._changed(panel)

    @callback
    def options_changed(self, entry: ConfigEntry) -> None:
        panel = getattr(entry, "runtime_data", None)
        if panel is None:
            return
        if self._mode(panel)["mode"] == "off":
            self._pdata(entry.entry_id).pop("auto", None)
        self._auto(panel)
        self._timed_restart(panel, dt_util.now())
        self._changed(panel)

    # -- keeping only what is needed -------------------------------------------------------------

    @callback
    def _schedule_prune(self) -> None:
        if self._prune_later is None:
            self._prune_later = async_call_later(self.hass, 5, self._prune_now)

    @callback
    def _prune_now(self, _now: Any) -> None:
        self._prune_later = None
        self.hass.async_create_background_task(self.async_prune(), "panelos prune")

    def _on_panels(self) -> set[str]:
        """The versions on their way to a panel, or that a panel runs, installs or holds in a slot."""
        found = set(self.fetching) | set(self._installing.values())
        for panel in self._panels():
            rep = panel.update
            if rep:
                found |= {v for v in (rep.get("installed"), rep.get("target"), *(rep.get("slots") or {}).values()) if v}
        return found

    def _needed(self) -> set[str]:
        keep = self._on_panels()
        for panel in self._panels():
            candidate, _blocked = self.offer(panel)
            if candidate is not None:
                keep.add(candidate["version"])
        for source in ("github", "local"):
            mine = [v for v, meta in self.data["packages"].items() if meta.get("source") == source]
            if mine:
                keep.add(max(mine, key=pkg.version_key))
        return keep

    async def async_prune(self) -> None:
        """Removes the packages no panel may need any more."""
        keep = self._needed()
        gone = [v for v in self.data["packages"] if v not in keep]
        for version in gone:
            del self.data["packages"][version]
        known = set(self.data["packages"])

        def remove() -> None:
            try:
                names = os.listdir(self.dir)
            except OSError:
                return
            for name in names:
                if not name.startswith(".") and name not in known:
                    shutil.rmtree(os.path.join(self.dir, name), ignore_errors=True)

        await self.hass.async_add_executor_job(remove)
        if gone:
            _LOGGER.info("PanelOS packages no panel needs removed: %s", ", ".join(sorted(gone)))
            self._save()
            self._changed()

    # -- what the entity and the page show ------------------------------------------------------

    def result(self, panel: Panel) -> dict[str, Any] | None:
        """The panel's last update: {"version", "ok", "error", "at"}, None before its first."""
        return self._pdata(panel.entry.entry_id).get("result")

    def release_notes(self, panel: Panel) -> str | None:
        candidate, blocked = self.offer(panel)
        rep = panel.update or {}
        if candidate is None and rep.get("state") == "ready_to_restart":
            candidate = self._candidates().get(rep.get("target") or "")
        if candidate is None and blocked is not None:
            candidate = blocked[0]
        if candidate is None:
            return None
        if candidate["source"] == "local":
            info = candidate.get("manifest") or {}
            kind = official_kind(candidate)
            lines = [f"An {kind}: PanelOS {candidate['version']}" if kind else f"A package you built: PanelOS {candidate['version']}"]
            if info.get("released"):
                lines.append(f"Built {info['released']}")
            if candidate.get("name"):
                lines.append(f"From {candidate['name']}")
            return "\n\n".join(lines)
        return candidate.get("notes") or None

    def page_panel(self, panel: Panel) -> dict[str, Any]:
        entry_id = panel.entry.entry_id
        candidate, blocked = self.offer(panel)
        busy, percent, step = self.progress(panel)
        pdata = self._pdata(entry_id)

        def view(c: dict[str, Any] | None) -> dict[str, Any] | None:
            if c is None:
                return None
            info = c.get("manifest") or {}
            return {
                "version": c["version"],
                "source": c["source"],
                # the Software card's tag follows it: "release" an official build or pre-release, else your build
                "signed": signed_by(c),
                "prerelease": bool(c.get("prerelease")),
                "notes": self.release_notes_of(c),
                "url": c.get("url"),
                "released": info.get("released") or None,
                "size": c.get("size"),
                "stored": bool(c.get("stored")),
            }

        rep = panel.update
        return {
            "supported": rep is not None,
            "report": {k: v for k, v in rep.items() if k != "keys"} if rep else None,
            "installed": self.installed(panel),
            "offer": view(candidate),
            "blocked": {**view(blocked[0]), "reason": blocked[1]} if blocked else None,
            "busy": busy,
            "progress": percent,
            "step": step,
            # the panel reports its app crashing after the update's restart: {"version", "count", "step"}, else None
            "crashing": self.crashing(panel),
            # the version on its way (being downloaded here, or on the panel)
            "target": self._installing.get(entry_id) or (rep or {}).get("target"),
            "result": pdata.get("result"),
            "restart_at": pdata.get("restart_at"),
            "error": self.errors.get(entry_id),
            "auto": self._mode(panel),
            # the update history, oldest first
            "history": list(pdata.get("history") or []),
        }

    def release_notes_of(self, candidate: dict[str, Any]) -> str:
        if candidate["source"] == "local":
            return ""
        return candidate.get("notes") or ""

    def page_global(self) -> dict[str, Any]:
        packages = []
        for version, meta in sorted(self.data["packages"].items(), key=lambda kv: pkg.version_key(kv[0]), reverse=True):
            info = meta.get("manifest") or {}
            packages.append(
                {
                    "version": version,
                    "source": meta.get("source"),
                    "size": info.get("size"),
                    "released": info.get("released") or None,
                    "name": meta.get("name"),
                    "signed": signed_by(meta),
                }
            )
        return {
            "checked": self.data.get("checked"),
            "checking": self.checking,
            "error": self.data.get("error") or "",
            "prereleases": bool(self.data.get("prereleases")),
            "packages": packages,
            "refused": list(self.data.get("refused") or []),
            "fetching": dict(self.fetching),
            "integration": self.integration,
            "upload_max": UPLOAD_MAX,
        }


def _remove_file(path: str) -> None:
    try:
        os.remove(path)
    except OSError:
        pass


def _updates(hass: HomeAssistant) -> Updates:
    return hass.data[DOMAIN]["updates"]


# -- the files and the upload ---------------------------------------------------------------------


class UpdateFileView(HomeAssistantView):
    """GET /api/panelos/update/<version>/<file>: a part of an unpacked package, for the panels (their own login) and
    administrators; Range requests resume a download. Only the files of that version's manifest."""

    url = "/api/panelos/update/{version}/{file}"
    name = "api:panelos:update:file"

    async def get(self, request: web.Request, version: str, file: str) -> web.StreamResponse:
        hass: HomeAssistant = request.app["hass"]
        user = request.get("hass_user")
        if user is None or not (user.is_admin or is_panel_user(hass, user)):
            return self.json_message("Only a panel's own user and administrators", 403)
        updates = hass.data.get(DOMAIN, {}).get("updates")
        files = updates.files(version) if updates and pkg.valid_version(version) else None
        path = (files or {}).get(file)
        if path is None or not await hass.async_add_executor_job(os.path.isfile, path):
            return self.json_message("No such file", 404)
        return web.FileResponse(path, headers={"Content-Type": "application/octet-stream", "Cache-Control": "no-store"})


class UpdateUploadView(HomeAssistantView):
    """POST /api/panelos/update/upload (administrators): a package built by its user, taken in as source B."""

    url = "/api/panelos/update/upload"
    name = "api:panelos:update:upload"

    async def post(self, request: web.Request) -> web.Response:
        hass: HomeAssistant = request.app["hass"]
        user = request.get("hass_user")
        if user is None or not user.is_admin:
            return self.json_message("Administrators only", 403)
        updates: Updates | None = hass.data.get(DOMAIN, {}).get("updates")
        if updates is None:
            return self.json_message("PanelOS is not set up", 400)
        try:
            reader = await request.multipart()
        except (ValueError, AssertionError):
            return self.json_message("Not a file upload", 400)
        incoming = os.path.join(updates.root, "incoming")
        path = os.path.join(incoming, f"upload-{secrets.token_hex(6)}.tar")
        name = ""
        try:
            await hass.async_add_executor_job(lambda: os.makedirs(incoming, exist_ok=True))
            while (part := await reader.next()) is not None:
                if part.name != "file":
                    continue
                name = os.path.basename(part.filename or "package.tar")[:120]
                size = 0
                handle = await hass.async_add_executor_job(open, path, "wb")
                try:
                    # read in chunks: no request size limit applies then (backup/util.py iter_upload_chunks)
                    while chunk := await part.read_chunk(_CHUNK):
                        size += len(chunk)
                        if size > UPLOAD_MAX:
                            return self.json_message("The file is larger than a PanelOS package can be.", 400)
                        await hass.async_add_executor_job(handle.write, chunk)
                finally:
                    await hass.async_add_executor_job(handle.close)
                break
            if not name:
                return self.json_message("No file", 400)
            result = await updates.async_import(path, name, remove=True)
        finally:
            await hass.async_add_executor_job(_remove_file, path)
        return self.json(result, 200 if result["ok"] else 400)


# -- the page's commands --------------------------------------------------------------------------

_TIME = vol.All(str, vol.Match(r"^([01]\d|2[0-3]):[0-5]\d$"))


@websocket_api.require_admin
@websocket_api.websocket_command(
    {
        vol.Required("type"): "panelos/page/update",
        vol.Required("action"): vol.In(("check", "install", "restart", "rollback", "cancel", "restart_at", "prereleases", "forget", "android")),
        vol.Optional("entry_id"): str,
        vol.Optional("version"): vol.All(str, vol.Length(max=32)),
        vol.Optional("time"): vol.Any(None, _TIME),
        vol.Optional("value"): bool,
        vol.Optional("name"): vol.All(str, vol.Length(max=200)),
    }
)
@websocket_api.async_response
async def ws_page_update(hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]) -> None:
    """The update commands of the PanelOS page: check now, install, restart now, roll back, cancel, the restart time,
    pre-releases on or off, a refused package forgotten, reboot to Android."""
    updates = _updates(hass)
    action = msg["action"]
    try:
        if action == "check":
            await updates.async_check(force=True)
        elif action == "prereleases":
            await updates.async_set_prereleases(bool(msg.get("value")))
        elif action == "forget":
            updates.forget_refused(msg.get("name", ""))
        else:
            entry = hass.config_entries.async_get_entry(msg.get("entry_id", ""))
            panel: Panel | None = getattr(entry, "runtime_data", None) if entry and entry.domain == DOMAIN else None
            if panel is None:
                connection.send_error(msg["id"], "not_found", "No loaded PanelOS entry")
                return
            if action == "install":
                await updates.async_install(panel, msg.get("version") or None)
            elif action == "restart":
                await updates.async_restart(panel, "now")
            elif action == "rollback":
                await updates.async_rollback(panel)
            elif action == "cancel":
                await updates.async_cancel(panel)
            elif action == "android":
                await updates.async_to_android(panel)
            else:
                await updates.async_set_restart_at(panel, msg.get("time"))
    except HomeAssistantError as err:
        connection.send_error(msg["id"], "update_failed", str(err))
        return
    connection.send_result(msg["id"])


async def async_setup_updates(hass: HomeAssistant) -> Updates:
    """The update manager, its views and its page command (once per run)."""
    updates = Updates(hass)
    await updates.async_load()
    hass.data.setdefault(DOMAIN, {})["updates"] = updates
    hass.http.register_view(UpdateFileView)
    hass.http.register_view(UpdateUploadView)
    websocket_api.async_register_command(hass, ws_page_update)
    updates.async_start()
    return updates
