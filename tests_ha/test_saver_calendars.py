"""The screensaver's next event: its own calendars (`calendars`, none: the first custom page's) and its All-day events
switch (`all_day`, on without it), kept with the other screensaver settings, set on the PanelOS page and sent to the
panel in its settings; settings from before read as the defaults.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import pytest

from pytest_homeassistant_custom_component.common import MockConfigEntry


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


async def result(ws, n: int) -> dict:
    while True:
        msg = await ws.receive_json(timeout=5)
        if msg.get("id") == n and msg.get("type") == "result":
            return msg


async def test_saver_calendars_and_all_day(hass, hass_ws_client):
    from custom_components.panelos.panel import panel_config

    # settings from before: the screensaver's clock without the two
    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, options={"screensaver": {"face": 6, "next": True}}, unique_id="nspanel-pro", title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    saver = panel_config(entry)["screensaver"]
    assert saver["calendars"] == [] and saver["all_day"] is True
    assert saver["face"] == 6
    page = await hass_ws_client(hass)
    # chosen on the PanelOS page: kept with the rest of the screensaver's settings
    await page.send_json({"id": 1, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"screensaver": {"calendars": ["calendar.family", "calendar.work"], "all_day": False}}})
    assert (await result(page, 1))["success"]
    assert entry.options["screensaver"] == {"face": 6, "next": True, "calendars": ["calendar.family", "calendar.work"], "all_day": False}
    # another screensaver setting leaves them as they are
    await page.send_json({"id": 2, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"screensaver": {"speed": 30}}})
    assert (await result(page, 2))["success"]
    saver = panel_config(entry)["screensaver"]
    assert saver["calendars"] == ["calendar.family", "calendar.work"] and saver["all_day"] is False and saver["speed"] == 30
    # not a calendar, not a switch value: refused, the settings stay
    for n, bad in ((3, {"calendars": ["sensor.outside"]}), (4, {"all_day": "no"}), (5, {"calendars": [f"calendar.c{i}" for i in range(65)]})):
        await page.send_json({"id": n, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"screensaver": bad}})
        assert not (await result(page, n))["success"], bad
    assert entry.options["screensaver"]["calendars"] == ["calendar.family", "calendar.work"]
    # none ticked again: the first custom page's
    await page.send_json({"id": 6, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"screensaver": {"calendars": []}}})
    assert (await result(page, 6))["success"]
    assert panel_config(entry)["screensaver"]["calendars"] == []
    # the panel gets them in its settings
    await page.send_json({"id": 7, "type": "panelos/page/options", "entry_id": entry.entry_id, "options": {"screensaver": {"calendars": ["calendar.work"], "all_day": True}}})
    assert (await result(page, 7))["success"]
    panel = await hass_ws_client(hass)
    await panel.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": "nspanel-pro"})
    config = None
    while config is None:
        msg = await panel.receive_json(timeout=5)
        if "config" in msg.get("event", {}):
            config = msg["event"]["config"]
    assert config["screensaver"]["calendars"] == ["calendar.work"] and config["screensaver"]["all_day"] is True


def test_stored_settings_read_as_calendars_or_defaults():
    from custom_components.panelos.panel import screensaver_config

    assert screensaver_config(None)["calendars"] == [] and screensaver_config(None)["all_day"] is True
    # hand-made or old: only calendar ids, each once; anything but false keeps all-day events
    odd = screensaver_config({"calendars": ["calendar.a", "sensor.b", "calendar.a", 3, "calendar.c"], "all_day": None})
    assert odd["calendars"] == ["calendar.a", "calendar.c"] and odd["all_day"] is True
    assert screensaver_config({"calendars": "calendar.a"})["calendars"] == []
    assert screensaver_config({"all_day": False})["all_day"] is False
