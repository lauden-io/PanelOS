#!/bin/sh
# The on-panel half of tools/repartition.sh. That script pushes it to a folder in /tmp on the panel and starts
# it there with setsid, so a dropped SSH connection cannot stop it half way; it reads the result from
# <dir>/<step>.status ("ok" or "FAILED: ...") and <dir>/<step>.log. It never restarts the panel.
#
#   repartition_panel.sh prepare <dir>   copies keypart, STSN and the boot slot's image to their new places and
#                                        makes the new data file system with a copy of the data. It writes only
#                                        space the running (stock) table does not use: the panel still starts
#                                        as before, and running it again is fine.
#   repartition_panel.sh switch <dir>    writes the new GPT: the backup GPT first, then the primary entries
#                                        (LBA 2..33), the primary header (LBA 1) last; every write with fsync,
#                                        read back from the eMMC and compared. A run that stopped half way, even
#                                        in the middle of a write, goes on from there; it refuses any state in
#                                        which a write would leave no valid table.
#
# <dir>/plan.env (from tools/repartition.sh): devices, LBAs, lengths and checksums. <dir>/old-head.bin: LBA 0..33
# as checked; <dir>/new-head.bin, <dir>/new-tail.bin: the new table (tools/gpt_layout.py make).
# Plain POSIX sh with busybox applets (dd with skip_bytes/count_bytes/direct, md5sum, losetup, flock).

STEP=${1:-}
DIR=${2:-}
case "$STEP" in prepare | switch) ;; *) echo "usage: $0 prepare|switch <dir>" >&2; exit 2 ;; esac
[ -d "$DIR" ] || { echo "no folder $DIR" >&2; exit 2; }
STATUS=$DIR/$STEP.status
MIB=1048576

log() { echo "$(date +%H:%M:%S) $*"; }
status() { printf '%s\n' "$*" > "$STATUS.new" && mv "$STATUS.new" "$STATUS"; }
fail() {
	log "FAILED: $*"
	status "FAILED: $*"
	exit 1
}
md5() { md5sum | cut -d' ' -f1; }
# md5 of <length> bytes at byte <offset> of a device, read past the page cache
dev_md5() { dd if="$1" bs=$MIB skip="$2" count="$3" iflag=skip_bytes,count_bytes,direct 2>/dev/null | md5; }
file_md5() { dd if="$1" bs=$MIB skip="$2" count="$3" iflag=skip_bytes,count_bytes 2>/dev/null | md5; }
# copy <length> bytes from <src> at <offset> to <dst> at <offset>, past the page cache, then fsync
copy() {
	dd if="$1" of="$3" bs=$MIB skip="$2" seek="$4" count="$5" iflag=skip_bytes,count_bytes \
		oflag=seek_bytes,direct conv=notrunc,fsync 2>/dev/null
}
drop_caches() {
	sync
	echo 3 > /proc/sys/vm/drop_caches 2>/dev/null || log "note: page cache not dropped (the reads use O_DIRECT)"
}
sysval() { cat "/sys/class/block/${1##*/}/$2"; }

# The lock keeps a second start (a repeated command) from running alongside.
exec 9> "$DIR/$STEP.lock"
flock -n 9 || { echo "another $STEP is running" >&2; exit 1; }
status running
log "$STEP started"

# plan.env: only NAME=value lines with plain values, then read as shell variables.
[ -f "$DIR/plan.env" ] || fail "plan.env missing"
if grep -v -E '^[A-Z][A-Z0-9_]*=[A-Za-z0-9/._-]*$' "$DIR/plan.env" | grep -q .; then
	fail "plan.env has a line that is not NAME=value"
fi
. "$DIR/plan.env"
S=512

# The disk must be the one that was checked.
[ "$(sysval "$DISK" size)" = "$DISK_SECTORS" ] || fail "$DISK is not $DISK_SECTORS sectors"
[ "$(cat "/sys/class/block/${DISK##*/}/queue/logical_block_size")" = $S ] || fail "$DISK: sectors are not 512 bytes"
[ "$(wc -c < "$DIR/old-head.bin")" = $((34 * S)) ] || fail "old-head.bin is not 34 sectors"
[ "$(md5sum < "$DIR/old-head.bin" | cut -d' ' -f1)" = "$OLD_HEAD_MD5" ] || fail "old-head.bin is not the one checked"

prepare() {
	# The partitions of the running table must be where the plan says.
	for p in KERNEL:OLD_KERNEL BOOT:OLD_BOOT SYSTEM:OLD_SYSTEM KEYPART:OLD_KEYPART STSN:OLD_STSN \
		STBACK:OLD_STBACK USERDATA:OLD_USERDATA; do
		eval "dev=\$${p%%:*}_DEV start=\$${p#*:}_START sectors=\$${p#*:}_SECTORS"
		[ -b "$dev" ] || fail "$dev is not a block device"
		[ "$(sysval "$dev" start)" = "$start" ] && [ "$(sysval "$dev" size)" = "$sectors" ] ||
			fail "$dev is not at $start+$sectors"
	done
	[ "$(dev_md5 "$DISK" 0 $((34 * S)))" = "$OLD_HEAD_MD5" ] || fail "the partition table changed since the check"
	# Where the new pieces go: inside old partitions nothing uses any more.
	[ "$NEW_BOOT_START" = "$OLD_KERNEL_START" ] || fail "new boot does not start at the old kernel partition"
	[ "$NEW_KEYPART_START" -ge "$OLD_SYSTEM_START" ] &&
		[ $((NEW_STSN_START + NEW_STSN_SECTORS)) -le $((OLD_SYSTEM_START + OLD_SYSTEM_SECTORS)) ] ||
		fail "new keypart/STSN not inside the old system partition"
	[ "$NEW_KEYPART_SECTORS" = "$OLD_KEYPART_SECTORS" ] && [ "$NEW_STSN_SECTORS" = "$OLD_STSN_SECTORS" ] ||
		fail "keypart/STSN sizes differ"
	[ $((PREP_DATA_BLOCKS * 8)) = "$PREP_DATA_SECTORS" ] &&
		[ "$NEW_USERDATA_START" -ge $((NEW_STSN_START + NEW_STSN_SECTORS)) ] &&
		[ $((NEW_USERDATA_START + PREP_DATA_SECTORS)) -le "$OLD_KEYPART_START" ] ||
		fail "the new file system would not stay in front of the old keypart"
	len=$BOOT_IMAGE_LEN
	[ "$len" -gt 0 ] && [ $((len % 2048)) = 0 ] && [ "$len" -le $((OLD_BOOT_SECTORS * S)) ] &&
		[ "$len" -le $((OLD_KERNEL_SECTORS * S)) ] || fail "boot image length $len does not fit"
	[ "$(head -c 8 "$BOOT_DEV")" = "ANDROID!" ] || fail "no boot image in $BOOT_DEV"
	[ "$(dd if="$BOOT_DEV" bs=$MIB count="$len" iflag=count_bytes 2>/dev/null | md5)" = "$BOOT_IMAGE_MD5" ] ||
		fail "the boot slot's image is not the one checked"
	# The data is copied from a read-only file system, so nothing written after the copy is lost.
	ro=$(awk -v m="$DATA_SRC" '$2 == m { split($4, o, ","); print o[1] }' /proc/mounts)
	[ "$ro" = ro ] || fail "$DATA_SRC is not mounted read-only"
	used_kib=$(du -sk "$DATA_SRC" | cut -f1)
	[ $((used_kib + used_kib / 10 + 65536)) -lt $((PREP_DATA_SECTORS / 2)) ] ||
		fail "$DATA_SRC holds ${used_kib} KiB, too much for the new file system before the switch"

	# What must stay as it is: both copies of the table, the old keypart/STSN (U-Boot reads them until the
	# switch), the start of stback, the start and the end of the old data partition. The loop device below has
	# no size limit (busybox losetup has none): only the file system's block count keeps it in its place, and
	# this compare shows if anything spilled.
	keep_md5s() {
		dev_md5 "$DISK" 0 $((34 * S)) &&
			dev_md5 "$DISK" $(((DISK_SECTORS - 33) * S)) $((33 * S)) &&
			dev_md5 "$KEYPART_DEV" 0 $((OLD_KEYPART_SECTORS * S)) &&
			dev_md5 "$STSN_DEV" 0 $((OLD_STSN_SECTORS * S)) &&
			dev_md5 "$STBACK_DEV" 0 $((4 * MIB)) &&
			dev_md5 "$USERDATA_DEV" 0 $((4 * MIB)) &&
			dev_md5 "$USERDATA_DEV" $((OLD_USERDATA_SECTORS * S - MIB)) $MIB
	}
	before=$(keep_md5s) || fail "cannot read the areas to keep"

	# 1. keypart and STSN to their new places (in the old system partition)
	for p in KEYPART STSN; do
		eval "src=\$${p}_DEV n=\$(( OLD_${p}_SECTORS * S )) at=\$(( ( NEW_${p}_START - OLD_SYSTEM_START ) * S ))"
		want=$(dev_md5 "$src" 0 "$n")
		copy "$src" 0 "$SYSTEM_DEV" "$at" "$n" || fail "copying $p"
		drop_caches
		[ "$(dev_md5 "$SYSTEM_DEV" "$at" "$n")" = "$want" ] || fail "$p copy read back differs"
		log "$p copied to LBA $((OLD_SYSTEM_START + at / S)) ($n bytes, md5 $want)"
	done

	# 2. the boot slot's image to the start of the new boot partition (the old kernel partition)
	copy "$BOOT_DEV" 0 "$KERNEL_DEV" 0 "$len" || fail "copying the boot image"
	drop_caches
	[ "$(dev_md5 "$KERNEL_DEV" 0 "$len")" = "$BOOT_IMAGE_MD5" ] || fail "boot image copy read back differs"
	log "boot image copied to LBA $OLD_KERNEL_START ($len bytes, md5 $BOOT_IMAGE_MD5)"

	# 3. the new data file system through a loop device at the new partition's start, limited by its block count
	LOOP=$(losetup -f) || fail "no free loop device"
	losetup -o $((NEW_USERDATA_START * S)) "$LOOP" "$DISK" || fail "losetup $LOOP"
	NEW=$DIR/newdata
	cleanup() {
		mountpoint -q "$NEW" 2>/dev/null && umount "$NEW"
		[ -n "${LOOP:-}" ] && losetup -d "$LOOP" 2>/dev/null
		LOOP=
	}
	trap cleanup EXIT
	[ "$(cat "/sys/block/${LOOP##*/}/loop/offset")" = $((NEW_USERDATA_START * S)) ] &&
		[ "$(cat "/sys/block/${LOOP##*/}/loop/backing_file")" = "$DISK" ] || fail "$LOOP is not at the planned offset"
	# nodiscard: a discard through the loop device would reach past the file system, into the old data
	mke2fs -t ext4 -F -q -E nodiscard -L panelos-data -m 0 -b 4096 "$LOOP" "$PREP_DATA_BLOCKS" ||
		fail "mke2fs"
	info=$(dumpe2fs -h "$LOOP" 2>/dev/null)
	[ "$(echo "$info" | sed -n 's/^Block count: *//p')" = "$PREP_DATA_BLOCKS" ] &&
		[ "$(echo "$info" | sed -n 's/^Block size: *//p')" = 4096 ] &&
		[ "$(echo "$info" | sed -n 's/^Filesystem volume name: *//p')" = panelos-data ] ||
		fail "the new file system is not what was asked"
	log "file system made: $PREP_DATA_BLOCKS blocks of 4 KiB at LBA $NEW_USERDATA_START, label panelos-data"
	mkdir -p "$NEW"
	mount -t ext4 -o rw,noatime "$LOOP" "$NEW" || fail "cannot mount the new file system"
	cp -a "$DATA_SRC/." "$NEW/" || fail "copying the data"
	sync
	# every name and every file's md5 the same on both sides
	for side in old new; do
		[ $side = old ] && root=$DATA_SRC || root=$NEW
		(cd "$root" && find . -path ./lost+found -prune -o -print | sort) > "$DIR/names.$side" &&
			(cd "$root" && find . -path ./lost+found -prune -o -type f -exec md5sum {} + | sort) > "$DIR/md5.$side" ||
			fail "listing $root"
	done
	cmp -s "$DIR/names.old" "$DIR/names.new" || fail "the copy does not have the same names"
	cmp -s "$DIR/md5.old" "$DIR/md5.new" || fail "a copied file differs"
	log "data copied: $(wc -l < "$DIR/names.new") names, $(wc -l < "$DIR/md5.new") files, all md5 equal"
	umount "$NEW" || fail "cannot unmount the new file system"
	losetup -d "$LOOP" || fail "losetup -d $LOOP"
	LOOP=

	# Read back from the eMMC itself (caches dropped, a fresh read-only loop device): a file system check that
	# changes nothing, then every name and md5 once more.
	drop_caches
	LOOP=$(losetup -f) || fail "no free loop device"
	losetup -r -o $((NEW_USERDATA_START * S)) "$LOOP" "$DISK" || fail "losetup $LOOP"
	[ "$(cat "/sys/block/${LOOP##*/}/loop/offset")" = $((NEW_USERDATA_START * S)) ] || fail "$LOOP is not at the planned offset"
	e2fsck -fn "$LOOP" > "$DIR/e2fsck.log" 2>&1 || fail "e2fsck finds problems in the new file system (e2fsck.log)"
	mount -t ext4 -o ro "$LOOP" "$NEW" || fail "cannot mount the new file system read-only"
	(cd "$NEW" && find . -path ./lost+found -prune -o -print | sort) > "$DIR/names.reread" &&
		(cd "$NEW" && find . -path ./lost+found -prune -o -type f -exec md5sum {} + | sort) > "$DIR/md5.reread" ||
		fail "listing the new file system"
	cmp -s "$DIR/names.old" "$DIR/names.reread" && cmp -s "$DIR/md5.old" "$DIR/md5.reread" ||
		fail "read back from the eMMC, the copy differs"
	umount "$NEW" || fail "cannot unmount the new file system"
	losetup -d "$LOOP" || fail "losetup -d $LOOP"
	LOOP=
	trap - EXIT
	log "read back from the eMMC: e2fsck -fn clean, every name and md5 equal"

	drop_caches
	after=$(keep_md5s) || fail "cannot read the areas to keep"
	[ "$after" = "$before" ] || fail "an area outside the planned ones changed"
	log "unchanged: both copies of the table, the old keypart/STSN, the start of stback, the start and end of the old data partition"
	status ok
	log "prepare done"
}

switch() {
	TAIL=$((DISK_SECTORS - 33))
	for f in new-head.bin:34:NEW_HEAD_MD5 new-tail.bin:33:NEW_TAIL_MD5; do
		name=${f%%:*} rest=${f#*:}
		eval "want=\$${rest#*:}"
		[ "$(wc -c < "$DIR/$name")" = $((${rest%%:*} * S)) ] || fail "$name has the wrong size"
		[ "$(md5sum < "$DIR/$name" | cut -d' ' -f1)" = "$want" ] || fail "$name is not the one checked"
	done
	# LBA 0 is never written; it must be the same everywhere.
	[ "$(dev_md5 "$DISK" 0 $S)" = "$(file_md5 "$DIR/old-head.bin" 0 $S)" ] &&
		[ "$(file_md5 "$DIR/new-head.bin" 0 $S)" = "$(file_md5 "$DIR/old-head.bin" 0 $S)" ] || fail "LBA 0 differs"
	region() { # <first sector> <sectors> of the primary: old, new or other
		now=$(dev_md5 "$DISK" $(($1 * S)) $(($2 * S)))
		if [ "$now" = "$(file_md5 "$DIR/new-head.bin" $(($1 * S)) $(($2 * S)))" ]; then
			echo new
		elif [ "$now" = "$(file_md5 "$DIR/old-head.bin" $(($1 * S)) $(($2 * S)))" ]; then
			echo old
		else
			echo other
		fi
	}
	hdr=$(region 1 1)
	ent=$(region 2 32)
	if [ "$(dev_md5 "$DISK" $((TAIL * S)) $((33 * S)))" = "$NEW_TAIL_MD5" ]; then tl=new; else tl=other; fi
	log "now: primary header $hdr, primary entries $ent, backup $tl"
	# A valid table must stay on the disk while each part is written:
	# - the backup holds the new table: the primary may hold anything (a write cut short by a power cut, a header
	#   the idbloader rewrote from the backup); its entries and then its header are written again;
	# - otherwise the backup is written first, which needs a valid primary: the old one or the new one.
	if [ "$tl" != new ] && [ "$hdr$ent" != oldold ] && [ "$hdr$ent" != newnew ]; then
		fail "the primary GPT is not a valid table and the backup GPT is not the new one; nothing written"
	fi

	# 1. the backup GPT (the primary is a valid table meanwhile)
	if [ "$tl" != new ]; then
		copy "$DIR/new-tail.bin" 0 "$DISK" $((TAIL * S)) $((33 * S)) ||
			fail "writing the backup GPT; the primary GPT is unchanged"
	fi
	drop_caches
	[ "$(dev_md5 "$DISK" $((TAIL * S)) $((33 * S)))" = "$NEW_TAIL_MD5" ] ||
		fail "the backup GPT read back differs; the primary GPT is unchanged"
	log "backup GPT (LBA $TAIL..$((DISK_SECTORS - 1))) written and read back"

	# 2. the primary entries: from here until step 3 the primary is invalid and the new backup is the valid table
	if [ "$ent" != new ]; then
		copy "$DIR/new-head.bin" $((2 * S)) "$DISK" $((2 * S)) $((32 * S)) ||
			fail "writing the primary entries; the new backup GPT is valid"
	fi
	drop_caches
	[ "$(dev_md5 "$DISK" $((2 * S)) $((32 * S)))" = "$(file_md5 "$DIR/new-head.bin" $((2 * S)) $((32 * S)))" ] ||
		fail "the primary entries read back differ; the new backup GPT is valid"
	log "primary entries (LBA 2..33) written and read back"

	# 3. the primary header, last
	if [ "$hdr" != new ]; then
		copy "$DIR/new-head.bin" $S "$DISK" $S $S || fail "writing the primary header; the new backup GPT is valid"
	fi
	drop_caches
	[ "$(dev_md5 "$DISK" 0 $((34 * S)))" = "$NEW_HEAD_MD5" ] ||
		fail "the primary GPT read back differs; the new backup GPT is valid"
	[ "$(dev_md5 "$DISK" $((TAIL * S)) $((33 * S)))" = "$NEW_TAIL_MD5" ] || fail "the backup GPT read back differs"
	log "primary GPT (LBA 1..33) written; both copies read back and equal to the new table"
	status ok
	log "switch done"
}

$STEP
