"""A panel's update entity: its PanelOS version, the newest one it may have, release notes, install and progress.

Everything comes from ``updates.py``: the installed version and the progress from the panel's report, the newest
version from the releases on GitHub and the packages built by their user. Install makes the package ready, sends it
to the panel (``stage``) and the restart follows the panel's automatic update setting; while an update waits for its
restart, Install restarts the panel now.
"""

from __future__ import annotations

from typing import Any

from homeassistant.components.update import UpdateDeviceClass, UpdateEntity, UpdateEntityFeature
from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.dispatcher import async_dispatcher_connect
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import PanelOSConfigEntry
from .const import DOMAIN, SIGNAL_UPDATES
from .panel import Panel
from .update_package import is_newer
from .updates import Updates, official_kind

# Home Assistant shows at most this much of the summary
_SUMMARY_MAX = 255
_FEATURES = UpdateEntityFeature.INSTALL | UpdateEntityFeature.PROGRESS | UpdateEntityFeature.RELEASE_NOTES | UpdateEntityFeature.SPECIFIC_VERSION


async def async_setup_entry(hass: HomeAssistant, entry: PanelOSConfigEntry, async_add_entities: AddEntitiesCallback) -> None:
    async_add_entities([PanelOSUpdate(entry.runtime_data)])


class PanelOSUpdate(UpdateEntity):
    """The panel's PanelOS."""

    _attr_has_entity_name = True
    _attr_should_poll = False
    _attr_translation_key = "system"
    _attr_device_class = UpdateDeviceClass.FIRMWARE
    _attr_title = "PanelOS"

    def __init__(self, panel: Panel) -> None:
        self._panel = panel
        self._attr_unique_id = panel.unique_id("update")
        self._attr_device_info = DeviceInfo(identifiers={(DOMAIN, panel.panel_id)})

    @property
    def _updates(self) -> Updates:
        return self.hass.data[DOMAIN]["updates"]

    async def async_added_to_hass(self) -> None:
        await super().async_added_to_hass()
        self.async_on_remove(async_dispatcher_connect(self.hass, self._panel.signal, self._panel_updated))
        self.async_on_remove(async_dispatcher_connect(self.hass, SIGNAL_UPDATES, self.async_write_ha_state))

    @callback
    def _panel_updated(self, keys: set[str] | None) -> None:
        if keys is None or keys & {"update", "app_version"}:
            self.async_write_ha_state()

    @property
    def available(self) -> bool:
        return self._panel.reachable

    @property
    def supported_features(self) -> UpdateEntityFeature:
        # a panel whose system cannot update from Home Assistant: the versions and the notes only
        return _FEATURES if self._panel.update is not None else UpdateEntityFeature.RELEASE_NOTES

    @property
    def installed_version(self) -> str | None:
        return self._updates.installed(self._panel)

    @property
    def latest_version(self) -> str | None:
        candidate, _blocked = self._updates.offer(self._panel)
        if candidate is not None:
            return candidate["version"]
        rep = self._panel.update or {}
        if rep.get("state") == "ready_to_restart" and rep.get("target"):
            return rep["target"]
        return self.installed_version

    def version_is_newer(self, latest_version: str, installed_version: str) -> bool:
        # the same order as the integration's (update_package.version_key)
        return is_newer(latest_version, installed_version)

    @property
    def in_progress(self) -> bool:
        return self._updates.progress(self._panel)[0]

    @property
    def update_percentage(self) -> int | None:
        busy, percent, _step = self._updates.progress(self._panel)
        return percent if busy else None

    @property
    def release_summary(self) -> str | None:
        updates = self._updates
        rep = self._panel.update or {}
        candidate, blocked = updates.offer(self._panel)
        result = updates.result(self._panel) or {}
        crash = updates.crashing(self._panel)
        if crash is not None:
            times = "once" if crash["count"] == 1 else f"{crash['count']} times"
            text = f"PanelOS {crash['version']} is not running properly: its app has crashed {times} since the restart."
        elif rep.get("state") == "ready_to_restart" and rep.get("target"):
            text = f"PanelOS {rep['target']} is ready: it installs when the panel restarts."
        elif rep.get("state") == "failed" and result.get("ok") is False:
            text = f"The update to PanelOS {result.get('version') or 'the new version'} failed: {result.get('error')}"
        elif candidate is None and blocked is not None:
            text = blocked[1]
        elif candidate is not None and candidate["source"] == "local":
            # by its signature, as the PanelOS page's tag: a release key's (uploaded or put into the folder) or your own
            kind = official_kind(candidate)
            text = f"An {kind}." if kind else "A package you built."
        else:
            return None
        return text if len(text) <= _SUMMARY_MAX else text[: _SUMMARY_MAX - 1] + "…"

    @property
    def release_url(self) -> str | None:
        candidate, _blocked = self._updates.offer(self._panel)
        return candidate.get("url") if candidate else None

    async def async_install(self, version: str | None, backup: bool, **kwargs: Any) -> None:
        await self._updates.async_install(self._panel, version)

    async def async_release_notes(self) -> str | None:
        return self._updates.release_notes(self._panel)

    async def async_update(self) -> None:
        # Home Assistant's "update entity" action: look for updates now
        await self._updates.async_check(force=True)
