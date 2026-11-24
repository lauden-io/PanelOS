"""Reboot to Android from the PanelOS page (updates.py, panel.py): only for a panel that keeps the stock Android, not
while an update is under way, administrators only; the panel's own settings are kept first and given back when the
panel links again after a new install, until it says it holds them.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

from __future__ import annotations

from pathlib import Path

import pytest

from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry

PANEL = "test-panel"
# the panel's own settings as it reports them (settings.json without what the integration sends)
SETTINGS = {"theme": "dark", "brightness": 40, "touch_offset": [1.5, -2.0], "calendar_view": 2, "time_24h": False,
            "alarms": [{"h": 6, "m": 45, "days": [True] * 5 + [False] * 2, "label": "Work", "sound": 2, "on": True, "tone": "", "tone_name": ""}]}


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


async def setup(hass: HomeAssistant, tmp_path: Path) -> MockConfigEntry:
    hass.config.config_dir = str(tmp_path)
    assert await async_setup_component(hass, "persistent_notification", {})
    entry = MockConfigEntry(domain="panelos", data={"panel_id": PANEL}, unique_id=PANEL, title="Test panel")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    assert entry.state is ConfigEntryState.LOADED
    return entry


def update(**extra) -> dict:
    """The update report of a panel that keeps the stock Android (`extra` changes it)."""
    return {"installed": "0.1.0", "slot": "recovery", "slots": None, "android_kept": True, "state": "idle", "target": None,
            "progress": None, "error": None, "rollback_available": False, "free_bytes": 100_000_000, **extra}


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

    async def report(self, **fields) -> None:
        answer = await self.call(type="panelos/report", panel_id=PANEL, **fields)
        assert answer["success"], answer

    def got(self, kind: str) -> list:
        """The events of one kind on the subscription so far ({"update": …}, {"settings": …})."""
        return [e["event"][kind] for e in self.events if kind in e.get("event", {})]

    async def settle(self) -> None:
        """Every event sent so far is in (a ping's answer comes after them)."""
        self.id += 1
        await self.ws.send_json({"id": self.id, "type": "ping"})
        while (answer := await self.ws.receive_json(timeout=10)).get("type") != "pong":
            self.events.append(answer)


async def test_reboot_to_android_keeps_the_settings_and_gives_them_back(hass, hass_ws_client, hass_storage, tmp_path):
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(update=update(), settings=SETTINGS)
    page = Sim(await hass_ws_client(hass))
    answer = await page.call(type="panelos/page/update", action="android", entry_id=entry.entry_id)
    assert answer["success"], answer
    await panel.settle()
    assert panel.got("update") == [{"action": "android"}]
    # stored before the command went out
    kept = hass_storage[f"panelos.pending.{entry.entry_id}"]["data"]["settings"]
    assert kept["values"] == SETTINGS and kept["id"]
    history = [e["text"] for e in hass.data["panelos"]["updates"].page_panel(entry.runtime_data)["history"]]
    assert history[-1].startswith("Reboot to Android from Home Assistant.")
    # its last reports before it goes do not count: nothing was given back on that link
    await panel.report(settings={**SETTINGS, "brightness": 41})
    assert entry.runtime_data.settings_copy == kept
    assert panel.got("settings") == []
    # Home Assistant restarts meanwhile (the entry set up again): the copy is still there
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    assert entry.runtime_data.settings_copy == kept
    # the new install links again: the copy comes on its subscription, again at every link until the panel holds it
    new = Sim(await hass_ws_client(hass))
    await new.subscribe()
    await new.settle()
    assert new.got("settings") == [kept]
    await new.report(settings={"theme": "auto"}, settings_taken="another copy")
    assert entry.runtime_data.settings_copy == kept
    await new.report(settings=SETTINGS, settings_taken=kept["id"])
    await hass.async_block_till_done()
    assert entry.runtime_data.settings_copy is None
    later = Sim(await hass_ws_client(hass))
    await later.subscribe()
    await later.settle()
    assert later.got("settings") == []


async def test_reboot_to_android_refused(hass, hass_ws_client, hass_read_only_access_token, tmp_path):
    entry = await setup(hass, tmp_path)
    page = Sim(await hass_ws_client(hass))

    async def refused(text: str) -> None:
        answer = await page.call(type="panelos/page/update", action="android", entry_id=entry.entry_id)
        assert not answer["success"] and text in answer["error"]["message"], answer

    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    # an older panel without the update report, and an A/B panel (its previous version in boot)
    await refused("does not keep the stock Android")
    await panel.report(update=update(android_kept=False, slots={"recovery": "0.1.0", "boot": "0.0.9"}, rollback_available=True), settings=SETTINGS)
    await refused("does not keep the stock Android")
    # an update under way, or one written that waits for its restart
    for state in ("downloading", "ready_to_restart", "testing"):
        await panel.report(update=update(state=state, target="0.1.1"))
        await refused("busy with an update")
    # not an administrator
    user = Sim(await hass_ws_client(hass, hass_read_only_access_token))
    await panel.report(update=update())
    answer = await user.call(type="panelos/page/update", action="android", entry_id=entry.entry_id)
    assert not answer["success"] and answer["error"]["code"] == "unauthorized", answer
    await panel.settle()
    assert panel.got("update") == []
    assert entry.runtime_data.settings_copy is None
    # gone from the network
    await panel.ws.close()
    await hass.async_block_till_done()
    await refused("not connected")
    assert entry.runtime_data.settings_copy is None


async def test_no_reboot_before_the_settings_are_in(hass, hass_ws_client, tmp_path):
    entry = await setup(hass, tmp_path)
    panel = Sim(await hass_ws_client(hass))
    await panel.subscribe()
    await panel.report(update=update())
    page = Sim(await hass_ws_client(hass))
    answer = await page.call(type="panelos/page/update", action="android", entry_id=entry.entry_id)
    assert not answer["success"] and "has not sent its settings yet" in answer["error"]["message"], answer
    await panel.settle()
    assert panel.got("update") == []
    # settings too large are not taken as a copy
    await panel.report(settings={"alarms": ["x" * 70_000]})
    assert entry.runtime_data.settings is None
