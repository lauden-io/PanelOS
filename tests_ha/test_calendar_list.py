"""A calendar page's one list of calendars: every calendar of Home Assistant belongs to a calendar page, shown unless
ticked off (the ones added later too), a calendar switched off with the panel's chip stays among the page's
calendars, so the page and the panel show the same choice, and a page from before takes every calendar without
showing more.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

from datetime import timedelta

import pytest

from homeassistant.util import dt as dt_util
from pytest_homeassistant_custom_component.common import MockConfigEntry, async_fire_time_changed

CALS = [f"calendar.c{n:02d}" for n in range(65)]


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


def pages(calendars, options=None):
    return [
        {"kind": "home", "variant": 0, "entities": [], "options": {}},
        {"kind": "calendar", "variant": 0, "entities": calendars, "options": options or {}},
    ]


async def setup_entry(hass, page_list=None) -> MockConfigEntry:
    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, options={"pages": page_list or pages(CALS[:3])},
                            unique_id="nspanel-pro", title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    return entry


async def result(ws, n: int) -> dict:
    """The answer to message `n` (events before it skipped)."""
    while True:
        msg = await ws.receive_json(timeout=5)
        if msg.get("id") == n and msg.get("type") == "result":
            return msg


async def answer_and_config(ws, n: int) -> tuple[dict, dict]:
    """The answer to message `n` and the settings the panel gets after it, in whichever order they come."""
    answer = config = None
    while answer is None or config is None:
        msg = await ws.receive_json(timeout=5)
        if msg.get("id") == n and msg.get("type") == "result":
            answer = msg
        elif "config" in msg.get("event", {}):
            config = msg["event"]["config"]
    return answer, config


async def next_config(ws) -> dict:
    """The next settings the panel gets (other events skipped)."""
    while True:
        msg = await ws.receive_json(timeout=5)
        if "config" in msg.get("event", {}):
            return msg["event"]["config"]


async def subscribe(hass, hass_ws_client):
    panel = await hass_ws_client(hass)
    await panel.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": "nspanel-pro"})
    assert (await panel.receive_json())["success"]
    return panel, await next_config(panel)


async def test_a_calendar_page_takes_up_to_64_calendars(hass, hass_ws_client):
    entry = await setup_entry(hass)
    page = await hass_ws_client(hass)
    await page.send_json({"id": 1, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": pages(CALS[:64])}})
    assert (await page.receive_json())["success"]
    assert entry.options["pages"][1]["entities"] == CALS[:64]
    await page.send_json({"id": 2, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": pages(CALS)}})
    msg = await page.receive_json()
    assert not msg["success"] and msg["error"]["code"] == "invalid_format"
    assert entry.options["pages"][1]["entities"] == CALS[:64]


async def test_the_chip_and_the_page_share_one_choice(hass, hass_ws_client):
    entry = await setup_entry(hass)
    panel, cfg = await subscribe(hass, hass_ws_client)
    assert cfg["pages"][1]["entities"] == CALS[:3]
    # switched off with the panel's chip: it stays among the page's calendars (the chip can switch it on again)
    await panel.send_json({"id": 2, "type": "panelos/page_set", "panel_id": "nspanel-pro", "index": 1, "options": {"hidden_calendars": [CALS[1]]}})
    answer, cfg = await answer_and_config(panel, 2)
    assert answer["success"]
    assert cfg["pages"][1]["entities"] == CALS[:3]
    assert cfg["pages"][1]["options"]["hidden_calendars"] == [CALS[1]]
    # the PanelOS page sees the same choice
    page = await hass_ws_client(hass)
    await page.send_json({"id": 1, "type": "panelos/page/subscribe"})
    assert (await page.receive_json())["success"]
    data = (await page.receive_json())["event"]
    stored = data["panels"][0]["settings"]["all_pages"][1]
    assert stored["entities"] == CALS[:3] and stored["options"]["hidden_calendars"] == [CALS[1]]
    # ticked again on the PanelOS page (its list writes the page without it in hidden_calendars): back on the panel
    await page.send_json({"id": 2, "type": "panelos/page/options", "entry_id": entry.entry_id,
                          "options": {"pages": pages(CALS[:3], {"all_calendars": True})}})
    assert (await result(page, 2))["success"]
    cfg = await next_config(panel)
    assert cfg["pages"][1]["entities"] == CALS[:3]
    assert "hidden_calendars" not in cfg["pages"][1]["options"]


async def test_a_calendar_added_later_is_shown(hass, hass_ws_client):
    for c in CALS[:3]:
        hass.states.async_set(c, "off")
    await setup_entry(hass, pages([CALS[1], CALS[0]], {"all_calendars": True, "hidden_calendars": [CALS[0]]}))
    panel, cfg = await subscribe(hass, hass_ws_client)
    # its own first (their order gives the colours), then the other calendars of Home Assistant, shown
    assert cfg["pages"][1]["entities"] == [CALS[1], CALS[0], CALS[2]]
    assert cfg["pages"][1]["options"]["hidden_calendars"] == [CALS[0]]
    # a calendar added to Home Assistant: the panel gets it at the end, shown; the one ticked off stays off
    hass.states.async_set(CALS[3], "off")
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=3))
    await hass.async_block_till_done()
    cfg = await next_config(panel)
    assert cfg["pages"][1]["entities"] == [CALS[1], CALS[0], CALS[2], CALS[3]]
    assert cfg["pages"][1]["options"]["hidden_calendars"] == [CALS[0]]
    # and removed again: gone from the end
    hass.states.async_remove(CALS[3])
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=6))
    await hass.async_block_till_done()
    cfg = await next_config(panel)
    assert cfg["pages"][1]["entities"] == [CALS[1], CALS[0], CALS[2]]


async def test_a_page_from_before_takes_every_calendar_without_showing_more(hass, hass_ws_client):
    for c in CALS[:4]:
        hass.states.async_set(c, "off")
    entry = await setup_entry(hass, pages([CALS[2], CALS[0]], {"hidden_calendars": [CALS[0]], "wall_calendars": [CALS[2]]}))
    # the calendars it did not have are added switched off; nothing else of the page changes
    page = entry.options["pages"][1]
    assert page["entities"] == [CALS[2], CALS[0], CALS[1], CALS[3]]
    assert page["options"] == {"all_calendars": True, "hidden_calendars": [CALS[0], CALS[1], CALS[3]], "wall_calendars": [CALS[2]]}
    panel, cfg = await subscribe(hass, hass_ws_client)
    assert cfg["pages"][1]["entities"] == [CALS[2], CALS[0], CALS[1], CALS[3]]
    # one added from now on is shown
    hass.states.async_set(CALS[4], "off")
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=3))
    await hass.async_block_till_done()
    cfg = await next_config(panel)
    assert cfg["pages"][1]["entities"][-1] == CALS[4]
    assert CALS[4] not in cfg["pages"][1]["options"]["hidden_calendars"]
    # the next start changes nothing more
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    assert entry.options["pages"][1] == page
