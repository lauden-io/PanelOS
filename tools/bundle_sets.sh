#!/bin/sh
# The bundle sets of the updates from Home Assistant on a panel: panelos/system/<version> on the persistent partition,
# and on the data partition while it is mounted (app/src/update.rs keeps them, locked with the immutable attribute).
# tools/install_bundles.sh sends this to the panel to find the sets nothing uses any more and to remove them: after a
# Reboot to Android and a new install, the version that ran before still fills the persistent partition.
#
#   sh bundle_sets.sh list           one line per set: "set <dir> <KB> <version> <role> <mounted 0|1>"
#   sh bundle_sets.sh remove <dir>…  each set that no loop device uses: unlocked and removed
#
# (taken into another script with BUNDLE_SETS_LIB=1: bundle_sets_list, bundle_sets_remove). <role>:
#   running  the version the running system is: its bundles mount from this set first
#   slot     a PanelOS image in the recovery or the boot partition is this version (the one Roll back starts)
#   update   an update is under way (its note is there): every set stays
#   none     no system on the panel is this version
# <mounted> 1: a file of the set backs a loop device (a mounted bundle); such a set is never touched.
# remove says for each: "freed <dir> <KB>", "gone <dir>", "kept <dir> mounted" or "failed <dir>".
#
# Tests: R=<folder> runs it on a copy of a panel's folders (R/etc, R/mnt, R/sys, R/dev); paths in and out are the
# panel's own.

R=${R:-}

# The device of a partition, by its name.
bs_part() {
	for b in "$R"/sys/class/block/mmcblk0p*; do
		[ -f "$b/uevent" ] || continue
		if grep -qx "PARTNAME=$1" "$b/uevent"; then
			echo "$R/dev/${b##*/}"
			return 0
		fi
	done
	return 1
}

# The version of the PanelOS image in a partition (its boot image header's name), nothing for another system's
# image (a PanelOS image starts its own init from the initramfs: rdinit=/init on its command line).
bs_slot_version() {
	d=$(bs_part "$1") || return 0
	[ "$(dd if="$d" bs=8 count=1 2> /dev/null)" = "ANDROID!" ] || return 0
	cmdline=$(dd if="$d" bs=1 skip=64 count=512 2> /dev/null | tr -d '\000')
	case " $cmdline " in *" rdinit=/init "*) ;; *) return 0 ;; esac
	dd if="$d" bs=1 skip=48 count=16 2> /dev/null | tr -d '\000'
}

# The files the loop devices are attached to.
bs_backing() {
	cat "$R"/sys/block/loop*/loop/backing_file 2> /dev/null
}

# 1 when a file of the set (a panel path) backs a loop device.
bs_mounted() {
	for f in $2; do
		case $f in "$1"/*) echo 1; return ;; esac
	done
	echo 0
}

bundle_sets_list() {
	running=$(cat "$R/etc/panelos-version" 2> /dev/null)
	slots=" $(bs_slot_version recovery) $(bs_slot_version boot) "
	backing=$(bs_backing)
	busy=""
	[ -e "$R/mnt/persist/nspanel/update/trying.json" ] && busy=1
	for top in /mnt/persist/panelos/system /mnt/data/panelos/system; do
		case $top in /mnt/data/*) mountpoint -q "$R/mnt/data" || continue ;; esac
		for d in "$R$top"/*; do
			[ -d "$d" ] || continue
			s=${d#"$R"}
			v=${s##*/}
			role=none
			case $slots in *" $v "*) role=slot ;; esac
			[ "$v" = "$running" ] && role=running
			[ -n "$busy" ] && role=update
			echo "set $s $(du -sk "$d" | cut -f1) $v $role $(bs_mounted "$s" "$backing")"
		done
	done
}

bundle_sets_remove() {
	backing=$(bs_backing)
	for s in "$@"; do
		case $s in
		/mnt/persist/panelos/system/* | /mnt/data/panelos/system/*) ;;
		*) echo "failed $s"; continue ;;
		esac
		case ${s#/mnt/*/panelos/system/} in "" | . | .. | */*) echo "failed $s"; continue ;; esac
		d=$R$s
		if [ ! -e "$d" ]; then
			echo "gone $s"
			continue
		fi
		if [ "$(bs_mounted "$s" "$backing")" = 1 ]; then
			echo "kept $s mounted"
			continue
		fi
		kb=$(du -sk "$d" | cut -f1)
		chattr -R -i "$d" 2> /dev/null
		rm -rf "$d"
		if [ -e "$d" ]; then
			echo "failed $s"
		else
			echo "freed $s $kb"
		fi
	done
	sync
}

# (a script that takes this in sets BUNDLE_SETS_LIB=1 first: its own arguments are not these)
[ -n "${BUNDLE_SETS_LIB:-}" ] || case ${1:-} in
list) bundle_sets_list ;;
remove)
	shift
	bundle_sets_remove "$@"
	;;
esac
