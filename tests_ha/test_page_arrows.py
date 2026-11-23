"""The live preview's page arrows: the PanelOS page asks for one page on or back, and the panel gets it as a command.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import pytest

from pytest_homeassistant_custom_component.common import MockConfigEntry

PAGES = [
    {"kind": "home", "variant": 0, "entities": [], "options": {}},
    {"kind": "clock", "variant": 0, "entities": [], "options": {}},
]


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


async def next_command(ws) -> dict:
    while True:
        msg = await ws.receive_json(timeout=5)
        if "command" in msg.get("event", {}):
            return msg["event"]["command"]


async def test_page_arrows_reach_the_panel(hass, hass_ws_client):
    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, options={"pages": PAGES},
                            unique_id="nspanel-pro", title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    panel = await hass_ws_client(hass)
    await panel.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": "nspanel-pro"})
    assert (await panel.receive_json())["success"]
    page = await hass_ws_client(hass)
    for n, value in enumerate(["next", "previous", 1], start=1):
        await page.send_json({"id": n, "type": "panelos/page/command", "entry_id": entry.entry_id, "key": "page", "value": value})
        assert (await page.receive_json())["success"]
        assert await next_command(panel) == {"key": "page", "value": value}
