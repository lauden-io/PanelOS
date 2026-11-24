"""A calendar page's one list of calendars: the PanelOS page keeps every calendar of a new page (up to 32), and a
calendar switched off with the panel's chip stays among the page's calendars, so the page and the panel show the same
choice.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import pytest

from pytest_homeassistant_custom_component.common import MockConfigEntry

CALS = [f"calendar.c{n:02d}" for n in range(33)]


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


def pages(calendars, options=None):
    return [
        {"kind": "home", "variant": 0, "entities": [], "options": {}},
        {"kind": "calendar", "variant": 0, "entities": calendars, "options": options or {}},
    ]


async def setup_entry(hass) -> MockConfigEntry:
    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, options={"pages": pages(CALS[:3])},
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


async def test_a_calendar_page_takes_every_calendar_up_to_32(hass, hass_ws_client):
    entry = await setup_entry(hass)
    page = await hass_ws_client(hass)
    await page.send_json({"id": 1, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": pages(CALS[:32])}})
    assert (await page.receive_json())["success"]
    assert entry.options["pages"][1]["entities"] == CALS[:32]
    await page.send_json({"id": 2, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": pages(CALS)}})
    msg = await page.receive_json()
    assert not msg["success"] and msg["error"]["code"] == "invalid_format"
    assert entry.options["pages"][1]["entities"] == CALS[:32]


async def test_the_chip_and_the_page_share_one_choice(hass, hass_ws_client):
    entry = await setup_entry(hass)
    panel = await hass_ws_client(hass)
    await panel.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": "nspanel-pro"})
    assert (await panel.receive_json())["success"]
    cfg = await next_config(panel)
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
    await page.send_json({"id": 2, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": pages(CALS[:3])}})
    assert (await result(page, 2))["success"]
    cfg = await next_config(panel)
    assert cfg["pages"][1]["entities"] == CALS[:3]
    assert "hidden_calendars" not in cfg["pages"][1]["options"]
