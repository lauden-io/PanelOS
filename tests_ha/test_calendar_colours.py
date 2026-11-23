"""The calendars' colours from Home Assistant (#103): the entity registry's calendar options reach the panel's settings
and the PanelOS page, and a change sends the settings again.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import asyncio

import pytest

from homeassistant.core import HomeAssistant
from homeassistant.helpers import entity_registry as er
from pytest_homeassistant_custom_component.common import MockConfigEntry

PAGES = [
    {"kind": "calendar", "variant": 0, "entities": ["calendar.family", "calendar.work", "calendar.films"], "options": {}},
]


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


def add_calendar(hass: HomeAssistant, name: str, color=None, initial=None) -> str:
    """A calendar entity in the entity registry, with a colour in its options (as the entity settings dialog sets
    it) or its integration's initial colour."""
    registry = er.async_get(hass)
    entry = registry.async_get_or_create(
        "calendar", "demo", name, suggested_object_id=name,
        get_initial_options=(lambda: {"calendar": {"color": initial}}) if initial else None,
    )
    if color is not None:
        registry.async_update_entity_options(entry.entity_id, "calendar", {"color": color})
    return entry.entity_id


async def setup_entry(hass: HomeAssistant) -> MockConfigEntry:
    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, options={"pages": PAGES},
                            unique_id="nspanel-pro", title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    return entry


async def next_config(ws) -> dict:
    """The next settings the panel gets (other events skipped)."""
    while True:
        msg = await ws.receive_json(timeout=5)
        if "config" in msg.get("event", {}):
            return msg["event"]["config"]


async def panel(hass, hass_ws_client):
    ws = await hass_ws_client(hass)
    await ws.send_json({"id": 1, "type": "panelos/subscribe", "panel_id": "nspanel-pro"})
    assert (await ws.receive_json())["success"]
    return ws, await next_config(ws)


async def test_colours_reach_the_panel_and_the_page(hass, hass_ws_client):
    family = add_calendar(hass, "family", "#4CAF50")
    work = add_calendar(hass, "work", "light-blue")
    films = add_calendar(hass, "films", "#c8f")
    add_calendar(hass, "odd", "rgb(1, 2, 3)")
    add_calendar(hass, "plain")
    google = add_calendar(hass, "google", initial="#A4BDFC")
    await setup_entry(hass)
    _ws, cfg = await panel(hass, hass_ws_client)
    # hex as #rrggbb, a theme colour by the default theme's value; no colour or one the panel cannot read: left out
    want = {family: "#4caf50", work: "#03a9f4", films: "#cc88ff", google: "#a4bdfc"}
    assert cfg["calendar_colours"] == want
    # the PanelOS page shows the same colours
    page = await hass_ws_client(hass)
    await page.send_json({"id": 1, "type": "panelos/page/subscribe"})
    assert (await page.receive_json())["success"]
    data = (await page.receive_json())["event"]
    assert data["panels"][0]["settings"]["calendar_colours"] == want


async def test_a_new_colour_sends_the_settings_again(hass, hass_ws_client):
    family = add_calendar(hass, "family", "#4caf50")
    work = add_calendar(hass, "work")
    await setup_entry(hass)
    ws, cfg = await panel(hass, hass_ws_client)
    assert cfg["calendar_colours"] == {family: "#4caf50"}
    admin = await hass_ws_client(hass)

    # a colour set in the entity's settings dialog (as Home Assistant's frontend sends it)
    await admin.send_json({"id": 1, "type": "config/entity_registry/update", "entity_id": work,
                           "options_domain": "calendar", "options": {"color": "deep-orange"}})
    assert (await admin.receive_json())["success"]
    assert (await next_config(ws))["calendar_colours"] == {family: "#4caf50", work: "#ff6f22"}

    # cleared
    await admin.send_json({"id": 2, "type": "config/entity_registry/update", "entity_id": family,
                           "options_domain": "calendar", "options": None})
    assert (await admin.receive_json())["success"]
    assert (await next_config(ws))["calendar_colours"] == {work: "#ff6f22"}

    # renamed: the colour follows the calendar
    await admin.send_json({"id": 3, "type": "config/entity_registry/update", "entity_id": work, "new_entity_id": "calendar.office"})
    assert (await admin.receive_json())["success"]
    assert (await next_config(ws))["calendar_colours"] == {"calendar.office": "#ff6f22"}

    # a calendar added with its integration's colour
    school = add_calendar(hass, "school", initial="#7986cb")
    await hass.async_block_till_done()
    assert (await next_config(ws))["calendar_colours"] == {"calendar.office": "#ff6f22", school: "#7986cb"}

    # removed
    er.async_get(hass).async_remove(school)
    await hass.async_block_till_done()
    assert (await next_config(ws))["calendar_colours"] == {"calendar.office": "#ff6f22"}

    # other entities and calendar changes without a colour change send nothing
    other = er.async_get(hass).async_get_or_create("sensor", "demo", "temp", suggested_object_id="temp")
    er.async_get(hass).async_update_entity_options(other.entity_id, "sensor", {"display_precision": 1})
    er.async_get(hass).async_update_entity("calendar.office", name="Office")
    await hass.async_block_till_done()
    with pytest.raises((asyncio.TimeoutError, TimeoutError)):
        await next_config_quick(ws)


async def next_config_quick(ws) -> dict:
    while True:
        msg = await ws.receive_json(timeout=0.5)
        if "config" in msg.get("event", {}):
            return msg["event"]["config"]


def test_colour_values():
    from custom_components.panelos.calendars import THEME_COLOURS, colour

    assert colour("#ABCDEF") == "#abcdef"
    assert colour(" #abc ") == "#aabbcc"
    assert colour("Red") == "#f44336"
    assert colour("primary") == "#009ac7"
    assert len(THEME_COLOURS) == 25
    for bad in (None, "", "#abcd", "#ggg", "abcdef", "rgb(1,2,3)", "tomato", 5, {"r": 1}):
        assert colour(bad) is None, bad
