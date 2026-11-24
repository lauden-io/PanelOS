#!/bin/sh
# Buildroot post-build hook.
# Development image: installs the SSH public key for development logins, kept outside this repository:
#   NSPANEL_SSH_PUBKEY_FILE=/path/to/key.pub make ...
# Release image (PANELOS_RELEASE=1, tools/build_image.sh RELEASE=1, its own output folder): nobody's SSH key, no
# SSH server, and none of the development aids the system itself does not use (docs/security.md).
set -e
TARGET="$1"

if [ "${PANELOS_RELEASE:-0}" = 1 ]; then
	# Buildroot never removes files from an earlier build's target: a key left there would ship
	rm -f "$TARGET/root/.ssh/authorized_keys"
	rm -f "$TARGET/usr/sbin/dropbear" "$TARGET/usr/bin/dbclient" "$TARGET/usr/bin/dropbearconvert" \
		"$TARGET/usr/bin/dropbearkey" "$TARGET/usr/bin/scp" "$TARGET/usr/bin/ssh" "$TARGET/etc/dropbear" \
		"$TARGET/etc/default/dropbear" "$TARGET/etc/init.d/S50dropbear" "$TARGET/etc/init.d/S49sshhostkey"
	# syslog lines copied into the kernel log (and so into pstore and onto the serial console)
	rm -f "$TARGET/etc/init.d/S98logforward"
	# bring-up tools nothing in the system runs (i2cset and amixer stay: the app and S30audio use them)
	rm -f "$TARGET/usr/bin/evtest" "$TARGET/usr/bin/aplay" "$TARGET/usr/bin/speaker-test" \
		"$TARGET/usr/sbin/gpio-pulse" "$TARGET/usr/sbin/touch-paint"
	echo release > "$TARGET/etc/panelos-build"
	echo "post-build: release image, no SSH key, no SSH server"
elif [ -n "${NSPANEL_SSH_PUBKEY_FILE:-}" ] && [ -f "$NSPANEL_SSH_PUBKEY_FILE" ]; then
	install -d -m 700 "$TARGET/root/.ssh"
	install -m 600 "$NSPANEL_SSH_PUBKEY_FILE" "$TARGET/root/.ssh/authorized_keys"
	echo "post-build: installed SSH public key"
else
	echo "post-build: no NSPANEL_SSH_PUBKEY_FILE, SSH login will not be possible"
fi

[ "${PANELOS_RELEASE:-0}" = 1 ] || echo development > "$TARGET/etc/panelos-build"

# Root logs in with the SSH key only: no password, also not on the serial
# console (Buildroot leaves it empty).
sed -i 's/^root:[^:]*:/root:*:/' "$TARGET/etc/shadow"

# One system font is enough: the panel app's fonts come with the UI bundle;
# fontconfig (needed by the app's font backend) only must find at least one font.
if [ -d "$TARGET/usr/share/fonts/dejavu" ]; then
	find "$TARGET/usr/share/fonts/dejavu" -type f ! -name DejaVuSans.ttf -delete
fi

# FlatBuffers' compiler comes with the library TensorFlow Lite needs; the panel never runs it.
rm -f "$TARGET/usr/bin/flatc"

# The updater locks the kept bundle sets (immutable attribute); chattr and lsattr (e2fsprogs) let a person see
# and undo it.
for t in chattr lsattr; do
	[ -x "$TARGET/bin/$t" ] || [ -x "$TARGET/usr/bin/$t" ] || { echo "post-build: $t missing (e2fsprogs)"; exit 1; }
done
