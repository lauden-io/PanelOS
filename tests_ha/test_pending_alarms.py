"""Alarms set on the PanelOS page wait for the panel: sent again when it reports other alarms, at most every 20 s, and
also in the first 20 s after the machine started (the monotonic clock starts with it).

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import sys
from types import SimpleNamespace

import pytest

from pytest_homeassistant_custom_component.common import MockConfigEntry

PANEL = "nspanel-pro"
PAGES = [{"kind": "home", "variant": 0, "entities": [], "options": {}}]
ALARM = {"h": 6, "m": 45, "days": [True] * 5, "label": "Work", "on": True, "tone": "auto"}


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


async def report(hass, ws, n: int, alarms: list) -> list[dict]:
    """The panel reports its alarms: the alarms sent to it for that (the events up to a ping after the answer)."""
    sent = []

    def take(msg: dict) -> None:
        show = msg.get("event", {}).get("show")
        if isinstance(show, dict) and show.get("type") == "alarms":
            sent.append(show)

    await ws.send_json({"id": n, "type": "panelos/report", "panel_id": PANEL, "alarms": alarms})
    while (msg := await ws.receive_json(timeout=5)).get("id") != n:
        take(msg)
    assert msg["success"], msg
    await hass.async_block_till_done()
    await ws.send_json({"id": n + 1, "type": "ping"})
    while (msg := await ws.receive_json(timeout=5)).get("type") != "pong":
        take(msg)
    return sent


async def test_alarms_sent_again_in_the_machines_first_20_s(hass, hass_ws_client, monkeypatch):
    entry = MockConfigEntry(domain="panelos", data={"panel_id": PANEL}, options={"pages": PAGES}, unique_id=PANEL, title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    clock = [5.0]
    monkeypatch.setattr(sys.modules["custom_components.panelos.panel"], "time", SimpleNamespace(monotonic=lambda: clock[0]))
    page = await hass_ws_client(hass)
    # the panel is offline: kept
    await page.send_json({"id": 1, "type": "panelos/page/alarms", "entry_id": entry.entry_id, "alarms": [ALARM]})
    answer = await page.receive_json()
    assert answer["success"] and answer["result"] == {"sent": False}, answer
    panel = await hass_ws_client(hass)
    await panel.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": PANEL})
    assert (await panel.receive_json())["success"]
    # it comes online 6 s after the machine started and reports other alarms: sent at once
    clock[0] = 6.0
    sent = await report(hass, panel, 2, [])
    assert [[a["label"] for a in s["list"]] for s in sent] == [["Work"]]
    # reported again within 20 s of that: not sent again
    clock[0] = 16.0
    assert await report(hass, panel, 4, []) == []
    # 20 s later: sent again
    clock[0] = 27.0
    assert len(await report(hass, panel, 6, [])) == 1
    # the panel reports exactly them: done
    assert await report(hass, panel, 8, [{**ALARM, "days": [True] * 5 + [False] * 2, "sound": 2}]) == []
    assert entry.runtime_data.pending_alarms is None


async def test_the_editors_sound_is_kept_when_the_page_saves_alarms(hass, hass_ws_client):
    entry = MockConfigEntry(domain="panelos", data={"panel_id": PANEL}, options={"pages": PAGES}, unique_id=PANEL, title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    page = await hass_ws_client(hass)
    # the alarm as the panel reports it (with the sound picked in its editor) goes back with it
    reported = {**ALARM, "days": [True] * 5 + [False] * 2, "tone": "own:rooster", "tone_name": "Rooster", "sound": 4}
    await page.send_json({"id": 1, "type": "panelos/page/alarms", "entry_id": entry.entry_id, "alarms": [reported]})
    answer = await page.receive_json()
    assert answer["success"], answer
    assert entry.runtime_data.pending_alarms == [reported]
    # without it: as before; a sound the editor does not have: refused like the other keys
    await page.send_json({"id": 2, "type": "panelos/page/alarms", "entry_id": entry.entry_id, "alarms": [ALARM]})
    assert (await page.receive_json())["success"]
    assert "sound" not in entry.runtime_data.pending_alarms[0]
    for n, bad in ((3, 6), (4, -1), (5, "loud")):
        await page.send_json({"id": n, "type": "panelos/page/alarms", "entry_id": entry.entry_id, "alarms": [{**ALARM, "sound": bad}]})
        answer = await page.receive_json()
        assert not answer["success"] and answer["error"]["code"] == "invalid_format", answer
