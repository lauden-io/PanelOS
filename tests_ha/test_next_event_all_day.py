"""The next event widget's All-day events switch: kept as the widget's `all_day` (a bool; without it all-day events
show), set on the PanelOS page or by the panel's own edit mode, and sent to the panel with the page.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import pytest

from pytest_homeassistant_custom_component.common import MockConfigEntry


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


def home(item_extra=None):
    item = {"kind": 3, "col": 0, "row": 0, "w": 4, "h": 1, **(item_extra or {})}
    return [{"kind": "home", "variant": 0, "entities": [], "options": {"items": [item]}}]


async def result(ws, n: int) -> dict:
    while True:
        msg = await ws.receive_json(timeout=5)
        if msg.get("id") == n and msg.get("type") == "result":
            return msg


async def test_next_event_all_day(hass, hass_ws_client):
    # (editing on the panel allowed: its edit mode may send the widgets)
    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, options={"pages": home(), "home_edit": True}, unique_id="nspanel-pro", title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    page = await hass_ws_client(hass)
    # off on the PanelOS page: kept
    await page.send_json({"id": 1, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": home({"all_day": False})}})
    assert (await result(page, 1))["success"]
    assert entry.options["pages"][0]["options"]["items"][0]["all_day"] is False
    # not a switch value: refused, the setting stays
    await page.send_json({"id": 2, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": home({"all_day": "no"})}})
    assert not (await result(page, 2))["success"]
    assert entry.options["pages"][0]["options"]["items"][0]["all_day"] is False
    # without it (a widget from before): no key, the panel shows all-day events
    await page.send_json({"id": 3, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"pages": home()}})
    assert (await result(page, 3))["success"]
    assert "all_day" not in entry.options["pages"][0]["options"]["items"][0]
    # the panel's own edit mode sends the widget list with it; the panel gets it back in its settings
    panel = await hass_ws_client(hass)
    await panel.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": "nspanel-pro"})
    assert (await result(panel, 1))["success"]
    items = home({"all_day": True})[0]["options"]["items"]
    await panel.send_json({"id": 2, "type": "panelos/page_set", "panel_id": "nspanel-pro", "index": 0, "options": {"items": items}})
    # (the answer and the settings sent after it come in either order; the settings from the subscription come first)
    config = None
    answer = None
    while answer is None or config is None:
        msg = await panel.receive_json(timeout=5)
        if msg.get("id") == 2 and msg.get("type") == "result":
            answer = msg
        elif "config" in msg.get("event", {}) and "all_day" in msg["event"]["config"]["pages"][0]["options"]["items"][0]:
            config = msg["event"]["config"]
    assert answer["success"], answer
    assert entry.options["pages"][0]["options"]["items"][0]["all_day"] is True
    assert config["pages"][0]["options"]["items"][0]["all_day"] is True
