"""The links from Music Assistant's players to the speakers they play on (`player_links` in the panel's settings): a
Music Assistant player and a speaker are linked by their devices' name, and only when that name has one speaker; a
name with several (a receiver's own player, its Chromecast and its AirPlay) links none, so a quiet one of them never
shows the music paused.

Runs with pytest-homeassistant-custom-component (the integration copied into its testing config):
python -m pytest tests_ha
"""

import pytest

from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from pytest_homeassistant_custom_component.common import MockConfigEntry


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    yield


async def test_player_links_only_for_a_name_with_one_speaker(hass):
    from custom_components.panelos.panel import panel_config

    entry = MockConfigEntry(domain="panelos", data={"panel_id": "nspanel-pro"}, unique_id="nspanel-pro", title="PanelOS (nspanel-pro)")
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    other = MockConfigEntry(domain="test")
    other.add_to_hass(hass)
    devices = dr.async_get(hass)
    entities = er.async_get(hass)

    def player(platform: str, uid: str, device_name: str) -> str:
        d = devices.async_get_or_create(config_entry_id=other.entry_id, identifiers={(platform, uid)}, name=device_name)
        return entities.async_get_or_create("media_player", platform, uid, device_id=d.id).entity_id

    # a kitchen speaker: one speaker of that name, linked
    kitchen_ma = player("music_assistant", "kitchen", "Kitchen speaker")
    kitchen = player("esphome", "kitchen", "Kitchen speaker")
    # a receiver: its Chromecast (first), its Music Assistant player and its own player under one name, not linked
    player("cast", "receiver", "Living room receiver")
    receiver_ma = player("music_assistant", "receiver", "Living room receiver")
    player("receiver", "receiver", "Living room receiver")
    # a Music Assistant player without a speaker of its name
    alone = player("music_assistant", "alone", "Garden")

    links = panel_config(entry)["player_links"]
    assert links.get(kitchen_ma) == kitchen
    assert receiver_ma not in links
    assert alone not in links
