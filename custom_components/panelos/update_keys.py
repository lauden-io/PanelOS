"""The public keys PanelOS release packages are signed with (ed25519, 32 bytes, as 64 hex digits).

The panel is the authority: it installs only packages signed by a key built into its image. The integration checks
the signature too, only to refuse a bad package before a panel downloads it. A package from the project's GitHub
releases must be signed by one of these keys; a package built and uploaded by its user is checked against these and
the keys its panels report (see ``updates.py``).

Placeholders: the release key and the offline backup key do not exist yet. Until they are filled in here (the same
keys as ``tools/keys/``), no package from GitHub is accepted. The tests use throwaway keys of their own.
"""

from __future__ import annotations

RELEASE_KEY = ""
BACKUP_KEY = ""

RELEASE_KEYS: dict[str, str] = {name: key for name, key in (("release", RELEASE_KEY), ("backup", BACKUP_KEY)) if key}
