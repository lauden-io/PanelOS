"""The calendars' colours as Home Assistant keeps them, for the panels' calendar views.

Home Assistant keeps a calendar's colour in the entity registry, in the calendar entity's options:
``options["calendar"]["color"]``. It is set in the entity's settings dialog (Calendar colour) or, when the entity is
first seen, by its integration (``CalendarEntity.initial_color``: Google Calendar gives each calendar its own). The
settings dialog offers the theme colours by name ("red", "light-blue", "primary" …) and a custom colour; Home
Assistant's own calendar uses its graph palette for a calendar without a valid one.

The panels get every calendar's colour as ``#rrggbb`` (`calendar_colours`, in their settings as
``calendar_colours``): a hex colour as it is, a theme colour by the default theme's value; anything else counts as no
colour, and the panel gives that calendar one of its own.
"""

from __future__ import annotations

import re
from typing import Any

from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers.dispatcher import async_dispatcher_send

from .const import DOMAIN, SIGNAL_CONFIG_UPDATED

# The theme colours of Home Assistant's colour picker and their values in its default theme (home-assistant-frontend
# 20260930.5: --primary-color is --ha-color-primary-40, the others are --<name>-color).
THEME_COLOURS = {
    "primary": "#009ac7",
    "accent": "#ff9800",
    "red": "#f44336",
    "pink": "#e91e63",
    "purple": "#926bc7",
    "deep-purple": "#6e41ab",
    "indigo": "#3f51b5",
    "blue": "#2196f3",
    "light-blue": "#03a9f4",
    "cyan": "#00bcd4",
    "teal": "#009688",
    "green": "#4caf50",
    "light-green": "#8bc34a",
    "lime": "#cddc39",
    "yellow": "#ffeb3b",
    "amber": "#ffc107",
    "orange": "#ff9800",
    "deep-orange": "#ff6f22",
    "brown": "#795548",
    "light-grey": "#bdbdbd",
    "grey": "#9e9e9e",
    "dark-grey": "#606060",
    "blue-grey": "#607d8b",
    "black": "#000000",
    "white": "#ffffff",
}

_HEX = re.compile(r"#(?:[0-9a-f]{3}|[0-9a-f]{6})")
_KEY = "calendar_colours"


def colour(value: Any) -> str | None:
    """A calendar colour as ``#rrggbb``: a hex colour (``#rgb`` or ``#rrggbb``) or a theme colour's name; None for
    anything else."""
    if not isinstance(value, str):
        return None
    value = value.strip().lower()
    if value in THEME_COLOURS:
        return THEME_COLOURS[value]
    if not _HEX.fullmatch(value):
        return None
    if len(value) == 4:
        value = "#" + "".join(c * 2 for c in value[1:])
    return value


def _read(hass: HomeAssistant) -> dict[str, str]:
    """Every calendar entity of the entity registry with a colour, by entity id."""
    out = {}
    for entry in er.async_get(hass).entities.values():
        if entry.domain != "calendar":
            continue
        if c := colour((entry.options.get("calendar") or {}).get("color")):
            out[entry.entity_id] = c
    return dict(sorted(out.items()))


def calendar_colours(hass: HomeAssistant) -> dict[str, str]:
    """The calendars' colours (kept since `async_setup_calendar_colours`, read now before it)."""
    kept = hass.data.get(DOMAIN, {}).get(_KEY)
    return dict(kept) if kept is not None else _read(hass)


@callback
def async_setup_calendar_colours(hass: HomeAssistant) -> None:
    """Keep the calendars' colours and send the panels their settings again when one changes (a colour set or
    cleared, a calendar added, removed or renamed)."""
    hass.data.setdefault(DOMAIN, {})[_KEY] = _read(hass)

    @callback
    def is_calendar(data: er.EventEntityRegistryUpdatedData) -> bool:
        return data["entity_id"].startswith("calendar.") or str(data.get("old_entity_id", "")).startswith("calendar.")

    @callback
    def changed(_event: Event[er.EventEntityRegistryUpdatedData]) -> None:
        now = _read(hass)
        if now != hass.data[DOMAIN].get(_KEY):
            hass.data[DOMAIN][_KEY] = now
            async_dispatcher_send(hass, SIGNAL_CONFIG_UPDATED, "")

    hass.bus.async_listen(er.EVENT_ENTITY_REGISTRY_UPDATED, changed, event_filter=is_calendar)
