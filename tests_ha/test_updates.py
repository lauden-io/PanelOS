"""Updates from Home Assistant (custom_components/panelos/updates.py, update.py): the update entity, releases on
GitHub (mocked), packages built by their user, the files the panels fetch, automatic updates, the PanelOS page's
commands.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config). Packages are
signed with throwaway keys made here; the release keys are patched in for the test only.
"""

from __future__ import annotations

import base64
from datetime import timedelta
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import time
from types import SimpleNamespace

import aiohttp
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
import pytest

from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.helpers import entity_registry as er
from homeassistant.setup import async_setup_component
from homeassistant.util import dt as dt_util
from pytest_homeassistant_custom_component.common import MockConfigEntry

PANEL = "test-panel"
RELEASES = "https://api.github.com/repos/lauden-io/PanelOS/releases"
DOWNLOAD = "https://github.com/lauden-io/PanelOS/releases/download/v{v}/panelos-{v}-nspanel-pro-86.tar"
SIG = "https://github.com/lauden-io/PanelOS/releases/download/v{v}/manifest.sig"
# the parts as tools/panelos_package.py names them (file: part name)
# the UI bundle larger than the first bytes read for the manifest (256 KiB), as a real one is
PARTS = {"kernel.bin": b"K" * 3000, "ramdisk.cpio.xz": b"R" * 1500, "panelos-ui.squashfs": b"U" * 300000, "panelos-web.squashfs": b"W" * 20000}
NAMES = {"kernel.bin": "kernel", "ramdisk.cpio.xz": "ramdisk", "panelos-ui.squashfs": "ui", "panelos-web.squashfs": "web"}


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


def b64(hex_key: str) -> str:
    return base64.b64encode(bytes.fromhex(hex_key)).decode()


def new_key() -> tuple[Ed25519PrivateKey, str]:
    private = Ed25519PrivateKey.generate()
    return private, private.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()


def manifest_of(version: str, min_integration: str = "0.0.1", min_from: str = "0.1.0") -> bytes:
    return json.dumps({
        "format": 1, "version": version, "model": "nspanel-pro-86", "min_from": min_from, "min_integration": min_integration,
        "released": "2026-12-01", "boot": {"cmdline": "console=ttyFIQ0 rdinit=/init", "page_size": 2048},
        "parts": [{"name": NAMES[n], "file": n, "size": len(b), "sha256": hashlib.sha256(b).hexdigest()} for n, b in PARTS.items()],
    }, indent=2).encode() + b"\n"


def package(private: Ed25519PrivateKey, version: str, *, min_integration: str = "0.0.1", min_from: str = "0.1.0", damaged: bool = False) -> bytes:
    """A package as tools/panelos_package.py builds and signs it: the manifest first, the signature appended last."""
    manifest = manifest_of(version, min_integration, min_from)
    members = [("manifest.json", manifest)]
    members += [(n, (b"X" * len(b) if damaged and n == "kernel.bin" else b)) for n, b in PARTS.items()]
    members += [("manifest.sig", private.sign(manifest))]
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, body in members:
            info = tarfile.TarInfo(name)
            info.size = len(body)
            tar.addfile(info, io.BytesIO(body))
    return buf.getvalue()


def release_json(version: str, data: bytes, *, prerelease: bool = False, body: str = "Fixes and new looks.", sig: bool = True) -> dict:
    release = {
        "tag_name": f"v{version}", "name": f"PanelOS {version}", "draft": False, "prerelease": prerelease, "body": body,
        "html_url": f"https://github.com/lauden-io/PanelOS/releases/tag/v{version}", "published_at": "2026-12-01T10:00:00Z",
        "assets": [
            {"name": "panelos.zip", "size": 10, "browser_download_url": "https://github.com/lauden-io/PanelOS/releases/download/x/panelos.zip", "digest": None},
            {"name": f"panelos-{version}-nspanel-pro-86.tar", "size": len(data), "browser_download_url": DOWNLOAD.format(v=version),
             "digest": "sha256:" + hashlib.sha256(data).hexdigest()},
        ],
    }
    if sig:
        release["assets"].append({"name": "manifest.sig", "size": 64, "browser_download_url": SIG.format(v=version), "digest": None})
    return release


async def setup(hass: HomeAssistant, tmp_path: Path, options: dict | None = None) -> MockConfigEntry:
    hass.config.config_dir = str(tmp_path)
    # a core integration (set up with Home Assistant itself, not in these tests)
    assert await async_setup_component(hass, "persistent_notification", {})
    entry = MockConfigEntry(domain="panelos", data={"panel_id": PANEL}, options=options or {}, unique_id=PANEL, title="Test panel")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    assert entry.state is ConfigEntryState.LOADED
    return entry


def mod(name: str):
    return sys.modules[f"custom_components.panelos.{name}"]


class Sim:
    """A panel (or the page) on a websocket: commands answered in order, the events kept."""

    def __init__(self, ws) -> None:
        self.ws = ws
        self.id = 0
        self.events: list[dict] = []

    async def call(self, **msg) -> dict:
        self.id += 1
        mid = self.id
        await self.ws.send_json({"id": mid, **msg})
        while True:
            answer = await self.ws.receive_json(timeout=10)
            if answer.get("id") == mid and answer.get("type") == "result":
                return answer
            self.events.append(answer)

    async def subscribe(self) -> None:
        assert (await self.call(type="panelos/subscribe", panel_id=PANEL))["success"]

    async def report(self, **update) -> None:
        answer = await self.call(type="panelos/report", panel_id=PANEL, update=update)
        assert answer["success"], answer

    async def show(self) -> dict:
        """The next update command ({"update": {...}} on the subscription)."""
        while True:
            while self.events:
                command = self.events.pop(0).get("event", {}).get("update")
                if command:
                    return command
            self.events.append(await self.ws.receive_json(timeout=5))

    def no_show(self) -> bool:
        return not any("update" in e.get("event", {}) for e in self.events)


def report(**extra) -> dict:
    return {"installed": "0.1.0", "slot": "recovery", "slots": {"recovery": "0.1.0", "boot": "0.0.9"}, "android_kept": False,
            "state": "idle", "target": None, "progress": None, "error": None, "rollback_available": True, "free_bytes": 5_000_000_000, **extra}


def entity_id(hass: HomeAssistant) -> str:
    return er.async_get(hass).async_get_entity_id("update", "panelos", f"{PANEL}-update")


async def test_no_update_report(hass, hass_ws_client, tmp_path):
    """A panel that reports no update (its system is older): the entity shows its version, nothing to install."""
    await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    assert (await panel.call(type="panelos/report", panel_id=PANEL, states={"app_version": "0.0.9"}))["success"]
    await hass.async_block_till_done()
    state = hass.states.get(entity_id(hass))
    assert state.attributes["installed_version"] == "0.0.9"
    assert state.attributes["latest_version"] == "0.0.9"
    assert state.attributes["supported_features"] == 16
    page = Sim(await hass_ws_client(hass))
    await page.call(type="panelos/page/subscribe")
    data = (await page.ws.receive_json())["event"] if not page.events else page.events[0]["event"]
    assert data["panels"][0]["update"]["supported"] is False
    assert data["updates"]["packages"] == []


async def test_github_release_install(hass, hass_ws_client, hass_client, aioclient_mock, tmp_path):
    private, public = new_key()
    data = package(private, "0.1.1")
    aioclient_mock.get(RELEASES, json=[release_json("0.1.1", data), release_json("0.1.2", package(private, "0.1.2"), prerelease=True)])
    aioclient_mock.get(DOWNLOAD.format(v="0.1.1"), content=data)
    aioclient_mock.get(SIG.format(v="0.1.1"), content=private.sign(manifest_of("0.1.1")))
    await setup(hass, tmp_path)
    keys_before = dict(mod("updates").RELEASE_KEYS)
    mod("updates").RELEASE_KEYS["release"] = public
    try:
        panel = Sim(await hass_ws_client(hass))
        await panel.subscribe()
        await panel.report(**report())
        page = Sim(await hass_ws_client(hass))
        assert (await page.call(type="panelos/page/update", action="check"))["success"]
        await hass.async_block_till_done()
        # the pre-release stays out; the manifest was read from the package's first bytes (a Range request)
        updates = hass.data["panelos"]["updates"]
        assert [r["version"] for r in updates.data["releases"]] == ["0.1.1"]
        assert updates.data["releases"][0]["manifest"]["min_from"] == "0.1.0"
        assert updates.data["releases"][0]["verified"] is True
        assert any((h or {}).get("Range") == "bytes=0-262143" for _m, _u, _d, h in aioclient_mock.mock_calls)
        eid = entity_id(hass)
        state = hass.states.get(eid)
        assert state.state == "on"
        assert state.attributes["latest_version"] == "0.1.1"
        assert state.attributes["release_url"].endswith("/v0.1.1")
        notes = await page.call(type="update/release_notes", entity_id=eid)
        assert notes["result"] == "Fixes and new looks."

        await hass.services.async_call("update", "install", {"entity_id": eid}, blocking=True)
        show = await panel.show()
        assert show == {"action": "stage", "version": "0.1.1", "files_url": "/api/panelos/update/0.1.1/"}
        # unpacked into Home Assistant's cache folder (left out of backups)
        assert (tmp_path / ".cache" / "panelos" / "updates" / "0.1.1" / "kernel.bin").read_bytes() == PARTS["kernel.bin"]
        assert not (tmp_path / ".cache" / "panelos" / "downloads").exists() or not os.listdir(tmp_path / ".cache" / "panelos" / "downloads")

        client = await hass_client()
        resp = await client.get("/api/panelos/update/0.1.1/panelos-ui.squashfs")
        assert resp.status == 200 and await resp.read() == PARTS["panelos-ui.squashfs"]
        resp = await client.get("/api/panelos/update/0.1.1/panelos-ui.squashfs", headers={"Range": "bytes=100-199"})
        assert resp.status == 206 and await resp.read() == PARTS["panelos-ui.squashfs"][100:200]
        assert (await client.get("/api/panelos/update/0.1.1/manifest.sig")).status == 200
        assert (await client.get("/api/panelos/update/0.1.1/secrets.yaml")).status == 404
        assert (await client.get("/api/panelos/update/0.9.9/kernel.bin")).status == 404
        assert (await client.get("/api/panelos/update/..%2F..%2Fsecrets.yaml/kernel")).status in (400, 404)

        await panel.report(**report(state="downloading", target="0.1.1", progress=40))
        await hass.async_block_till_done()
        state = hass.states.get(eid)
        assert state.attributes["in_progress"] is True and state.attributes["update_percentage"] == 40
        # ready: installed by hand with automatic updates off, so the panel's countdown card at a quiet moment
        await panel.report(**report(state="ready_to_restart", target="0.1.1", progress=100))
        assert await panel.show() == {
            "action": "restart", "version": "0.1.1", "files_url": "/api/panelos/update/0.1.1/", "when": "quiet", "card": "countdown",
        }
        await panel.report(**report(installed="0.1.1", slots={"recovery": "0.1.1", "boot": "0.1.0"}, state="installed"))
        await hass.async_block_till_done()
        state = hass.states.get(eid)
        assert state.state == "off" and state.attributes["installed_version"] == "0.1.1"
        assert updates.result(hass.config_entries.async_entries("panelos")[0].runtime_data)["ok"] is True
    finally:
        mod("updates").RELEASE_KEYS.clear()
        mod("updates").RELEASE_KEYS.update(keys_before)


async def test_release_not_signed_with_release_key(hass, hass_ws_client, aioclient_mock, tmp_path):
    """A package from GitHub signed with another key than the release keys is refused, and the reason shown."""
    private, _public = new_key()
    data = package(private, "0.1.1")
    aioclient_mock.get(RELEASES, json=[release_json("0.1.1", data, sig=False)])
    aioclient_mock.get(DOWNLOAD.format(v="0.1.1"), content=data)
    await setup(hass, tmp_path)
    assert set(mod("update_keys").RELEASE_KEYS) == {"release", "backup"}
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    page = Sim(await hass_ws_client(hass))
    await page.call(type="panelos/page/update", action="check")
    await hass.async_block_till_done()
    # without a signature beside the package it is offered on its manifest, and refused once downloaded
    assert hass.data["panelos"]["updates"].data["releases"][0]["verified"] is False
    assert hass.states.get(entity_id(hass)).state == "on"
    answer = await page.call(type="panelos/page/update", action="install", entry_id=hass.config_entries.async_entries("panelos")[0].entry_id)
    assert not answer["success"] and "release key" in answer["error"]["message"]
    await hass.async_block_till_done()
    state = hass.states.get(entity_id(hass))
    assert state.state == "off"
    assert "not signed with a PanelOS release key" in state.attributes["release_summary"]
    assert not (tmp_path / ".cache" / "panelos" / "updates" / "0.1.1").exists()


async def test_min_integration_and_rate_limit(hass, hass_ws_client, aioclient_mock, tmp_path):
    private, public = new_key()
    data = package(private, "0.1.7", min_integration="9.0.0")
    aioclient_mock.get(RELEASES, json=[release_json("0.1.7", data)])
    aioclient_mock.get(DOWNLOAD.format(v="0.1.7"), content=data)
    aioclient_mock.get(SIG.format(v="0.1.7"), content=private.sign(manifest_of("0.1.7", "9.0.0")))
    await setup(hass, tmp_path)
    keys_before = dict(mod("updates").RELEASE_KEYS)
    mod("updates").RELEASE_KEYS["release"] = public
    try:
        panel = Sim(await hass_ws_client(hass))
        await panel.subscribe()
        await panel.report(**report())
        page = Sim(await hass_ws_client(hass))
        await page.call(type="panelos/page/update", action="check")
        await hass.async_block_till_done()
        state = hass.states.get(entity_id(hass))
        assert state.state == "off"
        assert "needs the PanelOS integration 9.0.0 or later" in state.attributes["release_summary"]
        # GitHub's limit for requests without a login: said plainly, the releases kept
        aioclient_mock.clear_requests()
        aioclient_mock.get(RELEASES, status=403, headers={"x-ratelimit-remaining": "0", "x-ratelimit-reset": "1893456000"})
        updates = hass.data["panelos"]["updates"]
        updates._last_check = None
        await updates.async_check(force=True)
        assert "limit for checks without a login" in updates.data["error"]
        assert [r["version"] for r in updates.data["releases"]] == ["0.1.7"]
    finally:
        mod("updates").RELEASE_KEYS.clear()
        mod("updates").RELEASE_KEYS.update(keys_before)


async def test_a_check_in_the_machines_first_minute(hass, aioclient_mock, tmp_path, monkeypatch):
    """The monotonic clock starts with the machine: a check asked for in its first minute asks GitHub, one asked for
    again within a minute does not, one a minute later does."""
    aioclient_mock.get(RELEASES, json=[])
    await setup(hass, tmp_path)
    clock = [5.0]
    monkeypatch.setattr(mod("updates"), "time", SimpleNamespace(monotonic=lambda: clock[0], time=time.time))
    updates = hass.data["panelos"]["updates"]
    await updates.async_check(force=True)
    assert aioclient_mock.call_count == 1
    clock[0] = 30.0
    await updates.async_check(force=True)
    assert aioclient_mock.call_count == 1
    clock[0] = 66.0
    await updates.async_check(force=True)
    assert aioclient_mock.call_count == 2


async def test_failure_notified(hass, hass_ws_client, tmp_path):
    await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    await panel.report(**report(state="failed", target="0.1.1", error="No health check within 180 s"))
    await hass.async_block_till_done()
    page = Sim(await hass_ws_client(hass))
    notes = (await page.call(type="persistent_notification/get"))["result"]
    ours = [n for n in notes if n["notification_id"].startswith("panelos_update_")]
    assert len(ours) == 1 and "No health check within 180 s" in ours[0]["message"]
    # the panel knows it by its id (its own message about the same failure stands back for it)
    configs = [e["event"]["config"] for e in panel.events if "config" in e.get("event", {})]
    assert configs and configs[-1]["update_notification_id"] == ours[0]["notification_id"]
    state = hass.states.get(entity_id(hass))
    assert "failed: No health check within 180 s" in state.attributes["release_summary"]
    # the same failure reported again (a reconnect) is not notified twice
    await hass.services.async_call("persistent_notification", "dismiss", {"notification_id": ours[0]["notification_id"]}, blocking=True)
    await panel.report(**report(state="failed", target="0.1.1", error="No health check within 180 s", free_bytes=1))
    await hass.async_block_till_done()
    assert not [n for n in (await page.call(type="persistent_notification/get"))["result"] if n["notification_id"].startswith("panelos_update_")]


async def upload(client, data: bytes, name: str = "panelos-0.1.7-dev.1-nspanel-pro-86.tar"):
    form = aiohttp.FormData()
    form.add_field("file", data, filename=name, content_type="application/x-tar")
    resp = await client.post("/api/panelos/update/upload", data=form)
    return resp.status, await resp.json()


async def test_own_package(hass, hass_ws_client, hass_client, hass_read_only_access_token, tmp_path):
    builder, builder_public = new_key()
    _other, other_public = new_key()
    await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    client = await hass_client()
    # administrators only
    status, _body = await upload(await hass_client(hass_read_only_access_token), package(builder, "0.1.7-dev.1"))
    assert status == 403
    # a damaged one is refused with the reason, and listed
    status, body = await upload(client, package(builder, "0.1.7-dev.1", damaged=True))
    assert status == 400 and "kernel.bin" in body["reason"] and "damaged" in body["reason"]
    assert hass.data["panelos"]["updates"].page_global()["refused"][0]["name"] == "panelos-0.1.7-dev.1-nspanel-pro-86.tar"
    status, body = await upload(client, package(builder, "0.1.7-dev.1"))
    assert status == 200 and body == {"ok": True, "version": "0.1.7-dev.1", "reason": None}
    assert hass.data["panelos"]["updates"].page_global()["refused"] == []
    await hass.async_block_till_done()
    eid = entity_id(hass)
    state = hass.states.get(eid)
    # the panel reports no keys: offered, the panel decides
    assert state.attributes["latest_version"] == "0.1.7-dev.1"
    assert state.attributes["release_summary"] == "A package you built."
    # a panel that trusts other keys: not offered, with the reason
    await panel.report(**report(keys=[{"name": "release", "ed25519": b64(other_public)}]))
    await hass.async_block_till_done()
    state = hass.states.get(eid)
    assert state.attributes["latest_version"] == "0.1.0"
    assert "Signed with a key this panel does not trust" in state.attributes["release_summary"]
    # its builder's key: offered (checked again with the keys it reports now)
    await panel.report(**report(keys=[{"name": "release", "ed25519": b64(other_public)}, {"name": "builder", "ed25519": b64(builder_public)}]))
    await hass.async_block_till_done()
    assert hass.states.get(eid).attributes["latest_version"] == "0.1.7-dev.1"
    await hass.services.async_call("update", "install", {"entity_id": eid, "version": "0.1.7-dev.1"}, blocking=True)
    assert (await panel.show())["version"] == "0.1.7-dev.1"


async def test_file_view_users(hass, hass_ws_client, hass_client, hass_read_only_access_token, hass_read_only_user, tmp_path):
    builder, _public = new_key()
    await setup(hass, tmp_path)
    client = await hass_client()
    assert (await upload(client, package(builder, "0.1.7-dev.1")))[0] == 200
    url = "/api/panelos/update/0.1.7-dev.1/kernel.bin"
    # a user that is not the panel's: refused
    assert (await (await hass_client(hass_read_only_access_token)).get(url)).status == 403
    # the same user once the panel logs in with it (the first one that is not an administrator to subscribe)
    panel = Sim(await hass_ws_client(hass, hass_read_only_access_token))
    await panel.subscribe()
    resp = await (await hass_client(hass_read_only_access_token)).get(url)
    assert resp.status == 200 and await resp.read() == PARTS["kernel.bin"]


async def test_folder_and_prune(hass, hass_ws_client, aioclient_mock, tmp_path):
    aioclient_mock.get(RELEASES, json=[])
    builder, _public = new_key()
    await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    drop = tmp_path / "panelos" / "updates"
    drop.mkdir(parents=True)
    (drop / "panelos-0.1.7-dev.1-nspanel-pro-86.tar").write_bytes(package(builder, "0.1.7-dev.1"))
    (drop / "broken.tar").write_bytes(b"not a tar")
    updates = hass.data["panelos"]["updates"]
    await updates.async_check(force=True)
    assert "0.1.7-dev.1" in updates.data["packages"]
    # taken in: removed from the folder; the refused one stays, with its reason
    assert sorted(os.listdir(drop)) == ["broken.tar"]
    assert updates.page_global()["refused"][0]["name"] == "broken.tar"
    (drop / "panelos-0.1.7-dev.2-nspanel-pro-86.tar").write_bytes(package(builder, "0.1.7-dev.2"))
    await updates.async_check(force=True)
    await updates.async_prune()
    # the panel needs 0.1.0 and 0.0.9 (not here) and the newest offered: dev.1 goes
    assert sorted(updates.data["packages"]) == ["0.1.7-dev.2"]
    assert sorted(os.listdir(tmp_path / ".cache" / "panelos" / "updates")) == ["0.1.7-dev.2"]
    # an older package than the newest added would go at once: refused with the reason, not taken in quietly
    (drop / "panelos-0.1.7-dev.1-nspanel-pro-86.tar").write_bytes(package(builder, "0.1.7-dev.1"))
    await updates.async_check(force=True)
    assert sorted(updates.data["packages"]) == ["0.1.7-dev.2"]
    refused = {r["name"]: r["reason"] for r in updates.page_global()["refused"]}
    assert "0.1.7-dev.2, added before, is newer" in refused["panelos-0.1.7-dev.1-nspanel-pro-86.tar"]


async def test_a_package_is_tagged_by_its_signature(hass, hass_ws_client, aioclient_mock, tmp_path):
    """A package from the folder signed with a release key is an official build (a pre-release by its version), one
    signed with a key a panel trusts is the user's own build: on the page's offer, the entity and the release notes."""
    aioclient_mock.get(RELEASES, json=[])
    release, release_public = new_key()
    builder, builder_public = new_key()
    entry = await setup(hass, tmp_path)
    keys_before = dict(mod("updates").RELEASE_KEYS)
    mod("updates").RELEASE_KEYS["release"] = release_public
    try:
        panel = Sim(await hass_ws_client(hass))
        await panel.subscribe()
        await panel.report(**report(keys=[{"name": "release", "ed25519": b64(release_public)}, {"name": "builder", "ed25519": b64(builder_public)}]))
        page = Sim(await hass_ws_client(hass))
        drop = tmp_path / "panelos" / "updates"
        drop.mkdir(parents=True)
        updates = hass.data["panelos"]["updates"]
        eid = entity_id(hass)

        async def offered(version: str, data: bytes) -> tuple[dict, dict]:
            (drop / f"panelos-{version}-nspanel-pro-86.tar").write_bytes(data)
            await updates.async_check(force=True)
            await hass.async_block_till_done()
            offer = updates.page_panel(entry.runtime_data)["offer"]
            assert offer["version"] == version
            return offer, hass.states.get(eid).attributes

        offer, attrs = await offered("0.1.1", package(release, "0.1.1"))
        assert (offer["signed"], offer["prerelease"]) == ("release", False)
        assert attrs["release_summary"] == "An official build."
        assert (await page.call(type="update/release_notes", entity_id=eid))["result"].startswith("An official build: PanelOS 0.1.1")
        assert [p["signed"] for p in updates.page_global()["packages"]] == ["release"]

        offer, attrs = await offered("0.1.2-rc.1", package(release, "0.1.2-rc.1"))
        assert (offer["signed"], offer["prerelease"]) == ("release", True)
        assert attrs["release_summary"] == "An official pre-release."

        offer, attrs = await offered("0.1.3-dev.1", package(builder, "0.1.3-dev.1"))
        assert (offer["signed"], offer["prerelease"]) == ("panel", False)
        assert attrs["release_summary"] == "A package you built."
        assert (await page.call(type="update/release_notes", entity_id=eid))["result"].startswith("A package you built: PanelOS 0.1.3-dev.1")
    finally:
        mod("updates").RELEASE_KEYS.clear()
        mod("updates").RELEASE_KEYS.update(keys_before)


async def test_auto_update_window(hass, hass_ws_client, hass_client, aioclient_mock, tmp_path):
    aioclient_mock.get(RELEASES, json=[])
    builder, _public = new_key()
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    assert (await upload(await hass_client(), package(builder, "0.1.7-dev.1")))[0] == 200
    await hass.async_block_till_done()
    assert panel.no_show()
    now = dt_util.now()
    window = {"mode": "window", "from": (now - timedelta(hours=1)).strftime("%H:%M"), "to": (now + timedelta(hours=1)).strftime("%H:%M")}
    page = Sim(await hass_ws_client(hass))
    assert (await page.call(type="panelos/page/options", entry_id=entry.entry_id, options={"auto_update": window}))["success"]
    await hass.async_block_till_done()
    assert (await panel.show())["action"] == "stage"
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1"))
    show = await panel.show()
    assert show["action"] == "restart" and show["when"] == "quiet" and 0 < show["within"] <= 3600 and show["card"] == "countdown"
    # once per window (the minute's look, two minutes on)
    hass.data["panelos"]["updates"]._tick(dt_util.utcnow() + timedelta(minutes=2))
    await hass.async_block_till_done()
    await panel.call(type="panelos/alive", panel_id=PANEL)
    assert panel.no_show()


def history(hass: HomeAssistant) -> list[str]:
    """The panel's update history, oldest first (the texts)."""
    entry = hass.config_entries.async_entries("panelos")[0]
    return [e["text"] for e in hass.data["panelos"]["updates"].page_panel(entry.runtime_data)["history"]]


async def test_auto_update_at_a_time_i_pick(hass, hass_ws_client, hass_client, aioclient_mock, tmp_path):
    """"Ask to restart" is gone: a panel set to it counts as "At a time I pick". The panel asks with its card (no
    notification here); a time picked on the panel is reported and kept; one picked on the page goes to the panel (the
    panel restarts by itself then); Restart now is at once."""
    aioclient_mock.get(RELEASES, json=[])
    builder, _public = new_key()
    entry = await setup(hass, tmp_path, options={"auto_update": {"mode": "ask"}})
    updates = hass.data["panelos"]["updates"]
    assert updates.page_panel(entry.runtime_data)["auto"]["mode"] == "time"
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    assert (await upload(await hass_client(), package(builder, "0.1.7-dev.1")))[0] == 200
    assert (await panel.show())["action"] == "stage"
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1"))
    show = await panel.show()
    assert show["action"] == "restart" and show["card"] == "ask" and "at" not in show and "within" not in show
    page = Sim(await hass_ws_client(hass))
    notes = (await page.call(type="persistent_notification/get"))["result"]
    assert not [n for n in notes if n["notification_id"].startswith("panelos_update_")]
    # the panel says it asks: a reconnect sends nothing again
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1", restart={"card": "ask"}))
    await panel.call(type="panelos/alive", panel_id=PANEL)
    assert panel.no_show()
    # a day and a time picked on the panel
    at = int((dt_util.utcnow() + timedelta(days=2)).timestamp())
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1", restart={"at": at, "picked": "panel"},
                                choice={"id": 1, "what": "set", "card": "ask", "at": at, "time": at - 172800}))
    await hass.async_block_till_done()
    kept = updates.page_panel(entry.runtime_data)
    assert kept["restart_at"]["by"] == "panel"
    assert dt_util.parse_datetime(kept["restart_at"]["at"]).timestamp() == at
    when = mod("updates").local_when(dt_util.utc_from_timestamp(at))
    assert history(hass)[-1] == f"Asked on the panel: restart set for {when}."
    # the same report again (a reconnect): logged once
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1", restart={"at": at, "picked": "panel"},
                                choice={"id": 1, "what": "set", "card": "ask", "at": at, "time": at - 172800}, free_bytes=7))
    assert history(hass).count(f"Asked on the panel: restart set for {when}.") == 1
    # a time picked on the page: the later pick, sent to the panel
    hhmm = (dt_util.now() + timedelta(minutes=30)).strftime("%H:%M")
    assert (await page.call(type="panelos/page/update", action="restart_at", entry_id=entry.entry_id, time=hhmm))["success"]
    show = await panel.show()
    assert show["action"] == "restart" and show["when"] == "quiet" and isinstance(show["at"], int) and "card" not in show
    assert dt_util.as_local(dt_util.utc_from_timestamp(show["at"])).strftime("%H:%M") == hhmm
    assert history(hass)[-1].startswith("Restart time changed in Home Assistant to ")
    # Restart now on the page: at once
    assert (await page.call(type="panelos/page/update", action="restart", entry_id=entry.entry_id))["success"]
    show = await panel.show()
    assert show["action"] == "restart" and show["when"] == "now" and "card" not in show
    assert history(hass)[-1] == "Restarted from Home Assistant."
    assert history(hass)[:2] == ["Downloaded automatically.", "Ready, waiting for the restart."]
    # the panel's state reported again after Home Assistant's restart (no report before it): not logged twice
    hass.data["panelos"]["updates"].reported(entry.runtime_data, None)
    assert history(hass).count("Ready, waiting for the restart.") == 1


async def test_update_history_off_and_window(hass, hass_ws_client, hass_client, aioclient_mock, tmp_path):
    """The update history: an install started here (Off), the countdown postponed on the panel, Restart now, a start the
    update did not ask for, installed; then a window: postponed to the next window, no quiet moment; a failure."""
    aioclient_mock.get(RELEASES, json=[])
    builder, _public = new_key()
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    assert (await upload(await hass_client(), package(builder, "0.1.7-dev.1")))[0] == 200
    page = Sim(await hass_ws_client(hass))
    assert (await page.call(type="panelos/page/update", action="install", entry_id=entry.entry_id, version="0.1.7-dev.1"))["success"]
    assert (await panel.show())["action"] == "stage"
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1"))
    assert (await panel.show())["card"] == "countdown"
    # "later" on the countdown card: postponed, only Restart now here restarts it
    await panel.report(**report(state="ready_to_restart", target="0.1.7-dev.1", restart={"postponed": "off"},
                                choice={"id": 1, "what": "later", "card": "countdown", "time": 1_800_000_000}))
    await hass.async_block_till_done()
    data = hass.data["panelos"]["updates"].page_panel(entry.runtime_data)
    assert data["report"]["restart"] == {"card": None, "at": None, "picked": None, "postponed": "off"}
    assert history(hass) == [
        "Download started from Home Assistant.",
        "Ready, waiting for the restart.",
        "Countdown on the panel: postponed until a restart from Home Assistant.",
    ]
    # weeks later a power cut: the panel goes straight on into the new version and reports it from there
    await panel.report(**report(installed="0.1.7-dev.1", state="testing", target="0.1.7-dev.1",
                                choice={"id": 2, "what": "unasked", "time": 1_800_000_100}))
    await panel.report(**report(installed="0.1.7-dev.1", state="installed", target="0.1.7-dev.1",
                                choice={"id": 2, "what": "unasked", "time": 1_800_000_100}))
    await hass.async_block_till_done()
    assert history(hass)[-2:] == [
        "The panel restarted on its own (a power cut, for example) and started the new version.",
        "Installed; it started properly.",
    ]

    # a window: the countdown card in it; "later" waits for the next window; no quiet moment in one; a failure
    hass.config_entries.async_update_entry(entry, options={"auto_update": {"mode": "window", "from": "01:00", "to": "03:00"}})
    await hass.async_block_till_done()
    rep = report(installed="0.1.7-dev.1", state="ready_to_restart", target="0.1.7-dev.2")
    await panel.report(**rep)
    await panel.report(**{**rep, "restart": {"postponed": "window"}, "choice": {"id": 1, "what": "later", "card": "countdown", "time": 1_800_000_200}})
    await panel.report(**{**rep, "error": "No quiet moment came before the time window ended, so the panel did not restart; PanelOS 0.1.7-dev.2 stays ready for the next window."})
    await panel.report(**{**rep, "state": "failed", "error": "PanelOS 0.1.7-dev.2 did not start on this panel; the panel went back to 0.1.7-dev.1."})
    await hass.async_block_till_done()
    assert history(hass)[-4:] == [
        "Ready, waiting for the restart.",
        "Countdown on the panel in the 01:00\u201303:00 window: postponed to the next window.",
        "No quiet moment in the 01:00\u201303:00 window; waiting for the next one.",
        "Failed: PanelOS 0.1.7-dev.2 did not start on this panel; the panel went back to 0.1.7-dev.1. Still running PanelOS 0.1.7-dev.1.",
    ]
    # the last 100 kept
    updates = hass.data["panelos"]["updates"]
    for i in range(120):
        updates._log(entry.runtime_data, f"Entry {i}.")
    assert len(history(hass)) == 100 and history(hass)[-1] == "Entry 119."


async def test_rollback_cancel(hass, hass_ws_client, tmp_path):
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    page = Sim(await hass_ws_client(hass))
    assert (await page.call(type="panelos/page/update", action="rollback", entry_id=entry.entry_id))["success"]
    assert await panel.show() == {"action": "rollback", "version": "0.0.9", "files_url": "/api/panelos/update/0.0.9/"}
    answer = await page.call(type="panelos/page/update", action="cancel", entry_id=entry.entry_id)
    assert not answer["success"] and "Nothing to cancel" in answer["error"]["message"]
    await panel.report(**report(state="downloading", target="0.1.1", progress=3))
    assert (await page.call(type="panelos/page/update", action="cancel", entry_id=entry.entry_id))["success"]
    assert (await panel.show())["action"] == "cancel"
    # an older integration's report schema refused "update": this one takes it, and an odd one is cleaned
    answer = await panel.call(type="panelos/report", panel_id=PANEL, update={"state": "??", "progress": "x"})
    assert answer["success"]


async def test_the_same_version_installed_again_after_a_roll_back_is_in_the_history(hass, hass_ws_client, tmp_path):
    """Install, roll back, install the same version again: the second round has its own history entries and result."""
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    page = Sim(await hass_ws_client(hass))
    updates = hass.data["panelos"]["updates"]

    async def install_round() -> None:
        await panel.report(**report(installed="0.0.9", slot="boot", slots={"recovery": "0.1.0", "boot": "0.0.9"}))
        await panel.report(**report(installed="0.0.9", slot="boot", state="ready_to_restart", target="0.1.0"))
        await panel.report(**report(state="installed"))

    await install_round()
    first = updates.page_panel(entry.runtime_data)["result"]["at"]
    assert (await page.call(type="panelos/page/update", action="rollback", entry_id=entry.entry_id))["success"]
    assert (await panel.show())["action"] == "rollback"
    await panel.report(**report(installed="0.0.9", slot="boot", slots={"recovery": "0.1.0", "boot": "0.0.9"}))
    assert updates.page_panel(entry.runtime_data)["result"] is None
    await install_round()
    texts = [e["text"] for e in updates.page_panel(entry.runtime_data)["history"]]
    assert texts.count("Ready, waiting for the restart.") == 2
    assert texts.count("Installed; it started properly.") == 2
    assert "Rolled back to PanelOS 0.0.9." in texts
    assert updates.page_panel(entry.runtime_data)["result"]["at"] >= first


async def test_android_kept_no_rollback_no_cancel_once_written(hass, hass_ws_client, tmp_path):
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    kept = {"slot": "recovery", "slots": None, "android_kept": True, "rollback_available": False}
    await panel.report(**report(**kept))
    page = Sim(await hass_ws_client(hass))
    answer = await page.call(type="panelos/page/update", action="rollback", entry_id=entry.entry_id)
    assert not answer["success"] and "no previous version" in answer["error"]["message"]
    # the download can still be cancelled; once written over the running version it cannot
    await panel.report(**report(**kept, state="downloading", target="0.1.1", progress=3))
    assert (await page.call(type="panelos/page/update", action="cancel", entry_id=entry.entry_id))["success"]
    assert (await panel.show())["action"] == "cancel"
    await panel.report(**report(**kept, state="ready_to_restart", target="0.1.1"))
    answer = await page.call(type="panelos/page/update", action="cancel", entry_id=entry.entry_id)
    assert not answer["success"] and "cannot be cancelled" in answer["error"]["message"]
    assert panel.no_show()


async def test_the_system_that_runs_already_and_another_build_of_it(hass, hass_ws_client, tmp_path):
    """A stage of the system the panel runs installs nothing: one plain history line per stage, the result says so, no
    second "installed" line. Another build of the same version that failed: no "it runs PanelOS x" after "the update to x"."""
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    runs = {"installed": "0.1.1", "slots": {"recovery": "0.1.1", "boot": "0.1.0"}}
    await panel.report(**report(**runs, state="installed", target="0.1.1"))
    await panel.report(**report(**runs, state="downloading", target="0.1.1", progress=0))
    same = {"version": "0.1.1", "time": 1_800_000_000}
    await panel.report(**report(**runs, state="installed", target="0.1.1", same_image=same))
    await hass.async_block_till_done()
    line = "Already running on the panel: nothing to install."
    assert history(hass).count(line) == 1, history(hass)
    # (the one before is the install of 0.1.1 itself)
    assert history(hass).count("Installed; it started properly.") == 1, history(hass)
    result = hass.data["panelos"]["updates"].page_panel(entry.runtime_data)["result"]
    assert result["ok"] and result["same"] and result["version"] == "0.1.1"
    # reported again (a reconnect): not noted twice; another such stage later: noted again
    await panel.report(**report(**runs, state="installed", target="0.1.1", same_image=same, free_bytes=1))
    await hass.async_block_till_done()
    assert history(hass).count(line) == 1
    await panel.report(**report(**runs, state="installed", target="0.1.1", same_image={"version": "0.1.1", "time": 1_800_000_600}))
    await hass.async_block_till_done()
    assert history(hass).count(line) == 2
    # another build of 0.1.1 failed: the panel's reason says what it runs
    await panel.report(**report(**runs, state="failed", target="0.1.1", error="PanelOS 0.1.1 did not start on this panel; the panel went back to the build of PanelOS 0.1.1 it ran before."))
    await hass.async_block_till_done()
    page = Sim(await hass_ws_client(hass))
    notes = [n for n in (await page.call(type="persistent_notification/get"))["result"] if n["notification_id"].startswith("panelos_update_")]
    assert len(notes) == 1 and "the build of PanelOS 0.1.1 it ran before" in notes[0]["message"]
    assert "It runs PanelOS" not in notes[0]["message"], notes[0]["message"]
    assert not [t for t in history(hass) if "Still running" in t]
    # an update to another version: it still says what the panel runs
    await panel.report(**report(**runs, state="failed", target="0.1.2", error="PanelOS 0.1.2 did not start on this panel; the panel went back to 0.1.1."))
    await hass.async_block_till_done()
    notes = [n for n in (await page.call(type="persistent_notification/get"))["result"] if n["notification_id"].startswith("panelos_update_")]
    assert "It runs PanelOS 0.1.1." in notes[0]["message"]


async def test_an_update_restarting_away_and_its_app_crashing(hass, hass_ws_client, tmp_path):
    """An update after its restart stays under way while the panel is away (no time limit), and ends only with the
    panel's report: installed, failed, or its app crashing after the restart (shown then, Install refused)."""
    entry = await setup(hass, tmp_path)
    updates = hass.data["panelos"]["updates"]
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(**report())
    await panel.report(**report(state="restarting", target="0.1.1"))
    await hass.async_block_till_done()
    data = updates.page_panel(entry.runtime_data)
    assert data["busy"] and data["step"] == "restarting" and data["crashing"] is None
    assert hass.states.get(entity_id(hass)).attributes["in_progress"] is True
    # the panel restarts: away, still under way (the page counts how long it has been away)
    await panel.ws.close()
    await hass.async_block_till_done()
    page_panel = mod("page")._page_data(hass)["panels"][0]
    assert page_panel["connected"] is False and isinstance(page_panel["away_for"], float) and page_panel["away_for"] >= 0
    assert page_panel["update"]["busy"] and page_panel["update"]["step"] == "restarting"
    # long after: still under way (no failure made up by a timer)
    with pytest.MonkeyPatch.context() as mp:
        later = time.monotonic() + 3600
        mp.setattr(mod("updates").time, "monotonic", lambda: later)
        assert updates.progress(entry.runtime_data)[0] is True
    # the new version comes and its app crashes and starts again: the update is not running properly
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    assert mod("page")._page_data(hass)["panels"][0]["away_for"] is None
    await panel.report(**report(state="testing", target="0.1.1"))
    await panel.report(**report(state="testing", target="0.1.1", crashes=2))
    await hass.async_block_till_done()
    data = updates.page_panel(entry.runtime_data)
    assert data["busy"] is False and data["crashing"] == {"version": "0.1.1", "count": 2, "step": "testing"}
    state = hass.states.get(entity_id(hass))
    assert state.attributes["in_progress"] is False
    assert "PanelOS 0.1.1 is not running properly: its app has crashed 2 times since the restart." == state.attributes["release_summary"]
    line = "Its app crashed after the restart."
    assert history(hass).count(line) == 1
    page = Sim(await hass_ws_client(hass))
    answer = await page.call(type="panelos/page/update", action="install", entry_id=entry.entry_id, version="0.1.1")
    assert not answer["success"] and "busy with an update" in answer["error"]["message"]
    # more crashes: one history line; no failure notification until the panel reports one
    await panel.report(**report(state="testing", target="0.1.1", crashes=3))
    await hass.async_block_till_done()
    assert history(hass).count(line) == 1
    assert not [n for n in (await page.call(type="persistent_notification/get"))["result"] if n["notification_id"].startswith("panelos_update_")]
    # an odd value is no crash report
    await panel.report(**report(state="testing", target="0.1.1", crashes="many"))
    await hass.async_block_till_done()
    assert updates.page_panel(entry.runtime_data)["crashing"] is None and updates.progress(entry.runtime_data)[0] is True
    # the end the panel reports
    runs = {"installed": "0.1.1", "slots": {"recovery": "0.1.1", "boot": "0.1.0"}}
    await panel.report(**report(**runs, state="installed", target="0.1.1", crashes=1))
    await hass.async_block_till_done()
    data = updates.page_panel(entry.runtime_data)
    assert data["busy"] is False and data["crashing"] is None and data["result"]["ok"]
