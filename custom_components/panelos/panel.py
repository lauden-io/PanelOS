"""One panel: what it reported, its device, and the way back to it.

A panel follows ``panelos/subscribe`` (one or more websocket connections,
each a "link"), reports its states with ``panelos/report`` and gets the
commands of its entities as events on its subscription.
"""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from datetime import UTC, datetime
import json
import logging
import re
import time
from typing import Any

from homeassistant.auth.models import User
from homeassistant.config_entries import ConfigEntry
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.components.intent.const import TIMER_DATA
from homeassistant.helpers import area_registry as ar, device_registry as dr, entity_registry as er
from homeassistant.helpers.dispatcher import async_dispatcher_connect, async_dispatcher_send
from homeassistant.helpers.event import async_call_later, async_track_state_change_event
from homeassistant.helpers.entity import Entity, entity_sources
from homeassistant.helpers.entity_platform import AddEntitiesCallback
from homeassistant.helpers.start import async_at_started
from homeassistant.helpers.storage import Store
from homeassistant.helpers.typing import UNDEFINED

from .const import (
    CONF_DASHBOARD,
    CONF_DEVICE,
    CONF_MEDIA_PLAYER,
    CONF_PANEL_ID,
    CONF_PANEL_USER,
    CONF_SHOW_CONVERSATION,
    CONF_VOICE_LOOK,
    CONF_VOICE_PLAYER,
    CONF_SHOW_HEADER,
    CONF_KEEP_RESOURCES,
    CONF_SHOW_SIDEBAR,
    CONF_SKIP_UNUSED,
    CONF_WEATHER,
    CONF_ZOOM,
    CONF_LOADING_SCREEN,
    CONF_PAGES,
    CONF_HOME_EDIT,
    CONF_CAPS,
    CONF_DND,
    CONF_POPUPS,
    CONF_SCREENSAVER,
    CONF_THEME_AUTO,
    CONF_WAKE_DISTANCE,
    CONF_WIFI_ROAMING,
    DEFAULT_CAPS,
    DEFAULT_DND,
    DEFAULT_PANEL_ID,
    DEFAULT_PAGES,
    DEFAULT_POPUPS,
    DEFAULT_SCREENSAVER,
    DEFAULT_THEME_AUTO,
    DEFAULT_WAKE_DISTANCE,
    DND_ALLOW,
    DND_MODES,
    DOMAIN,
    POPUP_KINDS,
    SCREENSAVER_WHEN,
    THEME_AUTO_BY,
    WAKE_DISTANCES,
    ENTITY_KEYS,
    PANEL_ID_MAX,
    ESPHOME_ENTITIES,
    REPORTING,
    SIGNAL_CONFIG_UPDATED,
    SIGNAL_LINKS,
    SIGNAL_PAGE,
    SIGNAL_PANEL_USER,
    SIGNAL_SHOW,
    EVERY_CALENDAR,
    PAGE_KINDS,
    update_notification_id,
)
from .calendars import calendar_colours
from .resources import async_resource_list
from .update_package import clean_report
from .voice_pick import Candidate, kept_mac, pick, plain_mac
from .wake_words import WakeWordSelects

_LOGGER = logging.getLogger(__name__)

KEY_DOMAIN = {key: domain for domain, keys in ENTITY_KEYS.items() for key in keys}
_SELECT_KEYS = frozenset(ENTITY_KEYS["select"])
# what the panel reports of its device (its MAC address is kept apart: `reported_mac`)
_DEVICE_FIELDS = ("name", "manufacturer", "model", "sw_version", "hw_version")
_TEXT_MAX = 255
_OPTIONS_MAX = 200
_CAP_MAX = 24
_CAPS_MAX = 32
_ALARMS_MAX = 20
# the wake words a panel reports (it listens for at most two)
_WAKE_WORDS_MAX = 4
# the most a panel's own settings may take (as JSON): alarms and all, a few kilobytes
_SETTINGS_MAX = 64 * 1024
_MISSING = object()

type Send = Callable[[dict[str, Any]], None]
type Factory = Callable[["Panel", str], Entity]


# A panel that went away keeps its entities' last state this long before they turn unavailable (most drops are a few
# seconds: a Wi-Fi hiccup, the app restarting; every unavailable span was a row in the recorder and the logbook).
RECONNECT_GRACE = 30.0
# An entry set up again within this time after its unload (a reload) takes over the last states (`keep_for_reload`).
KEPT_FOR_RELOAD = 120.0


def kept(hass: HomeAssistant) -> dict[str, dict[str, Any]]:
    """What unloaded entries left for their next setup (entry id → states and the reconnect state)."""
    return hass.data.setdefault(DOMAIN, {}).setdefault("kept", {})


def links(hass: HomeAssistant) -> dict[int, tuple[str, int, Send]]:
    """Panels following panelos/subscribe: key → (panel id, connection id, send)."""
    return hass.data.setdefault(DOMAIN, {}).setdefault("links", {})


# A panel says it is there every second (panelos/alive); a link that has said nothing for this long
# counts as gone, so both sides know within seconds when the network between them breaks (not less:
# Home Assistant's own stalls and the Wi-Fi add up to a few seconds now and then).
ALIVE_TIMEOUT = 8.0


def alive(hass: HomeAssistant) -> dict[int, float]:
    """When each connection's panel last said it is there (connection id → monotonic time). Panels
    without the keep-alive (older apps) are not in it and count as there while subscribed."""
    return hass.data.setdefault(DOMAIN, {}).setdefault("alive", {})


def link_gone(hass: HomeAssistant, connection_id: int) -> bool:
    """A link whose panel stopped saying it is there."""
    seen = alive(hass).get(connection_id)
    return seen is not None and time.monotonic() - seen > ALIVE_TIMEOUT


# A panel's ID: the short name given to it at installation (letters a-z, digits and hyphens, no hyphen at either end;
# the same rule as on the panel), `nspanel-pro` for a panel without one.
_PANEL_ID = re.compile(rf"[a-z0-9](?:[a-z0-9-]{{0,{PANEL_ID_MAX - 2}}}[a-z0-9])?")


def checked_panel_id(value: Any) -> str | None:
    """A Panel ID as the panel uses it (upper-case letters as lower case, spaces around it left out), None when it is
    not one."""
    if not isinstance(value, str):
        return None
    panel_id = value.strip().lower()
    return panel_id if _PANEL_ID.fullmatch(panel_id) else None


def find_entry(hass: HomeAssistant, panel_id: str) -> ConfigEntry | None:
    """The entry of a panel. A panel without a name of its own (`nspanel-pro`, or no id at all) also finds a single
    entry set up with another Panel ID; a panel with a name finds only its own entry, never another panel's."""
    entries = hass.config_entries.async_entries(DOMAIN)
    for entry in entries:
        if {**entry.data, **entry.options}.get(CONF_PANEL_ID) == panel_id:
            return entry
    if panel_id in ("", DEFAULT_PANEL_ID) and len(entries) == 1:
        return entries[0]
    return None


def serves(hass: HomeAssistant, panel_id: str, target: str) -> bool:
    """Whether a request for the panel `target` ("" = every panel) is for the panel that subscribed as `panel_id`: the
    same id, or the panel whose entry that is (a panel without a name of its own on a single entry with another id)."""
    if not target or target == panel_id:
        return True
    entry = find_entry(hass, panel_id)
    return entry is not None and {**entry.data, **entry.options}.get(CONF_PANEL_ID) == target


# Panels that asked for their settings without an entry here (panel id → when, the last time): the PanelOS page offers
# the newest one when a panel is added. Kept this long, at most this many.
WAITING_FOR = 600.0
_WAITING_MAX = 8


def waiting(hass: HomeAssistant) -> dict[str, float]:
    return hass.data.setdefault(DOMAIN, {}).setdefault("waiting", {})


@callback
def note_waiting(hass: HomeAssistant, panel_id: str) -> None:
    """A panel subscribed without an entry (a valid id only)."""
    if checked_panel_id(panel_id) != panel_id:
        return
    known = waiting(hass)
    new = panel_id not in known
    known[panel_id] = time.monotonic()
    while len(known) > _WAITING_MAX:
        del known[min(known, key=known.get)]
    if new:
        async_dispatcher_send(hass, SIGNAL_PAGE)


def waiting_panels(hass: HomeAssistant) -> list[str]:
    """The panels that asked for their settings in the last ten minutes and still have no entry, the newest first."""
    now = time.monotonic()
    ids = {panel_config(e)["panel_id"] for e in hass.config_entries.async_entries(DOMAIN)}
    known = waiting(hass)
    for panel_id in [p for p, seen in known.items() if now - seen > WAITING_FOR or p in ids]:
        del known[panel_id]
    return sorted(known, key=known.get, reverse=True)


def panel_user(entry: ConfigEntry) -> dict[str, str] | None:
    """The Home Assistant user the panel logs in with ({"id", "name"}), None until one subscribed for it."""
    user = entry.data.get(CONF_PANEL_USER)
    return user if isinstance(user, dict) and isinstance(user.get("id"), str) else None


@callback
def set_panel_user(hass: HomeAssistant, entry: ConfigEntry, user: User | None) -> None:
    """Keep the panel's user (None: forget it, the next subscriber is kept). The links of every other user that is not
    an administrator end first (SIGNAL_PANEL_USER), so none of them is asked again when the entry changes."""
    async_dispatcher_send(hass, SIGNAL_PANEL_USER, entry.entry_id, user.id if user else None)
    data = {key: value for key, value in entry.data.items() if key != CONF_PANEL_USER}
    if user is not None:
        data[CONF_PANEL_USER] = {"id": user.id, "name": user.name or ""}
    hass.config_entries.async_update_entry(entry, data=data)


# The panel's ESPHome entry (its voice satellite) has the same device name as the panel id; "noise_psk" is the API key
# Home Assistant keeps in it (the ESPHome integration's CONF_NOISE_PSK).
_ESPHOME_DEVICE_NAME = "device_name"
_ESPHOME_KEY = "noise_psk"
# The unique id of the panel's "Panel user" text sensor ends with one of these: Home Assistant's ESPHome integration
# names it "{mac}/0/text_sensor/{name}" (2026.11), older versions "{mac}-text_sensor-{object id}".
_USER_SENSOR_IDS = ("/text_sensor/Panel user", "-text_sensor-panel_user")
# A Home Assistant user id (uuid4 in hex).
_USER_ID = re.compile(r"[0-9a-f]{32}")


def panel_mac(entry: ConfigEntry) -> str | None:
    """The MAC address the panel's entry keeps (None until there is one): reported by the panel, and kept only when an
    administrator reported it or the panel's ESPHome device confirmed it (`reported_mac`)."""
    device = entry.data.get(CONF_DEVICE)
    return device.get("mac") if isinstance(device, dict) else None


def _user_sensor_of(hass: HomeAssistant, voice: ConfigEntry | None) -> str | None:
    if voice is None:
        return None
    for e in er.async_entries_for_config_entry(er.async_get(hass), voice.entry_id):
        if e.domain == "sensor" and e.platform == "esphome" and e.unique_id.endswith(_USER_SENSOR_IDS):
            return e.entity_id
    return None


def _voice_candidates(hass: HomeAssistant, panel_id: str) -> list[tuple[ConfigEntry, str | None, Candidate]]:
    """The ESPHome entries with the panel id as their device name, each with its "Panel user" sensor and what decides
    whether it is the panel's: its MAC address, its key and the user its sensor shows."""
    found = []
    for entry in hass.config_entries.async_entries("esphome"):
        if entry.data.get(_ESPHOME_DEVICE_NAME) != panel_id:
            continue
        entity_id = _user_sensor_of(hass, entry)
        state = hass.states.get(entity_id) if entity_id else None
        user = state.state if state is not None and _USER_ID.fullmatch(state.state) else None
        found.append((entry, entity_id, Candidate(plain_mac(entry.unique_id), bool(entry.data.get(_ESPHOME_KEY)), user)))
    return found


def _picked(hass: HomeAssistant, panel_id: str, mac: str | None) -> tuple[ConfigEntry, str | None, Candidate] | None:
    found = _voice_candidates(hass, panel_id)
    at = pick([candidate for _, _, candidate in found], mac)
    return found[at] if at is not None else None


def voice_entry(hass: HomeAssistant, panel_id: str, mac: str | None = None) -> ConfigEntry | None:
    """The panel's ESPHome entry (voice satellite), of the ones with the panel id as their device name: the one of the
    MAC address the panel's entry keeps while it is there; else one whose device names its user first
    (`voice_pick.pick`). While none names a user, an ESPHome entry of another device is never taken for it."""
    picked = _picked(hass, panel_id, mac)
    return picked[0] if picked else None


def user_sensor(hass: HomeAssistant, entry: ConfigEntry) -> str | None:
    """The entity id of the panel's "Panel user" sensor (a text sensor of its ESPHome device), None without one."""
    picked = _picked(hass, {**entry.data, **entry.options}.get(CONF_PANEL_ID, ""), panel_mac(entry))
    return picked[1] if picked else None


def user_sensors(hass: HomeAssistant, entry: ConfigEntry) -> list[str]:
    """The "Panel user" sensors of every ESPHome entry with the panel id as its device name: without the entry of the
    kept MAC address the one whose device names its user becomes the panel's, so all of them are followed."""
    found = _voice_candidates(hass, {**entry.data, **entry.options}.get(CONF_PANEL_ID, ""))
    return [entity_id for _, entity_id, _ in found if entity_id]


def reported_user(hass: HomeAssistant, entry: ConfigEntry) -> str | None:
    """The id of the Home Assistant user the panel says it is logged in as (its "Panel user" sensor), None when it
    says none: an older panel, the sensor missing, disabled, unavailable or empty, or an ESPHome entry without a key.
    Only an ESPHome entry with a key counts: the sensor's state then comes over the encrypted connection that only the
    panel can answer (over Home Assistant's API only administrators can set an entity's state). Which ESPHome entry is
    the panel's follows only from Home Assistant's own data (`voice_entry`), so no user can hide the sensor."""
    picked = _picked(hass, {**entry.data, **entry.options}.get(CONF_PANEL_ID, ""), panel_mac(entry))
    return picked[2].named if picked else None


def reported_mac(hass: HomeAssistant, entry: ConfigEntry, mac: Any, user: User | None) -> str | None:
    """The MAC address the panel's entry keeps after a device report from this user: the reported one when the user is
    an administrator, or when the panel's ESPHome device confirms it (an ESPHome entry with the panel id, that MAC
    address and a key names this user) and no entry of the kept one is there any more; else the one kept before
    (`voice_pick.kept_mac`). A user who connected first for a panel that named nobody therefore cannot point the panel
    at another ESPHome entry (also not at a device of its own given the panel's name), or at none."""
    found = _voice_candidates(hass, {**entry.data, **entry.options}.get(CONF_PANEL_ID, ""))
    return kept_mac(
        panel_mac(entry),
        mac,
        user.id if user is not None else None,
        bool(user is not None and user.is_admin),
        [candidate for _, _, candidate in found],
    )


@callback
def may_act(hass: HomeAssistant, entry: ConfigEntry, user: User) -> bool:
    """Whether this user may act as the entry's panel: administrators always, otherwise only the panel's user. A panel
    that reports its user names it, and the kept user follows; while a panel reports none, the first user that is not
    an administrator becomes its user."""
    if user.is_admin:
        return True
    reported = reported_user(hass, entry)
    if reported is not None and reported != user.id:
        return False
    kept = panel_user(entry)
    if kept is None:
        set_panel_user(hass, entry, user)
        return True
    if kept["id"] != user.id:
        if reported is None:
            return False
        # the panel reports this user (paired again with another one): the binding moves
        set_panel_user(hass, entry, user)
        return True
    if kept.get("name") != (user.name or ""):
        # renamed in Home Assistant: the PanelOS page shows the new name
        set_panel_user(hass, entry, user)
    return True


@callback
def user_reported(hass: HomeAssistant, entry: ConfigEntry) -> None:
    """The panel's "Panel user" sensor changed: a reported user other than the kept one becomes the panel's user, and
    the links of every other user that is not an administrator end. Nothing changes while it reports none."""
    reported = reported_user(hass, entry)
    kept = panel_user(entry)
    if reported is None or (kept is not None and kept["id"] == reported):
        return
    entry.async_create_task(hass, _async_take_reported(hass, entry, reported))


async def _async_take_reported(hass: HomeAssistant, entry: ConfigEntry, user_id: str) -> None:
    user = await hass.auth.async_get_user(user_id)
    kept = panel_user(entry)
    if reported_user(hass, entry) != user_id or (kept is not None and kept["id"] == user_id):
        # reported again meanwhile, or the panel subscribed as this user and was kept
        return
    if user is None:
        # not one of Home Assistant's users (deleted): only administrators act as the panel until it reports another
        async_dispatcher_send(hass, SIGNAL_PANEL_USER, entry.entry_id, user_id)
        return
    _LOGGER.info("The panel '%s' reports its Home Assistant user: %s", entry.title, user.name or user.id)
    set_panel_user(hass, entry, user)


@callback
def forget_panel_user(hass: HomeAssistant, entry: ConfigEntry) -> bool:
    """Forget the panel's user (the next subscriber is kept); False when the panel reports its user: the binding then
    follows the panel, and nothing is forgotten."""
    if reported_user(hass, entry) is not None:
        return False
    set_panel_user(hass, entry, None)
    return True


def panel_config(entry: ConfigEntry) -> dict[str, Any]:
    """What the panel gets on its subscription (its settings)."""
    options = {**entry.data, **entry.options}
    return {
        "panel_id": options.get(CONF_PANEL_ID, ""),
        "weather_entity": options.get(CONF_WEATHER, ""),
        "media_player_entity": options.get(CONF_MEDIA_PLAYER, ""),
        "show_conversation": bool(options.get(CONF_SHOW_CONVERSATION, True)),
        "voice_look": max(0, min(3, int(options.get(CONF_VOICE_LOOK, 0)))),
        "voice_player": options.get(CONF_VOICE_PLAYER, "selected"),
        "dashboard": options.get(CONF_DASHBOARD, ""),
        "show_header": bool(options.get(CONF_SHOW_HEADER, True)),
        "show_sidebar": bool(options.get(CONF_SHOW_SIDEBAR, False)),
        "skip_resources": list(getattr(getattr(entry, "runtime_data", None), "skip", [])),
        "zoom": max(50, min(150, int(options.get(CONF_ZOOM, 100)))),
        "loading_screen": bool(options.get(CONF_LOADING_SCREEN, True)),
        "pages": _door_speakers(entry, shown_pages(options.get(CONF_PAGES, DEFAULT_PAGES), _calendars(entry))),
        # every person in Home Assistant: a People widget without its own choice shows them all
        "person_entities": _persons(entry),
        # each calendar's colour set in Home Assistant ("#rrggbb" by entity id); the others get the panel's own
        "calendar_colours": _calendar_colours(entry),
        # Home Assistant's notification about this panel's failed update: the panel's own message about it stands back
        "update_notification_id": update_notification_id(entry.entry_id),
        # the weather pages' widgets may be edited on the panel too (a long press, then holding the lock)
        "home_edit": bool(options.get(CONF_HOME_EDIT, False)),
        "screensaver": screensaver_config(options.get(CONF_SCREENSAVER)),
        "dnd": dnd_config(options.get(CONF_DND)),
        "popups": popups_config(options.get(CONF_POPUPS)),
        # what switches the Auto theme, Wi-Fi roaming, how close someone comes before the panel wakes
        "theme_auto": theme_auto_config(options.get(CONF_THEME_AUTO)),
        "wifi_roaming": options.get(CONF_WIFI_ROAMING, True) is not False,
        "wake_distance": options[CONF_WAKE_DISTANCE] if options.get(CONF_WAKE_DISTANCE) in WAKE_DISTANCES else DEFAULT_WAKE_DISTANCE,
        "keep_sounds": _keep_sounds(entry),
        "media_player": _media_player(entry),
        # the Music Assistant entity of that player (music alarms play through it), "" until it has one
        "ma_player": _ma_player(entry),
        # each Music Assistant player and the speaker it plays on: the panel trusts the speaker when they
        # disagree (Music Assistant can say "playing" long after the speaker stopped)
        "player_links": _player_links(entry),
        # the area of the panel's device ("" when it has none)
        "room": _room(entry),
        # the speech recognition of the panel's assistant: what is said while a timer rings is checked with it for a
        # stop word (never sent to the assistant)
        "stt": _stt(entry),
        # the text-to-speech of the panel's assistant: the cameras page's replies at the door are spoken with it
        "tts": _tts(entry),
        **{key: float(options.get(key, default)) for key, (default, *_rest) in REPORTING.items()},
    }


def door_speaker(hass: HomeAssistant, cameras: list[str]) -> str:
    """The speaker at the door a cameras page starts with: the media player on a camera's own device (UniFi Protect,
    for one, has a camera's speaker as a media player of its device), the first camera's that has one; "" for none."""
    entities = er.async_get(hass)
    for camera in cameras:
        entity = entities.async_get(camera)
        if entity is None or not entity.device_id:
            continue
        for e in er.async_entries_for_device(entities, entity.device_id):
            if e.domain == "media_player":
                return e.entity_id
    return ""


def _door_speakers(entry: ConfigEntry, pages: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """The cameras pages without a chosen speaker at the door get the one on their camera's device ("None" is kept as
    the empty text)."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return pages
    for page in pages:
        if page["kind"] == "camera" and not isinstance(page["options"].get("speaker"), str):
            page["options"]["speaker"] = door_speaker(panel.hass, page["entities"])
    return pages


def _persons(entry: ConfigEntry) -> list[str]:
    """Every person.* entity of Home Assistant, in entity id order ([] before the panel's entry is set up)."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return []
    return sorted(panel.hass.states.async_entity_ids("person"))


def _calendars(entry: ConfigEntry) -> list[str]:
    """Every calendar.* entity of Home Assistant, in entity id order ([] before the panel's entry is set up)."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return []
    return sorted(panel.hass.states.async_entity_ids("calendar"))


def _calendar_colours(entry: ConfigEntry) -> dict[str, str]:
    """The calendars' colours set in Home Assistant ({} before the panel's entry is set up)."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return {}
    return calendar_colours(panel.hass)


def _assist_pipeline(entry: ConfigEntry) -> Any:
    """The pipeline of the panel's assistant (its satellite's Assistant select), else the preferred one; None without."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return None
    hass = panel.hass
    try:
        from homeassistant.components.assist_pipeline import async_get_pipeline, async_get_pipelines
    except ImportError:
        return None
    pipeline_id = None
    voice = panel._voice_entry()
    if voice is not None:
        for e in er.async_entries_for_config_entry(er.async_get(hass), voice.entry_id):
            if e.domain == "select" and e.unique_id.endswith("-pipeline"):
                state = hass.states.get(e.entity_id)
                if state is not None:
                    pipeline_id = next((p.id for p in async_get_pipelines(hass) if p.name == state.state), None)
                break
    try:
        return async_get_pipeline(hass, pipeline_id)
    except Exception:  # noqa: BLE001 - no pipelines (assist_pipeline not set up)
        return None


def _tts(entry: ConfigEntry) -> dict[str, str]:
    """The text-to-speech engine (an entity), language and voice of the panel's assistant; without one there, Home
    Assistant's default engine in its own language. {} when Home Assistant has none."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return {}
    hass = panel.hass
    pipeline = _assist_pipeline(entry)
    engine = getattr(pipeline, "tts_engine", None) or ""
    if engine.startswith("tts.") and hass.states.get(engine) is not None:
        return {"engine": engine, "language": pipeline.tts_language or "", "voice": pipeline.tts_voice or ""}
    try:
        from homeassistant.components.tts import async_default_engine

        engine = async_default_engine(hass) or ""
    except Exception:  # noqa: BLE001 - text-to-speech not set up
        engine = ""
    if not engine.startswith("tts."):
        engine = next((s.entity_id for s in hass.states.async_all("tts")), "")
    return {"engine": engine, "language": "", "voice": ""} if engine else {}


def _room(entry: ConfigEntry) -> str:
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return ""
    hass = panel.hass
    areas = ar.async_get(hass)
    for device in dr.async_entries_for_config_entry(dr.async_get(hass), entry.entry_id):
        area = areas.async_get_area(device.area_id) if device.area_id else None
        if area is not None:
            return area.name
    return ""


def _stt(entry: ConfigEntry) -> dict[str, str]:
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return {}
    hass = panel.hass
    try:
        from homeassistant.components.assist_pipeline import async_get_pipeline, async_get_pipelines
    except ImportError:
        return {}
    # the pipeline the panel's satellite uses (its Assistant select), else the preferred one
    pipeline_id = None
    voice = panel._voice_entry()
    if voice is not None:
        for e in er.async_entries_for_config_entry(er.async_get(hass), voice.entry_id):
            if e.domain == "select" and e.unique_id.endswith("-pipeline"):
                state = hass.states.get(e.entity_id)
                if state is not None:
                    pipeline_id = next((p.id for p in async_get_pipelines(hass) if p.name == state.state), None)
                break
    try:
        pipeline = async_get_pipeline(hass, pipeline_id)
    except Exception:  # noqa: BLE001 - no pipelines (assist_pipeline not set up)
        return {}
    if not pipeline.stt_engine:
        return {}
    return {"engine": pipeline.stt_engine, "language": pipeline.stt_language or hass.config.language}


def _player_links(entry: ConfigEntry) -> dict[str, str]:
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return {}
    hass = panel.hass
    devices = dr.async_get(hass)
    name_of = {}
    for d in devices.devices:
        name_of[d.id] = (d.name_by_user or d.name or "").strip().lower()
    speakers: dict[str, list[str]] = {}
    mass: list[tuple[str, str]] = []
    for e in er.async_get(hass).entities.values():
        if e.domain != "media_player" or e.disabled or not e.device_id:
            continue
        name = name_of.get(e.device_id, "")
        if not name:
            continue
        if e.platform == "music_assistant":
            mass.append((e.entity_id, name))
        else:
            speakers.setdefault(name, []).append(e.entity_id)
    # only a speaker that is the one of its name: with several (a receiver's own player, its Chromecast and its AirPlay
    # under one name) there is no telling which one the music plays through, and a quiet one would show the music
    # paused
    return {ma: speakers[name][0] for ma, name in mass if len(speakers.get(name, [])) == 1}


def _ma_player(entry: ConfigEntry) -> str:
    panel = getattr(entry, "runtime_data", None)
    if panel is None:
        return ""
    from .ma import ma_entity  # noqa: PLC0415

    try:
        return ma_entity(panel.hass, _media_player(entry))
    except Exception:  # noqa: BLE001 - Music Assistant away or changed: the panel uses its own player
        return ""


def _media_player(entry: ConfigEntry) -> str:
    """The panel's media player entity (on its voice device, connected via the panel's device)."""
    panel = getattr(entry, "runtime_data", None)
    if panel is None or not panel.device_id:
        return ""
    # iterating the registry's devices (not using it as a mapping) is the supported way
    voice = {d.id for d in dr.async_get(panel.hass).devices if d.via_device_id == panel.device_id} | {panel.device_id}
    for e in er.async_get(panel.hass).entities.values():
        if e.domain == "media_player" and e.device_id in voice and not e.disabled:
            return e.entity_id
    return ""


def voice_player(hass: HomeAssistant, satellite_id: str) -> str | None:
    """The player music commands said to a panel act on (voice_device_context asks for it with ``player: panelos``):
    the player picked on the panel's music page, or the panel's own player when the integration says so. None when
    the satellite belongs to no panel."""
    entity = er.async_get(hass).async_get(satellite_id) if satellite_id else None
    device = dr.async_get(hass).async_get(entity.device_id) if entity and entity.device_id else None
    if device is None:
        return None
    for entry in hass.config_entries.async_entries(DOMAIN):
        panel = getattr(entry, "runtime_data", None)
        if panel is None or not panel.device_id or panel.device_id not in (device.id, device.via_device_id):
            continue
        options = {**entry.data, **entry.options}
        own = _ma_player(entry) or _media_player(entry)
        if options.get(CONF_VOICE_PLAYER, "selected") == "self":
            return own
        return panel.music_player or options.get(CONF_MEDIA_PLAYER, "") or own
    return None


def _keep_sounds(entry: ConfigEntry) -> list[str]:
    """The uploaded sounds of the shared critical alerts this panel shows (it keeps a copy of each)."""
    panel = getattr(entry, "runtime_data", None)
    house = panel.hass.data.get(DOMAIN, {}).get("house") if panel else None
    return house.keep_sounds(entry.entry_id) if house else []


def shown_pages(pages: list[dict[str, Any]], calendars: list[str] | None = None) -> list[dict[str, Any]]:
    """The pages the panel swipes through: the hidden ones are left out (the first, the start page, never is). A
    calendar page that takes every calendar gets the ones of Home Assistant (`calendars`) it does not have yet after its
    own (shown unless ticked off)."""
    return [
        {"kind": page["kind"], "variant": int(page.get("variant", 0)), "entities": _page_entities(page, calendars or []), "options": dict(page.get("options", {}))}
        for i, page in enumerate(pages)
        if i == 0 or not page.get("hidden")
    ]


def _page_entities(page: dict[str, Any], calendars: list[str]) -> list[str]:
    ents = list(page.get("entities", []))
    if page.get("kind") == "calendar" and (page.get("options") or {}).get(EVERY_CALENDAR):
        ents = (ents + [c for c in calendars if c not in ents])[: PAGE_KINDS["calendar"][2]]
    return ents


def _time(value: Any, default: str) -> str:
    return value if isinstance(value, str) and len(value) == 5 and value[2] == ":" else default


def screensaver_config(stored: Any) -> dict[str, Any]:
    """When the screensaver may start, with the defaults filled in."""
    s = {**DEFAULT_SCREENSAVER, **(stored if isinstance(stored, dict) else {})}
    lux = s.get("lux")
    return {
        "when": s["when"] if s.get("when") in SCREENSAVER_WHEN else DEFAULT_SCREENSAVER["when"],
        "lux": lux if isinstance(lux, (int, float)) and not isinstance(lux, bool) else DEFAULT_SCREENSAVER["lux"],
        "from": _time(s.get("from"), DEFAULT_SCREENSAVER["from"]),
        "to": _time(s.get("to"), DEFAULT_SCREENSAVER["to"]),
        "light_entity": s["light_entity"] if isinstance(s.get("light_entity"), str) else "",
        # the clock on it
        "face": _int(s.get("face"), 1, 0, 10),
        "seconds": s.get("seconds", True) is not False,
        "date": s.get("date", True) is not False,
        "weather": s.get("weather", True) is not False,
        "next": s.get("next", True) is not False,
        "weight": _int(s.get("weight"), 600, 300, 800),
        "width": _int(s.get("width"), 100, 70, 130),
        "speed": _int(s.get("speed"), 20, 5, 60),
        "colour": s["colour"] if isinstance(s.get("colour"), str) else "",
        # its next event: the calendars chosen for it (empty: the first custom page's), whether all-day events show
        "calendars": _calendar_list(s.get("calendars")),
        "all_day": s.get("all_day", True) is not False,
    }


def _calendar_list(value: Any) -> list[str]:
    """Calendar entity ids, each once, in their order (stored options may be old or hand-made)."""
    out: list[str] = []
    for c in value if isinstance(value, list) else []:
        if isinstance(c, str) and c.startswith("calendar.") and c not in out:
            out.append(c)
    return out[:64]


def theme_auto_config(stored: Any) -> dict[str, Any]:
    """What switches the Auto theme, with the defaults filled in."""
    s = stored if isinstance(stored, dict) else {}
    return {
        "by": s["by"] if s.get("by") in THEME_AUTO_BY else DEFAULT_THEME_AUTO["by"],
        "from": _time(s.get("from"), DEFAULT_THEME_AUTO["from"]),
        "to": _time(s.get("to"), DEFAULT_THEME_AUTO["to"]),
    }


def _int(value: Any, default: int, low: int, high: int) -> int:
    """A whole number within a range, else the default (stored options may be old or hand-made)."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return default
    return max(low, min(high, int(value)))


def dnd_config(stored: Any) -> dict[str, Any]:
    """Do not disturb, with the defaults filled in."""
    s = stored if isinstance(stored, dict) else {}
    allow = s.get("allow") if isinstance(s.get("allow"), dict) else {}
    return {
        "mode": s["mode"] if s.get("mode") in DND_MODES else DEFAULT_DND["mode"],
        "from": _time(s.get("from"), DEFAULT_DND["from"]),
        "to": _time(s.get("to"), DEFAULT_DND["to"]),
        "allow": {key: bool(allow.get(key, DEFAULT_DND["allow"][key])) for key in DND_ALLOW},
    }


def popups_config(stored: Any) -> dict[str, Any]:
    """How new notifications show, with the defaults filled in."""
    s = {**DEFAULT_POPUPS, **(stored if isinstance(stored, dict) else {})}
    seconds = s.get("seconds")
    return {
        "kind": s["kind"] if s.get("kind") in POPUP_KINDS else DEFAULT_POPUPS["kind"],
        "sound": bool(s.get("sound")),
        "seconds": int(seconds) if isinstance(seconds, (int, float)) and not isinstance(seconds, bool) else DEFAULT_POPUPS["seconds"],
        "until": bool(s.get("until")),
    }


def panel_caps(entry: ConfigEntry) -> list[str]:
    """What the panel can do, as it reported it (an NSPanel Pro until it does)."""
    caps = entry.data.get(CONF_CAPS)
    return list(caps) if isinstance(caps, list) else list(DEFAULT_CAPS)


def _number(value: Any, low: int, high: int) -> int:
    return max(low, min(high, int(value))) if isinstance(value, (int, float)) and not isinstance(value, bool) else low


def _text(value: Any, most: int) -> str:
    return value[:most] if isinstance(value, str) else ""


def _alarm(value: dict[str, Any]) -> dict[str, Any]:
    """One alarm as the panel reports it, with only the fields the page uses."""
    days = value.get("days") if isinstance(value.get("days"), list) else []
    days = [bool(d) for d in days[:7]]
    return {
        "h": _number(value.get("h"), 0, 23),
        "m": _number(value.get("m"), 0, 59),
        "days": days + [False] * (7 - len(days)),
        "label": _text(value.get("label"), 32),
        "sound": _number(value.get("sound"), 0, 5),
        "on": bool(value.get("on", True)),
        "tone": _text(value.get("tone"), 120),
        "tone_name": _text(value.get("tone_name"), 60),
    }


def _alarm_key(a: dict[str, Any]) -> tuple:
    """What makes two alarms the same (as set on the page and as the panel reports it)."""
    days = [bool(d) for d in (a.get("days") or [])[:7]]
    return (int(a.get("h", 0)), int(a.get("m", 0)), tuple(days + [False] * (7 - len(days))), str(a.get("label", "")),
            bool(a.get("on", True)), str(a.get("tone", "auto") or "auto"))


def _scalar(value: Any) -> bool:
    return value is None or isinstance(value, (bool, int, float)) or (isinstance(value, str) and len(value) <= _TEXT_MAX)


def _user_settings(entry: er.RegistryEntry | er.DeletedRegistryEntry | None) -> dict[str, Any]:
    """What a user may have set on an entity, to carry over to its new entry."""
    if entry is None:
        return {}
    settings: dict[str, Any] = {
        key: value
        for key, value in (
            ("name", entry.name),
            ("icon", entry.icon),
            ("area_id", entry.area_id),
            ("hidden_by", entry.hidden_by),
            ("disabled_by", entry.disabled_by),
            ("aliases", entry.aliases or None),
            ("labels", entry.labels or None),
        )
        if value is not None and value is not UNDEFINED
    }
    if entry.options and entry.options is not UNDEFINED:
        settings["options"] = {domain: dict(options) for domain, options in entry.options.items()}
    return settings


class Panel:
    """Live data and device of one panel (the entry's runtime data)."""

    def __init__(self, hass: HomeAssistant, entry: ConfigEntry) -> None:
        # the reconnect grace (see `reachable`)
        self._gone_since: float | None = None
        self._grace_cancel: Any = None
        self._ever_connected = False
        self.hass = hass
        self.entry = entry
        self.panel_id: str = {**entry.data, **entry.options}.get(CONF_PANEL_ID, "")
        # Home Assistant's own wake word selects of the voice device, kept in line with the panel's wake words
        self.wake_word_selects = WakeWordSelects(hass, self._voice_entry)
        self.states: dict[str, Any] = {}
        self.options: dict[str, list[str]] = {}
        self.device_id: str | None = None
        self.signal = f"{DOMAIN}_update_{entry.entry_id}"
        self._adders: dict[str, tuple[AddEntitiesCallback, Factory]] = {}
        self._added: set[str] = set()
        # Entities an older PanelOS on the panel still has on its ESPHome
        # device (entity id → key): ours follow once ESPHome drops them, with
        # the same entity id and the user's settings.
        self._waiting: dict[str, str] = {}
        self._saved: dict[str, dict[str, Any]] = {}
        self._unsub_waiting: Callable[[], None] | None = None
        # Pages waiting for a picture of the screen (panelos/page/screen); the newest picture (data,
        # type, when) and when the last one was handed out and the panel last asked (monotonic seconds,
        # None before the first time: the monotonic clock starts with the machine).
        self._screen_waiters: list[asyncio.Future[tuple[bytes, str]]] = []
        self._screen_latest: tuple[bytes, str, float] | None = None
        self._screen_given: float | None = None
        self._screen_asked: float | None = None
        # The dashboard the web view shows (the panel reports it) and the
        # card resources it leaves out there (worked out by refresh_skip).
        self.web_dashboard = ""
        # The player picked on the panel's music page (it reports it), "" until it does.
        self.music_player = ""
        # The panel's alarms as it reports them (they live on the panel), None until it does.
        self.alarms: list[dict[str, Any]] | None = None
        # Alarms set on the PanelOS page that the panel has not confirmed yet: kept (also over a restart)
        # and sent again until the panel reports exactly them.
        self.pending_alarms: list[dict[str, Any]] | None = None
        self._pending_store: Store = Store(hass, 1, f"panelos.pending.{entry.entry_id}")
        # when they were last sent (monotonic seconds), None before the first time
        self._pending_sent: float | None = None
        # The panel's own settings as it last reported them (None until it does), and the copy kept at a Reboot to
        # Android ({"id", "values"}, in the same store): given back when the panel links again after a new install,
        # until it says it holds them.
        self.settings: dict[str, Any] | None = None
        self.settings_copy: dict[str, Any] | None = None
        self.skip: list[str] = []
        self.resources: list[dict[str, Any]] = []
        self._skip_task: asyncio.Task | None = None
        # The "Panel user" sensors of the ESPHome devices with the panel's name that are followed, and how to stop
        # following them.
        self._user_sensors: list[str] = []
        self._unsub_user_sensor: Callable[[], None] | None = None
        # What the panel reports of its updates (its slots, state, progress; see updates.py), None until it does (a
        # panel whose system cannot update from Home Assistant never does).
        self.update: dict[str, Any] | None = None

    def unique_id(self, key: str) -> str:
        return f"{self.panel_id}-{key}"

    # -- changes kept until the panel confirms them ---------------------------------

    async def async_load_pending(self) -> None:
        data = await self._pending_store.async_load()
        alarms = data.get("alarms") if isinstance(data, dict) else None
        self.pending_alarms = alarms if isinstance(alarms, list) else None
        copy = data.get("settings") if isinstance(data, dict) else None
        ok = isinstance(copy, dict) and isinstance(copy.get("id"), str) and isinstance(copy.get("values"), dict)
        self.settings_copy = copy if ok else None

    def _pending_data(self) -> dict[str, Any]:
        data: dict[str, Any] = {}
        if self.pending_alarms is not None:
            data["alarms"] = self.pending_alarms
        if self.settings_copy is not None:
            data["settings"] = self.settings_copy
        return data

    async def async_keep_settings(self) -> None:
        """Keeps a copy of the panel's own settings before a Reboot to Android (the stock firmware removes PanelOS):
        stored at once, given back when the panel links again after a new install (`settings_back`)."""
        if self.settings is None:
            raise HomeAssistantError(f"The PanelOS panel '{self.panel_id}' has not sent its settings yet; try again in a moment")
        self.settings_copy = {"id": datetime.now(UTC).isoformat(), "values": dict(self.settings)}
        await self._pending_store.async_save(self._pending_data())

    def settings_back(self) -> dict[str, Any] | None:
        """The kept copy for the panel's subscription, None without one."""
        return dict(self.settings_copy) if self.settings_copy is not None else None

    @callback
    def _settings_reported(self, own: Any, taken: Any) -> None:
        if isinstance(own, dict) and len(json.dumps(own)) <= _SETTINGS_MAX:
            self.settings = own
        if self.settings_copy is not None and taken == self.settings_copy["id"]:
            # the panel holds the copy given back: done with it
            self.settings_copy = None
            self._pending_store.async_delay_save(self._pending_data, 1)

    @callback
    def set_pending_alarms(self, alarms: list[dict[str, Any]], cancelled: list[dict[str, Any]] | None = None) -> bool:
        """Keeps the alarms until the panel reports them; sends them now if it is connected (True).

        `cancelled`: the alarms this change switched off or deleted (h, m, days, label), sent with this first send
        only; the panel ends their snooze too, also for an alarm that was off already (a once alarm that rang).
        """
        self.pending_alarms = alarms
        self._pending_store.async_delay_save(self._pending_data, 1)
        return self._send_pending(force=True, cancelled=cancelled)

    @callback
    def _send_pending(self, force: bool = False, cancelled: list[dict[str, Any]] | None = None) -> bool:
        if self.pending_alarms is None or not self.connected:
            return False
        now = time.monotonic()
        if not force and self._pending_sent is not None and now - self._pending_sent < 20:
            return False
        self._pending_sent = now
        request: dict[str, Any] = {"type": "alarms", "list": self.pending_alarms}
        if cancelled:
            request["cancelled"] = cancelled
        async_dispatcher_send(self.hass, SIGNAL_SHOW, self.panel_id, request)
        return True

    @callback
    def _confirm_pending(self, reported: list[dict[str, Any]]) -> None:
        """The panel reported its alarms: the kept ones are done when they match, else sent again."""
        if self.pending_alarms is None:
            return
        if [_alarm_key(a) for a in reported] == [_alarm_key(a) for a in self.pending_alarms]:
            self.pending_alarms = None
            self._pending_store.async_delay_save(self._pending_data, 1)
        else:
            self._send_pending()

    # -- links -------------------------------------------------------------

    def _sends(self, connection_id: int | None = None) -> list[Send]:
        return [
            send
            for pid, cid, send in links(self.hass).values()
            if (connection_id is None or cid == connection_id) and find_entry(self.hass, pid) is self.entry and not link_gone(self.hass, cid)
        ]

    @property
    def connected(self) -> bool:
        return bool(self._sends())

    def linked_on(self, connection_id: int) -> bool:
        """True when this connection follows the panel's subscription."""
        return bool(self._sends(connection_id))

    def send_command(self, key: str, value: Any) -> None:
        sends = self._sends()
        if not sends:
            raise HomeAssistantError(f"The PanelOS panel '{self.panel_id}' is not connected")
        for send in sends:
            send({"key": key, "value": value})

    @property
    def reachable(self) -> bool:
        """Connected, or away for less than RECONNECT_GRACE: the entities keep their last state through a short
        reconnect (a Wi-Fi hiccup, the panel's app restarting) instead of turning unavailable and back."""
        if self.connected:
            self._gone_since = None
            return True
        return self._gone_since is not None and time.monotonic() - self._gone_since < RECONNECT_GRACE

    def away_for(self) -> float | None:
        """How long the panel has been away, in seconds: None while it is connected, and before it ever was."""
        if self.connected or self._gone_since is None:
            return None
        return time.monotonic() - self._gone_since

    @callback
    def _links_changed(self) -> None:
        if self.connected:
            self._gone_since = None
            if self._grace_cancel is not None:
                self._grace_cancel()
                self._grace_cancel = None
        elif self._gone_since is None and self._ever_connected:
            self._gone_since = time.monotonic()
            # when the grace is over, the entities look again (unavailable now, unless the panel is back)
            self._grace_cancel = async_call_later(self.hass, RECONNECT_GRACE + 0.5, self._grace_over)
        if self.connected:
            self._ever_connected = True
        async_dispatcher_send(self.hass, self.signal, None)

    @callback
    def _grace_over(self, _now: Any) -> None:
        self._grace_cancel = None
        async_dispatcher_send(self.hass, self.signal, None)

    @callback
    def _cancel_grace(self) -> None:
        if self._grace_cancel is not None:
            self._grace_cancel()
            self._grace_cancel = None

    @callback
    def keep_for_reload(self) -> None:
        """The entry unloads: its last states and the reconnect state wait for the entry set up again (a reload),
        so the entities come back with their states and a drop gets its grace as before."""
        kept(self.hass)[self.entry.entry_id] = {
            "at": time.monotonic(),
            "states": dict(self.states),
            "options": {k: list(v) for k, v in self.options.items()},
            "update": self.update,
            "settings": self.settings,
            "ever": self._ever_connected or self.connected,
            "gone_since": None if self.connected else self._gone_since,
        }

    @callback
    def _resume_after_reload(self) -> None:
        """Set up again soon after an unload (a reload): the last states and the grace go on. A panel that stays
        connected through the reload counts as connected before, so its next drop gets the grace too."""
        old = kept(self.hass).pop(self.entry.entry_id, None)
        now = time.monotonic()
        if old and now - old["at"] < KEPT_FOR_RELOAD:
            self.states.update(old["states"])
            self.options.update(old["options"])
            self.update = old.get("update")
            self.settings = old.get("settings")
            self._ever_connected = bool(old["ever"])
            if self._ever_connected and not self.connected:
                # away during the reload: the grace runs from when it went away (or from the reload)
                self._gone_since = old["gone_since"] if old["gone_since"] is not None else old["at"]
                left = RECONNECT_GRACE - (now - self._gone_since)
                if left > 0:
                    self._grace_cancel = async_call_later(self.hass, left + 0.5, self._grace_over)
        if self.connected:
            self._ever_connected = True

    # -- screen picture ----------------------------------------------------

    async def async_screenshot(self, timeout: float = 8) -> tuple[bytes, str]:
        """A picture of what the panel shows now and its type. The panel streams for a few seconds after
        each request, so a picture newer than the last one handed out is returned at once."""
        now = time.monotonic()
        if self._screen_asked is None or now - self._screen_asked > 1.0:
            self._screen_asked = now
            self.send_command("screenshot", None)
        latest = self._screen_latest
        if latest is not None and (self._screen_given is None or latest[2] > self._screen_given) and now - latest[2] < 1.0:
            self._screen_given = latest[2]
            return latest[0], latest[1]
        future: asyncio.Future[tuple[bytes, str]] = self.hass.loop.create_future()
        self._screen_waiters.append(future)
        try:
            async with asyncio.timeout(timeout):
                return await future
        except TimeoutError as err:
            raise HomeAssistantError(f"The PanelOS panel '{self.panel_id}' sent no picture") from err
        finally:
            if future in self._screen_waiters:
                self._screen_waiters.remove(future)

    @callback
    def screen_received(self, data: bytes, mime: str = "image/png") -> None:
        now = time.monotonic()
        self._screen_latest = (data, mime, now)
        waiters, self._screen_waiters = self._screen_waiters, []
        if waiters:
            self._screen_given = now
        for future in waiters:
            if not future.done():
                future.set_result((data, mime))

    # -- setup -------------------------------------------------------------

    @callback
    def async_setup(self) -> None:
        """Register the device, link the voice device and take over old entities."""
        info = dict(self.entry.data.get(CONF_DEVICE, {}))
        voice_entry = self._voice_entry()
        if not info.get("mac") and voice_entry and voice_entry.unique_id:
            info["mac"] = voice_entry.unique_id
        if not info.get("name") and voice_entry:
            info["name"] = voice_entry.title
        self._register_device(info)
        if voice_entry:
            self._link_voice_device(voice_entry)
        if info.get("mac"):
            self._take_over_esphome_entities(info["mac"])
        self._resume_after_reload()
        self.entry.async_on_unload(async_dispatcher_connect(self.hass, SIGNAL_LINKS, self._links_changed))
        self.entry.async_on_unload(self._cancel_grace)
        self.entry.async_on_unload(self._stop_waiting)
        # The user the panel reports on its ESPHome device: followed, and looked up again when sensors come, go or are
        # renamed (the ESPHome entry may be added after this one).
        self._follow_user_sensor()
        self.entry.async_on_unload(
            self.hass.bus.async_listen(er.EVENT_ENTITY_REGISTRY_UPDATED, self._sensors_changed, event_filter=self._is_sensor)
        )
        self.entry.async_on_unload(self._stop_user_sensor)
        self.entry.async_on_unload(self.wake_word_selects.stop)
        # A dashboard saved in Home Assistant may need other card resources.
        self.entry.async_on_unload(self.hass.bus.async_listen("lovelace_updated", self._lovelace_updated))
        # Dashboards and resources are there once Home Assistant has started.
        self.entry.async_on_unload(async_at_started(self.hass, self._started))

    @callback
    def _started(self, _hass: HomeAssistant) -> None:
        # a callback: it runs in the event loop (a plain function would run in a worker thread)
        self.refresh_skip()
        # the selects as Home Assistant restored them (an older panel does not report its wake words)
        self.wake_word_selects.schedule(30)

    @callback
    def _lovelace_updated(self, event: Event) -> None:
        path = event.data.get("url_path") or "lovelace"
        if path in (self.dashboard, None) or (path == "lovelace" and self.dashboard in ("", "lovelace")):
            self.refresh_skip()

    # -- the panel's user --------------------------------------------------
    # The panel reports the Home Assistant user it is logged in as on its ESPHome device ("Panel user"); a change moves
    # the binding (`user_reported`). The sensors of every ESPHome device with the panel's name are followed: the one
    # that names a user becomes the panel's once the entry of the kept MAC address is gone (a panel replaced by
    # another one, the old panel's ESPHome entry deleted).

    @callback
    def _follow_user_sensor(self) -> None:
        sensors = user_sensors(self.hass, self.entry)
        if sensors != self._user_sensors:
            self._stop_user_sensor()
            self._user_sensors = sensors
            if sensors:
                self._unsub_user_sensor = async_track_state_change_event(self.hass, sensors, self._user_sensor_changed)
        user_reported(self.hass, self.entry)

    @callback
    def _stop_user_sensor(self) -> None:
        if self._unsub_user_sensor is not None:
            self._unsub_user_sensor()
            self._unsub_user_sensor = None
        self._user_sensors = []

    @callback
    def _user_sensor_changed(self, _event: Event) -> None:
        # the state machine is read again, not the event; the PanelOS page offers Forget only without a reported user
        user_reported(self.hass, self.entry)
        async_dispatcher_send(self.hass, SIGNAL_PAGE)

    @callback
    def _is_sensor(self, data: er.EventEntityRegistryUpdatedData) -> bool:
        return data["entity_id"].startswith("sensor.")

    @callback
    def _sensors_changed(self, _event: Event) -> None:
        self._follow_user_sensor()

    # -- timers ------------------------------------------------------------
    # The panel's timers are Home Assistant's own (its timer manager, the ones voice starts and stops): started,
    # paused, extended and cancelled from the panel too, so voice, the panel and any other device see the same.

    def timer_device_id(self) -> str | None:
        """The panel's voice satellite device: Home Assistant's timers belong to it."""
        voice = self._voice_entry()
        if voice is None:
            return None
        manager = self.hass.data.get(TIMER_DATA)
        for device in dr.async_entries_for_config_entry(dr.async_get(self.hass), voice.entry_id):
            if manager is not None and manager.is_timer_device(device.id):
                return device.id
        return None

    def timers_now(self) -> list[dict[str, Any]]:
        """The timers running on the panel now (for a panel that just connected)."""
        manager = self.hass.data.get(TIMER_DATA)
        device_id = self.timer_device_id()
        if manager is None or device_id is None:
            return []
        return [
            {"id": t.id, "name": t.name or "", "total": t.seconds, "left": t.seconds_left, "active": t.is_active}
            for t in manager.timers.values()
            if t.device_id == device_id and not t.conversation_command
        ]

    def _voice_entry(self) -> ConfigEntry | None:
        """The panel's ESPHome entry (voice satellite): same device name."""
        return voice_entry(self.hass, self.panel_id, panel_mac(self.entry))

    def _register_device(self, info: dict[str, str]) -> None:
        connections = {(dr.CONNECTION_NETWORK_MAC, dr.format_mac(info["mac"]))} if info.get("mac") else set()
        device = dr.async_get(self.hass).async_get_or_create(
            config_entry_id=self.entry.entry_id,
            identifiers={(DOMAIN, self.panel_id)},
            connections=connections,
            name=info.get("name") or self.panel_id,
            manufacturer=info.get("manufacturer") or "PanelOS",
            model=info.get("model"),
            sw_version=info.get("sw_version"),
            hw_version=info.get("hw_version"),
        )
        self.device_id = device.id

    def _link_voice_device(self, voice_entry: ConfigEntry) -> None:
        """The ESPHome device is "connected via" this one (the panel)."""
        dev_reg = dr.async_get(self.hass)
        for device in dr.async_entries_for_config_entry(dev_reg, voice_entry.entry_id):
            if device.via_device_id is not None:
                continue
            dev_reg.async_update_device(device.id, via_device_id=self.device_id)
            ours = dev_reg.async_get(self.device_id) if self.device_id else None
            if ours and ours.area_id is None and device.area_id:
                dev_reg.async_update_device(ours.id, area_id=device.area_id)

    # -- entities ----------------------------------------------------------

    def _take_over_esphome_entities(self, mac: str) -> None:
        """Until PanelOS 0.0.3 these entities were on the ESPHome device."""
        ent_reg = er.async_get(self.hass)
        loaded = entity_sources(self.hass)
        for key, (esphome_platform, name) in ESPHOME_ENTITIES.items():
            domain = KEY_DOMAIN[key]
            if ent_reg.async_get_entity_id(domain, DOMAIN, self.unique_id(key)):
                continue
            old_unique_id = f"{mac.upper()}/0/{esphome_platform}/{name}"
            old_id = ent_reg.async_get_entity_id(domain, "esphome", old_unique_id)
            if old_id is None:
                # Already dropped by ESPHome (the panel runs a newer PanelOS):
                # the same entity id, while it is free.
                deleted = ent_reg.deleted_entities.get((domain, "esphome", old_unique_id))
                if (
                    deleted
                    and not ent_reg.async_is_registered(deleted.entity_id)
                    and self.hass.states.async_available(deleted.entity_id)
                ):
                    self._create_entry(key, deleted.entity_id, _user_settings(deleted))
                continue
            if old_id in loaded:
                self._waiting[old_id] = key
                self._saved[old_id] = _user_settings(ent_reg.async_get(old_id))
                continue
            ent_reg.async_update_entity_platform(
                old_id,
                DOMAIN,
                new_config_entry_id=self.entry.entry_id,
                new_unique_id=self.unique_id(key),
                new_device_id=self.device_id,
            )
            _LOGGER.info("%s moved from the panel's ESPHome device to its PanelOS device", old_id)
        if self._waiting and self._unsub_waiting is None:
            _LOGGER.warning(
                "The panel '%s' still has %s on its ESPHome device (an older PanelOS); "
                "they move here once the panel runs PanelOS 0.0.4 or later",
                self.panel_id,
                ", ".join(sorted(self._waiting)),
            )
            self._unsub_waiting = self.hass.bus.async_listen(
                er.EVENT_ENTITY_REGISTRY_UPDATED, self._registry_updated, event_filter=self._is_waiting_removal
            )

    @callback
    def _stop_waiting(self) -> None:
        if self._unsub_waiting:
            self._unsub_waiting()
            self._unsub_waiting = None

    @callback
    def _is_waiting_removal(self, data: er.EventEntityRegistryUpdatedData) -> bool:
        return data["action"] == "remove" and data["entity_id"] in self._waiting

    @callback
    def _registry_updated(self, event: Event[er.EventEntityRegistryUpdatedData]) -> None:
        old_id = event.data["entity_id"]
        key = self._waiting.pop(old_id)
        if not self._waiting:
            self._stop_waiting()
        self.entry.async_create_task(self.hass, self._add_moved(old_id, key))

    async def _add_moved(self, old_id: str, key: str) -> None:
        # ESPHome removes the entity itself just after its registry entry.
        for _ in range(50):
            if self.hass.states.get(old_id) is None:
                break
            await asyncio.sleep(0.1)
        self._create_entry(key, old_id, self._saved.pop(old_id, {}))
        self._add(key)

    def _create_entry(self, key: str, entity_id: str, saved: dict[str, Any]) -> None:
        """Registry entry of one of our entities with an old entity id and settings."""
        ent_reg = er.async_get(self.hass)
        new = ent_reg.async_get_or_create(
            KEY_DOMAIN[key],
            DOMAIN,
            self.unique_id(key),
            config_entry=self.entry,
            device_id=self.device_id,
            suggested_object_id=entity_id.split(".", 1)[1],
        )
        options = saved.pop("options", {})
        if saved:
            ent_reg.async_update_entity(new.entity_id, **saved)
        for domain, values in options.items():
            ent_reg.async_update_entity_options(new.entity_id, domain, values)
        _LOGGER.info("%s moved from the panel's ESPHome device to its PanelOS device", new.entity_id)

    @callback
    def add_platform(self, domain: str, add_entities: AddEntitiesCallback, factory: Factory) -> None:
        """Called by each platform: adds its entities (later the waiting ones)."""
        self._adders[domain] = (add_entities, factory)
        waiting = set(self._waiting.values())
        for key in ENTITY_KEYS[domain]:
            if key not in waiting:
                self._add(key)

    @callback
    def _add(self, key: str) -> None:
        adder = self._adders.get(KEY_DOMAIN[key])
        if adder is None or key in self._added:
            return
        self._added.add(key)
        add_entities, factory = adder
        add_entities([factory(self, key)])

    # -- reports -----------------------------------------------------------

    @callback
    def apply_report(self, msg: dict[str, Any], user: User | None) -> None:
        """A report of the panel (`user`: the user of the connection that sent it)."""
        changed: set[str] = set()
        for key, value in (msg.get("states") or {}).items():
            if key in KEY_DOMAIN and _scalar(value) and self.states.get(key, _MISSING) != value:
                self.states[key] = value
                changed.add(key)
        for key, options in (msg.get("options") or {}).items():
            if key in _SELECT_KEYS and isinstance(options, list):
                clean = [o[:_TEXT_MAX] for o in options[:_OPTIONS_MAX] if isinstance(o, str)]
                if self.options.get(key) != clean:
                    self.options[key] = clean
                    changed.add(key)
        if isinstance(device := msg.get("device"), dict):
            self._device_reported(device, user)
        if isinstance(words := msg.get("wake_words"), list):
            self.wake_word_selects.reported([w[:_TEXT_MAX] for w in words[:_WAKE_WORDS_MAX] if isinstance(w, str)])
        if isinstance(alarms := msg.get("alarms"), list):
            clean = [_alarm(a) for a in alarms[:_ALARMS_MAX] if isinstance(a, dict)]
            if clean != self.alarms:
                self.alarms = clean
                changed.add("alarms")
            pending = self.pending_alarms is not None
            self._confirm_pending(clean)
            if pending and self.pending_alarms is None:
                changed.add("alarms")
        elif self.pending_alarms is not None:
            # a report without alarms (an older panel or between): the kept ones go again
            self._send_pending()
        if "settings" in msg or "settings_taken" in msg:
            self._settings_reported(msg.get("settings"), msg.get("settings_taken"))
        if isinstance(player := msg.get("music_player"), str) and player != self.music_player:
            self.music_player = player[:_TEXT_MAX]
        if isinstance(dashboard := msg.get("dashboard"), str) and dashboard != self.web_dashboard:
            self.web_dashboard = dashboard[:_TEXT_MAX]
            self.refresh_skip()
            changed.add("dashboard")
        if isinstance(update := msg.get("update"), dict) and (clean := clean_report(update)) != self.update:
            old, self.update = self.update, clean
            if (updates := self.hass.data.get(DOMAIN, {}).get("updates")) is not None:
                updates.reported(self, old)
            changed.add("update")
        if changed:
            async_dispatcher_send(self.hass, self.signal, changed)
            async_dispatcher_send(self.hass, SIGNAL_PAGE)

    # -- card resources ------------------------------------------------------

    @property
    def dashboard(self) -> str:
        """The dashboard the web view shows: the one set here, else the panel's."""
        return {**self.entry.data, **self.entry.options}.get(CONF_DASHBOARD) or self.web_dashboard

    @callback
    def refresh_skip(self) -> None:
        """Works out again which card resources the shown dashboard needs."""
        if self._skip_task and not self._skip_task.done():
            self._skip_task.cancel()
        self._skip_task = self.entry.async_create_task(self.hass, self._async_refresh_skip())

    async def _async_refresh_skip(self) -> None:
        options = {**self.entry.data, **self.entry.options}
        dashboard = self.dashboard
        self.resources = await async_resource_list(self.hass, dashboard) if dashboard else []
        keep = set(options.get(CONF_KEEP_RESOURCES, []))
        skip = (
            [r["url"].split("?")[0] for r in self.resources if not r["needed"] and r["url"] not in keep]
            if options.get(CONF_SKIP_UNUSED, True)
            else []
        )
        async_dispatcher_send(self.hass, SIGNAL_PAGE)
        if skip != self.skip:
            self.skip = skip
            async_dispatcher_send(self.hass, SIGNAL_CONFIG_UPDATED, self.panel_id)

    def _device_reported(self, device: dict[str, Any], user: User | None) -> None:
        info = {key: device[key][:64] for key in _DEVICE_FIELDS if isinstance(device.get(key), str) and device[key]}
        # the MAC address picks the panel's ESPHome entry: a new one only when confirmed (see `reported_mac`)
        if mac := reported_mac(self.hass, self.entry, device.get("mac"), user):
            info["mac"] = mac
        caps = device.get("caps")
        if isinstance(caps, list):
            caps = sorted({c[:_CAP_MAX] for c in caps[:_CAPS_MAX] if isinstance(c, str) and c})
            if caps != self.entry.data.get(CONF_CAPS):
                self.hass.config_entries.async_update_entry(self.entry, data={**self.entry.data, CONF_CAPS: caps})
                async_dispatcher_send(self.hass, SIGNAL_PAGE)
        if info == self.entry.data.get(CONF_DEVICE):
            return
        self.hass.config_entries.async_update_entry(self.entry, data={**self.entry.data, CONF_DEVICE: info})
        self._register_device(info)
        if voice_entry := self._voice_entry():
            self._link_voice_device(voice_entry)
