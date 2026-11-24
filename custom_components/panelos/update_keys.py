"""The public keys PanelOS release packages are signed with (ed25519, 32 bytes, as 64 hex digits).

The panel is the authority: it installs only packages signed by a key built into its image. The integration checks
the signature too, only to refuse a bad package before a panel downloads it. A package from the project's GitHub
releases must be signed by one of these keys; a package built and uploaded by its user is checked against these and
the keys its panels report (see ``updates.py``).

The release key and the offline backup key, the same keys as ``tools/keys/release.pem`` and ``backup.pem``. The tests use
throwaway keys of their own.
"""

from __future__ import annotations

RELEASE_KEY = "e6cba2158546f8bc6576295f2270b6b3e3a564fdc917681acf26c720129be986"
BACKUP_KEY = "4df90c7dd64dabfb138570d68fedc61f3ea008cc7822f3bb34ef673819f2b0d1"

RELEASE_KEYS: dict[str, str] = {name: key for name, key in (("release", RELEASE_KEY), ("backup", BACKUP_KEY)) if key}
