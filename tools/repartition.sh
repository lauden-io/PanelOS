#!/usr/bin/env bash
# Gives a panel the PanelOS partition table (0.1.0) over SSH, one step at a time, with the panel closed: the
# boot partition grows to 64 MiB over the unused kernel partition in front of it, and the old Android area
# becomes one data partition for /mnt/data (about 6.6 GiB on a 7.3 GiB eMMC). docs/devices/nspanel-pro-86/install.md, step 15.
#
#   tools/repartition.sh <host> check   <backup>  reads the table and the panel's state and shows the new
#                                                 table; changes nothing
#   tools/repartition.sh <host> backup  <backup>  copies to <backup>/repartition what the new table gives up:
#                                                 sectors 0..16383 (the table, the idbloader and the vendor
#                                                 storage with this panel's serial number and MAC addresses:
#                                                 private), the last 33 sectors, kernel, metadata, frp,
#                                                 smatek, keypart, STSN and stback; md5 on both sides
#   tools/repartition.sh <host> prepare <backup>  stops the app, makes /mnt/data read-only and copies it to the
#                                                 PC (data-<time>.tar), then fills the places of the new boot,
#                                                 keypart, STSN and data partitions in space the running table
#                                                 does not use. The table stays as it is: a restart brings
#                                                 the panel back as before.
#   tools/repartition.sh <host> switch  <backup>  writes the new table: the backup GPT first, the primary
#                                                 header last, each read back; no restart
#   tools/repartition.sh <host> reboot  <backup>  saves the logs, restarts the panel, waits for PanelOS
#   tools/repartition.sh <host> verify  <backup>  checks the table, the partitions and the mounts
#   tools/repartition.sh <host> grow    <backup>  grows the data file system over the old Android area
#
# <backup> is this panel's backup folder from install step 6; <backup>/repartition is tied to this panel's
# eMMC, and a file in it is never overwritten with other content. Every step checks what it needs first and
# stops at anything it does not expect. The steps that write ask first; the question cannot be skipped.
# DRY_RUN=1: every read and check, then each write the step would do is printed; nothing is written on the
# panel. A missing precondition (an earlier step not done yet) is then shown instead of stopping, so every
# step can be looked at in advance.
# Env: NSPANEL_SSH_KEY (default /root/.ssh/nspanel_dev), KNOWN_HOSTS,
#      SAVE_TMP_FILES (names of further files in the panel's /tmp the reboot step saves, besides the logs)
set -Eeuo pipefail
# Any command that fails stops the run; this says so (once, not again from each subshell).
AFTER=""
trap '[ "$BASH_SUBSHELL" = 0 ] && echo "STOPPED: a command failed (line $LINENO)${AFTER:+; $AFTER}" >&2' ERR

usage="usage: $0 <host> check|backup|prepare|switch|reboot|verify|grow <backup folder>"
HOST="${1:?$usage}"
STEP="${2:?$usage}"
BK="${3:?$usage}"
case "$STEP" in check | backup | prepare | switch | reboot | verify | grow) ;; *) echo "$usage" >&2; exit 2 ;; esac
[ -d "$BK" ] || { echo "backup folder $BK not found" >&2; exit 2; }
REPO="$(cd "$(dirname "$0")/.." && pwd)"
KEY="${NSPANEL_SSH_KEY:-/root/.ssh/nspanel_dev}"
SSHOPT=(-i "$KEY" -o ConnectTimeout=8 -o StrictHostKeyChecking=accept-new
  -o UserKnownHostsFile="${KNOWN_HOSTS:-$HOME/.ssh/panelos_known_hosts}" -o LogLevel=ERROR)
on_panel() { ssh -n "${SSHOPT[@]}" "root@$HOST" "$@"; }
# The same without -n, for sending a file on stdin.
push() { ssh "${SSHOPT[@]}" "root@$HOST" "$@"; }
W="$BK/repartition"       # on the PC: this panel's repartitioning files
R=/tmp/repart             # on the panel: the on-panel script, its plan and logs (RAM)
HOLD=/mnt/persist/nspanel/data_grow_hold
DRY="${DRY_RUN:-}"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT

die() { echo "STOPPED: $*${AFTER:+ ($AFTER)}" >&2; exit 1; }
md5f() { md5sum < "$1" | cut -d' ' -f1; }
# "md5 size" of stdin
md5_size() {
  python3 -c '
import hashlib, sys
h, n = hashlib.md5(), 0
for b in iter(lambda: sys.stdin.buffer.read(1 << 20), b""):
    h.update(b)
    n += len(b)
print(h.hexdigest(), n)'
}
# The command that reads <sectors> sectors of the eMMC from sector <first> past the page cache: 1 MiB blocks
# (busybox dd maps a buffer that size page-aligned; O_DIRECT needs that) with byte offsets and lengths.
rd() { echo "dd if=/dev/mmcblk0 bs=1048576 skip=$(($1 * 512)) count=$(($2 * 512)) iflag=skip_bytes,count_bytes,direct 2>/dev/null"; }
# "text" contains "word" (no grep -q behind a pipe: with pipefail an early exit of grep can fail the writer)
has() { [[ "$1" == *"$2"* ]]; }
bootmode_open() { has "$(on_panel 'nspanel-bootmode status')" "open system"; }
gpt() { python3 "$REPO/tools/gpt_layout.py" "$@" --disk-sectors "$DISK_SECTORS"; }
pass() { echo "  ok       $*"; }
problem() { echo "  PROBLEM  $*"; PROBLEMS=$((PROBLEMS + 1)); }
# A precondition: stops, or with DRY_RUN only says so.
need() {
  local msg=$1
  shift
  "$@" && return 0
  [ -n "$DRY" ] || die "$msg"
  echo "  DRY_RUN: would stop here: $msg"
}

confirm() {
  echo
  echo "$1"
  read -r -p "Type yes to go on: " answer </dev/tty
  [ "$answer" = yes ] || { echo "stopped, nothing changed"; exit 1; }
}

part() {
  on_panel "for d in /sys/class/block/mmcblk0p*; do grep -qx PARTNAME=$1 \$d/uevent && basename \$d; done; true"
}

# The partitions the running kernel uses, as "index name first sectors" (the GPT tool's "rows").
kernel_rows() {
  on_panel 'for d in /sys/class/block/mmcblk0p*; do echo "${d##*mmcblk0p} $(sed -n "s/^PARTNAME=//p" $d/uevent) $(cat $d/start) $(cat $d/size)"; done' | sort -n
}
same_rows() { [ "$(kernel_rows)" = "$(gpt rows "$1")" ]; }

# Header words of the Android boot image at the start of a partition (no image: nothing).
image_words() {
  [ "$(on_panel "head -c 8 /dev/$1" | tr -d '\0')" = "ANDROID!" ] || return 0
  on_panel "head -c 40 /dev/$1 | od -A n -t u4 -v" | tr '\n' ' '
}
image_len() {
  local w pg
  read -r -a w <<<"$(image_words "$1")"
  [ "${#w[@]}" -ge 10 ] || { echo 0; return; }
  # magic magic kernel_size kernel_addr ramdisk_size ramdisk_addr second_size second_addr tags page
  pg=${w[9]}
  echo $(( pg + (w[2] + pg - 1) / pg * pg + (w[4] + pg - 1) / pg * pg + (w[6] + pg - 1) / pg * pg ))
}
ramdisk_size() {
  local w
  read -r -a w <<<"$(image_words "$1")"
  echo "${w[4]:-0}"
}
image_md5() { on_panel "head -c $2 /dev/$1 | md5sum" | cut -d' ' -f1; }
panelos_image() { on_panel "dd if=/dev/$1 bs=1 skip=64 count=512 2>/dev/null | tr -d '\000' | grep -q rdinit=/init && echo yes || true"; }

# The table: LBA 0..33 and the last 33 sectors into $T, md5 on both sides.
read_table() {
  DISK_SECTORS=$(on_panel 'cat /sys/class/block/mmcblk0/size')
  [[ "$DISK_SECTORS" =~ ^[0-9]+$ ]] || die "cannot read the eMMC size"
  [ "$(on_panel 'cat /sys/class/block/mmcblk0/queue/logical_block_size')" = 512 ] || die "the eMMC sectors are not 512 bytes"
  TAIL=$((DISK_SECTORS - 33))
  local h t
  h=$(rd 0 34)
  t=$(rd "$TAIL" 33)
  on_panel "$h" > "$T/head.bin"
  on_panel "$t" > "$T/tail.bin"
  [ "$(stat -c %s "$T/head.bin")" = $((34 * 512)) ] && [ "$(stat -c %s "$T/tail.bin")" = $((33 * 512)) ] &&
    [ "$(md5f "$T/head.bin")" = "$(on_panel "$h | md5sum" | cut -d' ' -f1)" ] &&
    [ "$(md5f "$T/tail.bin")" = "$(on_panel "$t | md5sum" | cut -d' ' -f1)" ] ||
    die "the table read over SSH does not match the panel's"
  [ ! -d "$W" ] || check_folder
}

# The eMMC's identity: the disk GUID and the md5 of sectors 34..16383 (the idbloader and the vendor storage,
# which no step writes and which differ from panel to panel).
disk_identity() {
  local guid area
  guid=$(gpt disk-id "$T/head.bin" "$T/tail.bin") || die "no valid partition table on the eMMC; this tool does not touch it"
  area=$(on_panel "$(rd 34 16350) | md5sum" | cut -d' ' -f1)
  printf 'disk_guid=%s\narea_md5=%s\n' "$guid" "$area"
}

# <backup>/repartition belongs to the eMMC it was made from.
check_folder() {
  if [ -f "$W/disk-id" ]; then
    [ "$(disk_identity)" = "$(cat "$W/disk-id")" ] ||
      die "$W belongs to another panel or eMMC (its disk-id differs): this tool does not touch it"
  elif [ -n "$(ls -A "$W" 2>/dev/null)" ]; then
    die "$W has no disk-id: move it away first"
  fi
}

# A file of <backup>/repartition: written once; the same content again is fine, other content stops the run.
keep_file() { # source, name in $W
  if [ -e "$W/$2" ]; then
    cmp -s "$1" "$W/$2" || die "$W/$2 exists with other content; this tool never overwrites it (move it away if it is no longer needed)"
  else
    cp "$1" "$W/$2.part"
    mv "$W/$2.part" "$W/$2"
    chmod 400 "$W/$2"
  fi
}

# Which copy of the table holds what (for messages).
copies() {
  local p b
  if gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos --copy primary >/dev/null; then
    p="the new table"
  elif gpt check-stock "$T/head.bin" >/dev/null; then
    p="the stock table"
  else
    p="not valid"
  fi
  if gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos --copy backup >/dev/null; then b="the new table"; else b="not the new table"; fi
  echo "primary GPT: $p; backup GPT: $b"
}

# stock | panelos | half (a switch that stopped half way: one copy holds the new table) | other
table_state() {
  if gpt check-stock "$T/head.bin" >/dev/null; then
    echo stock
  elif gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos >/dev/null; then
    echo panelos
  elif gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos --copy backup >/dev/null ||
    gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos --copy primary >/dev/null; then
    echo half
  else
    echo other
  fi
}

# The saved stock table (backup step), LBA 0..33, into $T/old-head.bin. Without a backup, a dry run takes the
# table read now (when it is the stock one).
old_head() {
  if [ ! -f "$W/gpt-head.bin" ] && [ -n "$DRY" ] && [ "$(table_state)" = stock ]; then
    echo "  DRY_RUN: no backup yet; the table read now stands in for the saved one"
    cp "$T/head.bin" "$T/old-head.bin"
    return
  fi
  [ -f "$W/gpt-head.bin" ] || die "no $W/gpt-head.bin: run the backup step first"
  head -c $((34 * 512)) "$W/gpt-head.bin" > "$T/old-head.bin"
  gpt check-stock "$T/old-head.bin" >/dev/null || die "$W/gpt-head.bin is not a stock table"
}

load_plan() {
  local out line
  out=$(gpt plan "$1" --sh) || die "the GPT tool cannot plan the new table"
  while IFS= read -r line; do
    [[ "$line" =~ ^[A-Z][A-Z0-9_]*=[0-9]+$ ]] || die "unexpected plan line: $line"
    eval "$line"
  done <<<"$out"
}

# What a stock-table panel needs before the first write; counts PROBLEMS.
panel_checks() {
  PROBLEMS=0
  local rec boot data cache rs re rd rec_rd boot_rd missing used cap p dev zero
  if bootmode_open; then
    pass "default boot: PanelOS (recovery partition)"
  else
    problem "the default boot must be PanelOS: nspanel-bootmode open"
  fi
  rec=$(part recovery)
  boot=$(part boot)
  data=$(part userdata)
  cache=$(part cache)
  [ "$(panelos_image "$rec")" = yes ] && pass "recovery: a PanelOS image" || problem "no PanelOS image in the recovery partition"
  [ "$(panelos_image "$boot")" = yes ] && pass "boot: a PanelOS image (the stock Android is removed)" ||
    problem "the boot partition does not hold PanelOS: remove the stock Android first (install step 14)"
  # Which slot started this system: the ramdisk size U-Boot put into the device tree, against both headers.
  rs=$(on_panel 'f=/proc/device-tree/chosen/linux,initrd-start; [ -f $f ] && od -A n -t x1 -v $f | tr -d " \n"' || true)
  re=$(on_panel 'f=/proc/device-tree/chosen/linux,initrd-end; [ -f $f ] && od -A n -t x1 -v $f | tr -d " \n"' || true)
  rec_rd=$(ramdisk_size "$rec")
  boot_rd=$(ramdisk_size "$boot")
  if [ "$(image_len "$rec")" = "$(image_len "$boot")" ] &&
    [ "$(image_md5 "$rec" "$(image_len "$rec")")" = "$(image_md5 "$boot" "$(image_len "$boot")")" ]; then
    pass "both slots hold the same image"
  elif [[ "$rs" =~ ^[0-9a-f]+$ ]] && [[ "$re" =~ ^[0-9a-f]+$ ]]; then
    rd=$(( 16#$re - 16#$rs ))
    if [ "$rd" -ge "$rec_rd" ] && [ "$rd" -lt $((rec_rd + 4096)) ] &&
      ! { [ "$rd" -ge "$boot_rd" ] && [ "$rd" -lt $((boot_rd + 4096)) ]; }; then
      pass "this system started from the recovery partition"
    else
      problem "this system did not start from the recovery partition (or it cannot be told): restart it from there first"
    fi
  else
    problem "cannot tell which partition started this system (no initrd location in the device tree)"
  fi
  on_panel "grep -q '^/dev/$cache /mnt/persist ' /proc/mounts" && pass "/mnt/persist on the cache partition" ||
    problem "/mnt/persist is not mounted from the cache partition"
  on_panel "grep -q '^/dev/$data /mnt/data ext4 rw' /proc/mounts && blkid /dev/$data | grep -q 'LABEL=\"panelos-data\"'" &&
    pass "/mnt/data on the userdata partition, label panelos-data" ||
    problem "/mnt/data is not the PanelOS data partition mounted read-write (install step 14, part 4)"
  missing=$(on_panel 'for t in resize2fs mke2fs e2fsck dumpe2fs losetup fuser flock md5sum setsid du cmp awk blkid tar gzip od; do command -v $t >/dev/null || printf "%s " $t; done')
  [ -z "$missing" ] && pass "tools on the panel" || problem "missing on the panel: $missing(PanelOS 0.1.0 or later is needed)"
  on_panel 'grep -q data_grow_hold /etc/init.d/S10persist' && pass "this PanelOS grows the data file system at boot" ||
    problem "this PanelOS does not grow the data file system (0.1.0 or later is needed)"
  on_panel 'grep -qw gpt /proc/cmdline' && pass "the kernel reads the backup GPT when the primary is damaged (gpt)" ||
    problem "the kernel command line lacks gpt (0.1.0 or later is needed)"
  used=$(on_panel 'du -sk /mnt/data | cut -f1')
  cap=$((PREP_DATA_SECTORS / 2))
  [ $((used + used / 10 + 65536)) -lt "$cap" ] &&
    pass "/mnt/data holds $((used / 1024)) MiB; the new file system has $((cap / 1024)) MiB until it grows" ||
    problem "/mnt/data holds $((used / 1024)) MiB, too much for the $((cap / 1024)) MiB before the switch"
  for p in frp smatek keypart STSN; do
    dev=$(part "$p")
    zero=$(on_panel "n=\$((\$(cat /sys/class/block/$dev/size) * 512)); [ \"\$(md5sum < /dev/$dev)\" = \"\$(head -c \$n /dev/zero | md5sum)\" ] && echo yes || true")
    if [ "$zero" = yes ]; then
      echo "  note     $p: all zeros"
    else
      echo "  note     $p: holds data (the backup step copies it; keypart and STSN move with their content)"
    fi
  done
}

# Every file of the backup step against its md5 and size (the .gz file unpacked). backup.md5 lines:
# "<md5> <file> <bytes>".
BACKUP_FILES=(gpt-head.bin gpt-tail.bin kernel.img metadata.img frp.img smatek.img keypart.img STSN.img stback.img.gz)
backup_ok() {
  [ -f "$W/backup.md5" ] || { echo "  no backup in $W"; return 1; }
  local want f got
  for f in "${BACKUP_FILES[@]}"; do
    want=$(awk -v f="$f" '$2 == f { print $1, $3 }' "$W/backup.md5")
    [ -n "$want" ] && [ -f "$W/$f" ] || { echo "  $f is missing"; return 1; }
    case "$f" in
    *.gz) got=$(gunzip -c "$W/$f" | md5_size) ;;
    *) got=$(md5_size < "$W/$f") ;;
    esac
    [ "$got" = "$want" ] || { echo "  $W/$f does not match its md5 and size"; return 1; }
  done
  echo "  backup in $W checked"
}

# Starts the on-panel script for a step and waits for its status.
run_on_panel() {
  local step=$1 limit=$2 waited=0 st=""
  on_panel "rm -f $R/$step.status; cd $R && setsid sh $R/repartition_panel.sh $step $R > $R/$step.log 2>&1 < /dev/null &"
  echo "running $step on the panel..."
  while [ "$waited" -lt "$limit" ]; do
    sleep 5
    waited=$((waited + 5))
    st=$(on_panel "cat $R/$step.status 2>/dev/null" 2>/dev/null || echo "(no answer)")
    case "$st" in ok | FAILED*) break ;; esac
  done
  on_panel "cat $R/$step.log" 2>/dev/null | sed 's/^/  panel: /' || true
  [ "$st" = ok ] && return 0
  if [ "$waited" -ge "$limit" ]; then
    echo "no result after $limit s (last status: $st); it may still run: read $R/$step.log on the panel"
  fi
  return 1
}

send() { # local file, name on the panel
  push "cat > $R/$2" < "$1"
  [ "$(on_panel "md5sum < $R/$2" | cut -d' ' -f1)" = "$(md5f "$1")" ] || die "sending $2 failed"
}

send_script() {
  on_panel "mkdir -p $R"
  tr -d '\r' < "$REPO/tools/repartition_panel.sh" > "$T/repartition_panel.sh"
  send "$T/repartition_panel.sh" repartition_panel.sh
}

write_plan_env() { # extra lines on stdin
  local v
  {
    for v in DISK_SECTORS LAST_USABLE OLD_KERNEL_START OLD_KERNEL_SECTORS OLD_BOOT_START OLD_BOOT_SECTORS \
      OLD_SYSTEM_START OLD_SYSTEM_SECTORS OLD_KEYPART_START OLD_KEYPART_SECTORS OLD_STSN_START OLD_STSN_SECTORS \
      OLD_STBACK_START OLD_STBACK_SECTORS OLD_USERDATA_START OLD_USERDATA_SECTORS NEW_BOOT_START NEW_BOOT_SECTORS \
      NEW_KEYPART_START NEW_KEYPART_SECTORS NEW_STSN_START NEW_STSN_SECTORS NEW_USERDATA_START \
      NEW_USERDATA_SECTORS PREP_DATA_BLOCKS PREP_DATA_SECTORS; do
      echo "$v=${!v}"
    done
    echo "DISK=/dev/mmcblk0"
    echo "OLD_HEAD_MD5=$(md5f "$T/old-head.bin")"
    cat
  } > "$T/plan.env"
}

# The partitions of the stock table the on-panel script works with, checked against the plan: KERNEL_DEV ...
old_devices() {
  local p dev start size v
  for p in kernel boot system keypart STSN stback userdata; do
    dev=$(part "$p")
    [ -n "$dev" ] || die "no $p partition"
    v=${p^^}
    read -r start size <<<"$(on_panel "cat /sys/class/block/$dev/start /sys/class/block/$dev/size" | tr '\n' ' ')"
    eval "[ \"$start\" = \"\$OLD_${v}_START\" ] && [ \"$size\" = \"\$OLD_${v}_SECTORS\" ]" ||
      die "$p (/dev/$dev) is not where the table says"
    eval "${v}_DEV=/dev/$dev"
  done
}

app_stopped() { [ -z "$(on_panel 'pidof nspanel-app || true')" ]; }
data_ro() { [ "$(on_panel "awk '\$2 == \"/mnt/data\" { split(\$4, o, \",\"); print o[1] }' /proc/mounts")" = ro ]; }
hold_set() { on_panel "[ -f $HOLD ]"; }
boot_id() { on_panel 'cat /proc/sys/kernel/random/boot_id'; }
prepared_this_boot() { [ -f "$W/prepared" ] && [ "$(sed -n 's/^boot_id=//p' "$W/prepared")" = "$(boot_id)" ]; }

step_check() {
  read_table
  local state
  state=$(table_state)
  case "$state" in
  stock)
    same_rows "$T/head.bin" || die "the running kernel's partitions differ from the table on the eMMC"
    echo "partition table: the stock table (20 partitions), eMMC $DISK_SECTORS sectors"
    gpt show "$T/head.bin" "$T/tail.bin" | grep '^backup' | sed 's/^/  /' || true
    if prepared_this_boot && data_ro; then
      echo "prepared in this start of the panel (the app stopped, /mnt/data read-only)."
      echo "Next: tools/repartition.sh $HOST switch $BK (or restart the panel to leave everything as it was)"
      return
    fi
    load_plan "$T/head.bin"
    panel_checks
    echo
    echo "the new table:"
    gpt plan "$T/head.bin" | sed 's/^/  /'
    echo
    [ "$PROBLEMS" = 0 ] || { echo "$PROBLEMS problem(s): fix them before the backup step"; exit 1; }
    echo "ready. Next: tools/repartition.sh $HOST backup $BK"
    ;;
  panelos)
    if same_rows "$T/head.bin"; then
      echo "partition table: the PanelOS table, in use. Next: verify, then grow"
    else
      echo "partition table: the PanelOS table is on the eMMC; the panel still runs with the old one. Next: reboot"
    fi
    ;;
  half)
    echo "partition table: a switch stopped half way ($(copies))."
    echo "Next: tools/repartition.sh $HOST switch $BK (it goes on from there)"
    ;;
  *)
    gpt show "$T/head.bin" "$T/tail.bin" | sed 's/^/  /' || true
    die "this table is neither the stock table nor the PanelOS table; this tool does not touch it"
    ;;
  esac
}

# A copy of the backup step: md5 on both sides and the size it must have (a read that stopped early gives the
# same md5 on both ends). A file already in $W is kept when it is the same and stops the run when it is not.
get_raw() { # file in $W, panel command printing the bytes, bytes expected
  local f=$1 cmd=$2 size=$3 want got
  want=$(on_panel "$cmd | md5sum" | cut -d' ' -f1)
  if [ -e "$W/$f" ]; then
    [ "$(md5_size < "$W/$f")" = "$want $size" ] ||
      die "$W/$f exists with other content; this tool never overwrites it (move it away if it is no longer needed)"
    echo "  $f: already here"
  else
    on_panel "$cmd" > "$W/$f.part"
    got=$(md5_size < "$W/$f.part")
    [ "$got" = "$want $size" ] || die "$f: md5 and size here $got, on the panel $want, expected $size bytes"
    mv "$W/$f.part" "$W/$f"
    chmod 400 "$W/$f"
    echo "  $f: $size bytes, md5 $want"
  fi
  echo "$want $f $size" >> "$T/backup.md5"
}

get_gz() { # file in $W, device on the panel, bytes expected (unpacked)
  local f=$1 dev=$2 size=$3 want got
  want=$(on_panel "md5sum < $dev" | cut -d' ' -f1)
  if [ -e "$W/$f" ]; then
    [ "$(gunzip -c "$W/$f" | md5_size)" = "$want $size" ] ||
      die "$W/$f exists with other content; this tool never overwrites it (move it away if it is no longer needed)"
    echo "  $f: already here"
  else
    on_panel "gzip -1 -c < $dev" > "$W/$f.part"
    got=$(gunzip -c "$W/$f.part" | md5_size)
    [ "$got" = "$want $size" ] || die "$f: unpacked md5 and size here $got, on the panel $want, expected $size bytes"
    mv "$W/$f.part" "$W/$f"
    chmod 400 "$W/$f"
    echo "  $f: $(stat -c %s "$W/$f") bytes packed, $size unpacked, md5 $want"
  fi
  echo "$want $f $size" >> "$T/backup.md5"
}

part_bytes() { echo $(( $(on_panel "cat /sys/class/block/$1/size") * 512 )); }

step_backup() {
  read_table
  [ "$(table_state)" = stock ] || die "the backup step is for a panel with the stock table"
  same_rows "$T/head.bin" || die "the running kernel's partitions differ from the table on the eMMC"
  # The backup of install step 6 must be this panel's, complete.
  local p dev f
  for p in uboot trust misc resource kernel boot recovery security backup system vendor oem frp smatek keypart STSN; do
    f="$BK/$p.img"
    dev=$(part "$p")
    [ -f "$f" ] || die "$f not found: the backup of install step 6 is needed"
    [ "$(stat -c %s "$f")" = $(( $(on_panel "cat /sys/class/block/$dev/size") * 512 )) ] ||
      die "$f is not the size of this panel's $p partition"
  done
  echo "backup of install step 6: complete"
  if [ -n "$DRY" ]; then
    echo "DRY_RUN: would copy to $W: gpt-head.bin (sectors 0..16383), gpt-tail.bin (the last 33), kernel,"
    echo "  metadata, frp, smatek, keypart, STSN (raw) and stback (gzip); nothing copied"
    return
  fi
  mkdir -p "$W"
  chmod 700 "$W"
  disk_identity > "$T/disk-id"
  keep_file "$T/disk-id" disk-id
  : > "$T/backup.md5"
  get_raw gpt-head.bin "$(rd 0 16384)" $((16384 * 512))
  get_raw gpt-tail.bin "$(rd "$TAIL" 33)" $((33 * 512))
  for p in kernel metadata frp smatek keypart STSN; do
    dev=$(part "$p")
    get_raw "$p.img" "cat /dev/$dev" "$(part_bytes "$dev")"
  done
  dev=$(part stback)
  get_gz stback.img.gz "/dev/$dev" "$(part_bytes "$dev")"
  keep_file "$T/backup.md5" backup.md5
  backup_ok || die "the backup does not check out"
  echo "Keep $W private: gpt-head.bin holds this panel's serial number and MAC addresses."
  echo "Next: tools/repartition.sh $HOST prepare $BK"
}

step_prepare() {
  read_table
  local state
  state=$(table_state)
  [ "$state" != half ] || die "a switch stopped half way: run the switch step again"
  [ "$state" = stock ] || die "the prepare step is for a panel with the stock table"
  same_rows "$T/head.bin" || die "the running kernel's partitions differ from the table on the eMMC"
  load_plan "$T/head.bin"
  panel_checks
  need "$PROBLEMS problem(s), see above" [ "$PROBLEMS" = 0 ]
  need "no complete backup: run the backup step first" backup_ok
  old_head
  # The backup GPT may already be the new one: a switch that wrote only that part before the panel restarted.
  gpt make "$T/old-head.bin" "$T/new-head.bin" "$T/new-tail.bin" >/dev/null || die "the GPT tool cannot make the new table"
  need "the primary GPT on the panel is not the one saved by the backup step" cmp -s "$T/old-head.bin" "$T/head.bin"
  need "the backup GPT on the panel is neither the one saved by the backup step nor the new one" \
    eval '[ ! -f "$W/gpt-tail.bin" ] || cmp -s "$W/gpt-tail.bin" "$T/tail.bin" || cmp -s "$T/new-tail.bin" "$T/tail.bin"'
  old_devices
  local len md5
  len=$(image_len "${BOOT_DEV#/dev/}")
  [ "$len" -gt 0 ] && [ "$len" -le $((OLD_BOOT_SECTORS * 512)) ] || die "no image of a fitting length in the boot partition"
  md5=$(image_md5 "${BOOT_DEV#/dev/}" "$len")
  write_plan_env <<EOF
KERNEL_DEV=$KERNEL_DEV
BOOT_DEV=$BOOT_DEV
SYSTEM_DEV=$SYSTEM_DEV
KEYPART_DEV=$KEYPART_DEV
STSN_DEV=$STSN_DEV
STBACK_DEV=$STBACK_DEV
USERDATA_DEV=$USERDATA_DEV
DATA_SRC=/mnt/data
BOOT_IMAGE_LEN=$len
BOOT_IMAGE_MD5=$md5
EOF
  cat <<EOF

prepare writes (the running table does not use any of these places):
  LBA $NEW_KEYPART_START..$((NEW_KEYPART_START + NEW_KEYPART_SECTORS - 1)) (in the old system partition): a copy of keypart
  LBA $NEW_STSN_START..$((NEW_STSN_START + NEW_STSN_SECTORS - 1)) (in the old system partition): a copy of STSN
  LBA $NEW_BOOT_START..$((NEW_BOOT_START + len / 512 - 1)) (the old kernel partition): the boot partition's PanelOS image, $len bytes, md5 $md5
  LBA $NEW_USERDATA_START..$((NEW_USERDATA_START + PREP_DATA_SECTORS - 1)) (old system to smatek): a new ext4 file system, label panelos-data,
      $PREP_DATA_BLOCKS blocks of 4 KiB, with a copy of /mnt/data (every file's md5 checked); it ends in
      front of the old keypart, which the stock U-Boot reads until the switch
  $HOLD: keeps the boot from growing the file system until the grow step
and on the PC: $W/data-<time>.tar, a copy of /mnt/data.
Before it the app stops and /mnt/data becomes read-only, until the switch and the restart (a restart without
the switch leaves the panel as it was).
EOF
  if [ -n "$DRY" ]; then
    echo "DRY_RUN: the plan the panel would get:"
    sed 's/^/  /' "$T/plan.env"
    echo "DRY_RUN: nothing written"
    return
  fi
  confirm "This stops the app and prepares the new partitions in unused space; the table itself is not changed yet."
  on_panel "mkdir -p $R && touch $HOLD && sync"
  on_panel '/etc/init.d/S90nspanel-app stop >/dev/null 2>&1; true'
  local n users tar_md5
  for n in 1 2 3 4 5 6 7 8 9 10; do app_stopped && break; sleep 1; done
  app_stopped || die "the app does not stop (a restart brings everything back)"
  on_panel '/etc/init.d/S51panelos-ui stop >/dev/null 2>&1; ! mountpoint -q /opt/panelos-ui' ||
    die "the UI bundle stays mounted (a restart brings everything back)"
  users=$(on_panel 'fuser -m /mnt/data 2>/dev/null
    for f in /sys/block/loop*/loop/backing_file; do
      [ -f "$f" ] && case "$(cat "$f")" in /mnt/data/*) echo "$f" ;; esac
    done
    awk '"'"'$2 ~ "^/mnt/data/" { print $2 }'"'"' /proc/mounts; true' | tr -s ' \n' ' ')
  [ -z "${users// /}" ] || die "/mnt/data is still in use: $users (a restart brings everything back)"
  on_panel 'mount -o remount,ro /mnt/data' && data_ro || die "/mnt/data does not become read-only (a restart brings everything back)"
  echo "app stopped, /mnt/data read-only"
  AFTER="the partition table is unchanged; a restart brings the panel back as before"
  # A copy of the data on the PC (a new file each time): the file system no longer changes, so two passes give
  # the same tar; the first one only counts its md5 on the panel.
  local tarf
  tarf="data-$(date +%Y%m%d-%H%M%S).tar"
  tar_md5=$(on_panel "rm -f $R/tar.failed; { tar -C /mnt/data -cf - . || touch $R/tar.failed; } | md5sum" | cut -d' ' -f1)
  on_panel "[ ! -e $R/tar.failed ]" || die "tar on the panel failed"
  on_panel 'tar -C /mnt/data -cf - .' > "$W/$tarf.part" || die "tar on the panel failed while copying"
  tar -tf "$W/$tarf.part" > /dev/null || die "the tar copy on the PC is not complete"
  [ "$(md5f "$W/$tarf.part")" = "$tar_md5" ] || die "$tarf: md5 differs from the panel's"
  mv "$W/$tarf.part" "$W/$tarf"
  chmod 400 "$W/$tarf"
  echo "  $tarf: $(stat -c %s "$W/$tarf") bytes, md5 $tar_md5"
  send_script
  send "$T/plan.env" plan.env
  send "$T/old-head.bin" old-head.bin
  run_on_panel prepare 3600 || die "prepare did not finish"
  { echo "boot_id=$(boot_id)"; date '+prepared=%Y-%m-%d %H:%M:%S'; } > "$W/prepared"
  echo "prepared. Next: tools/repartition.sh $HOST switch $BK"
}

# The places prepare filled, read back (read-only).
check_prepared() {
  local k s b sb
  k=$(on_panel "$(rd "$NEW_KEYPART_START" "$NEW_KEYPART_SECTORS") | md5sum; md5sum < $KEYPART_DEV" | cut -d' ' -f1 | uniq | wc -l)
  s=$(on_panel "$(rd "$NEW_STSN_START" "$NEW_STSN_SECTORS") | md5sum; md5sum < $STSN_DEV" | cut -d' ' -f1 | uniq | wc -l)
  b=$(on_panel "$(rd "$NEW_BOOT_START" $((BOOT_IMAGE_LEN / 512))) | md5sum" | cut -d' ' -f1)
  on_panel "$(rd $((NEW_USERDATA_START + 2)) 2)" > "$T/sb.bin"
  sb=$(python3 -c '
import struct, sys
d = open(sys.argv[1], "rb").read()
lo, = struct.unpack_from("<I", d, 4)
hi, = struct.unpack_from("<I", d, 0x150)
magic, = struct.unpack_from("<H", d, 0x38)
print(magic == 0xEF53, d[0x78:0x88].rstrip(b"\0").decode("ascii", "replace"), lo | hi << 32)' "$T/sb.bin")
  if [ "$k$s" = 11 ] && [ "$b" = "$BOOT_IMAGE_MD5" ] && [ "$sb" = "True panelos-data $PREP_DATA_BLOCKS" ]; then
    echo "  the places prepare filled: checked"
    return
  fi
  need "the keypart/STSN copies are not in place: run prepare again" [ "$k$s" = 11 ]
  need "the boot image copy is not in place: run prepare again" [ "$b" = "$BOOT_IMAGE_MD5" ]
  need "the new data file system is not in place ($sb): run prepare again" [ "$sb" = "True panelos-data $PREP_DATA_BLOCKS" ]
}

step_switch() {
  read_table
  local state finish_only=""
  state=$(table_state)
  case "$state" in
  stock | half) ;;
  panelos) die "the PanelOS table is already on the eMMC: next reboot or verify" ;;
  *) die "this table is neither the stock table nor the PanelOS table" ;;
  esac
  old_head
  load_plan "$T/old-head.bin"
  # the new table, from the saved stock table
  gpt make "$T/old-head.bin" "$T/new-head.bin" "$T/new-tail.bin" >/dev/null || die "the GPT tool cannot make the new table"
  if [ "$state" = half ]; then
    echo "  now: $(copies)"
    # the copy that holds a PanelOS table must be exactly the one made from this panel's saved table
    if gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos --copy backup >/dev/null; then
      cmp -s "$T/tail.bin" "$T/new-tail.bin" || die "the backup GPT is a PanelOS table, but not the one made from $W/gpt-head.bin"
    else
      cmp -s "$T/head.bin" "$T/new-head.bin" || die "the primary GPT is a PanelOS table, but not the one made from $W/gpt-head.bin"
    fi
  fi
  if [ "$state" = half ] && same_rows "$T/new-head.bin"; then
    # A power cut during an earlier switch: the panel started with the new table (from the backup GPT, or from
    # a primary the idbloader rewrote), with the prepared partitions. Only the rest of the table is left to write.
    finish_only=1
    echo "the panel already runs with the new table: only the rest of the table is left to write"
  else
    need "the running kernel no longer uses the stock table" same_rows "$T/old-head.bin"
    need "run prepare first (in this start of the panel)" prepared_this_boot
    need "the app runs: run prepare again" app_stopped
    need "/mnt/data is not read-only: run prepare again" data_ro
    need "$HOLD is missing: run prepare again" hold_set
    old_devices
    BOOT_IMAGE_LEN=$(image_len "${BOOT_DEV#/dev/}")
    BOOT_IMAGE_MD5=$(image_md5 "${BOOT_DEV#/dev/}" "$BOOT_IMAGE_LEN")
    check_prepared
  fi
  # the new table checked by the GPT tool (and sfdisk/sgdisk when installed)
  gpt verify "$T/new-head.bin" "$T/new-tail.bin" --expect panelos >/dev/null || die "the new table does not verify"
  if command -v sfdisk >/dev/null && command -v sgdisk >/dev/null; then
    truncate -s $((DISK_SECTORS * 512)) "$T/disk.img"
    dd if="$T/new-head.bin" of="$T/disk.img" conv=notrunc status=none
    dd if="$T/new-tail.bin" of="$T/disk.img" bs=512 seek="$TAIL" conv=notrunc status=none
    has "$(sfdisk -V "$T/disk.img" 2>&1 || true)" "No errors detected" &&
      has "$(sgdisk -v "$T/disk.img" 2>&1 || true)" "No problems found" ||
      die "sfdisk or sgdisk finds a problem in the new table"
    rm -f "$T/disk.img"
    echo "  the new table: checked by the GPT tool, sfdisk and sgdisk"
  else
    echo "  the new table: checked by the GPT tool (sfdisk/sgdisk not installed)"
  fi
  if [ -z "$DRY" ]; then
    keep_file "$T/new-head.bin" new-head.bin
    keep_file "$T/new-tail.bin" new-tail.bin
    # for the USB rescue (docs/devices/nspanel-pro-86/restore.md): the old table's sectors as rkdeveloptool writes them
    tail -c +513 "$T/old-head.bin" > "$T/rescue-lba1-33.bin"
    keep_file "$T/rescue-lba1-33.bin" rescue-lba1-33.bin
    keep_file "$W/gpt-tail.bin" rescue-tail33.bin
  fi
  write_plan_env <<EOF
NEW_HEAD_MD5=$(md5f "$T/new-head.bin")
NEW_TAIL_MD5=$(md5f "$T/new-tail.bin")
EOF
  cat <<EOF

switch writes, in this order, each with fsync and read back before the next (a part that already holds the
new content is not written again):
  1. LBA $TAIL..$((DISK_SECTORS - 1)): the backup GPT (new-tail.bin, md5 $(md5f "$T/new-tail.bin"))
  2. LBA 2..33: the primary entries
  3. LBA 1: the primary header (new-head.bin, md5 $(md5f "$T/new-head.bin"); LBA 0 stays as it is)
At every moment a valid table is on the eMMC: until step 3 the old primary or the new backup.
If the panel does not come back after the restart, the USB rescue (the panel opened) writes the old table back:
  rkdeveloptool wl 1 $W/rescue-lba1-33.bin
  rkdeveloptool wl $TAIL $W/rescue-tail33.bin
EOF
  if [ -n "$DRY" ]; then
    echo "DRY_RUN: the plan the panel would get:"
    sed 's/^/  /' "$T/plan.env"
    echo "DRY_RUN: nothing written"
    return
  fi
  confirm "This writes the new partition table. Nothing restarts; the reboot step comes after."
  send_script
  send "$T/plan.env" plan.env
  send "$T/old-head.bin" old-head.bin
  send "$T/new-head.bin" new-head.bin
  send "$T/new-tail.bin" new-tail.bin
  if ! run_on_panel switch 300; then
    echo "DO NOT RESTART THE PANEL before this is understood. The switch step run again goes on from where it stopped."
    exit 1
  fi
  # a third check, from the PC: what is on the eMMC now
  read_table
  cmp -s "$T/head.bin" "$W/new-head.bin" && cmp -s "$T/tail.bin" "$W/new-tail.bin" &&
    gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos >/dev/null ||
    { echo "DO NOT RESTART THE PANEL: the table read back over SSH is not the new one"; exit 1; }
  if [ -n "$finish_only" ]; then
    echo "the primary GPT is written; both copies checked. Next: tools/repartition.sh $HOST verify $BK"
  else
    echo "the new table is on the eMMC, both copies checked. Next: tools/repartition.sh $HOST reboot $BK"
  fi
}

# The panel's /tmp is RAM: its logs go to the PC before a restart. By name only, never every file in /tmp
# (the app keeps a FIFO there, and reading one blocks), and only regular files ([ -f ] reads no data).
save_logs() {
  local d f name names
  d="$W/logs-$(date +%Y%m%d-%H%M%S)"
  names="/tmp/messages.0 /tmp/messages $R/prepare.log $R/switch.log $R/e2fsck.log"
  for name in ${SAVE_TMP_FILES:-}; do
    [[ "$name" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || die "SAVE_TMP_FILES: $name is not a plain file name"
    names="$names /tmp/$name"
  done
  mkdir -p "$d"
  for f in $names; do
    if on_panel "[ -f $f ]"; then
      on_panel "cat $f" > "$d/$(basename "$f")" || die "cannot save $f from the panel; the panel was not restarted"
      echo "  saved $f ($(stat -c %s "$d/$(basename "$f")") bytes)"
    fi
  done
  echo "logs saved in $d (private, like the rest of $W)"
}

step_reboot() {
  read_table
  [ "$(table_state)" = panelos ] || die "the new table is not on the eMMC: run the switch step"
  if same_rows "$T/head.bin"; then
    echo "the panel already runs with the new table"
    step_verify
    return
  fi
  old_head
  same_rows "$T/old-head.bin" || die "the running kernel uses neither the old nor the new table"
  if [ -n "$DRY" ]; then
    echo "DRY_RUN: would save the logs and restart the panel"
    return
  fi
  save_logs
  confirm "The panel restarts. The default boot starts PanelOS from the recovery partition, which did not move. If it does not come back within 5 minutes, power it off and on once."
  local old new
  old=$(boot_id)
  on_panel 'setsid sh -c "sleep 1; reboot" </dev/null >/dev/null 2>&1 &'
  echo "restarting..."
  sleep 15
  for _ in $(seq 1 57); do
    if new=$(boot_id 2>/dev/null) && [ -n "$new" ] && [ "$new" != "$old" ]; then
      echo "PanelOS is back"
      step_verify
      return
    fi
    sleep 5
  done
  echo "the panel did not come back within 5 minutes: power it off and on once."
  echo "If it still does not start: docs/devices/nspanel-pro-86/restore.md, case C (the panel has to be opened), with the rescue files in $W."
  exit 1
}

fs_blocks() { # "blocks block_size" of the data file system
  on_panel "dumpe2fs -h /dev/$1 2>/dev/null | sed -n 's/^Block count: *//p; s/^Block size: *//p'" | tr '\n' ' '
}

step_verify() {
  read_table
  [ "$(table_state)" = panelos ] || die "the PanelOS table is not on the eMMC"
  same_rows "$T/head.bin" || die "the panel still runs with the old table: run the reboot step"
  gpt verify "$T/head.bin" "$T/tail.bin" --expect panelos | sed 's/^/  /'
  PROBLEMS=0
  local data cache blocks bsize psize
  data=$(part userdata)
  cache=$(part cache)
  if bootmode_open; then pass "default boot: PanelOS"; else problem "the default boot is not PanelOS"; fi
  on_panel "grep -q '^/dev/$cache /mnt/persist ' /proc/mounts" && pass "/mnt/persist on /dev/$cache (cache)" ||
    problem "/mnt/persist is not mounted from the cache partition"
  on_panel "grep -q '^/dev/$data /mnt/data ext4 rw' /proc/mounts && blkid /dev/$data | grep -q 'LABEL=\"panelos-data\"'" &&
    pass "/mnt/data on /dev/$data (userdata), read-write, label panelos-data" || problem "/mnt/data is not mounted from the new data partition"
  if app_stopped; then problem "the app is not running"; else pass "the app runs"; fi
  read -r blocks bsize <<<"$(fs_blocks "$data")"
  psize=$(( $(on_panel "cat /sys/class/block/$data/size") * 512 ))
  echo "  data: file system $((blocks * bsize / 1048576)) MiB, partition $((psize / 1048576)) MiB"
  if hold_set; then echo "  growing waits for the grow step"; fi
  [ "$PROBLEMS" = 0 ] || { echo "$PROBLEMS problem(s)"; exit 1; }
  echo "verified."
}

step_grow() {
  step_verify
  local data blocks bsize psize st="" n
  data=$(part userdata)
  read -r blocks bsize <<<"$(fs_blocks "$data")"
  psize=$(( $(on_panel "cat /sys/class/block/$data/size") * 512 ))
  if [ $((psize - blocks * bsize)) -lt $((128 * 1048576)) ]; then
    echo "the data file system already fills its partition"
    [ -n "$DRY" ] || on_panel "rm -f $HOLD"
    return
  fi
  echo
  echo "grow: resize2fs /dev/$data while it is mounted, from $((blocks * bsize / 1048576)) MiB to about $((psize / 1048576)) MiB."
  echo "It writes over the old Android area, the old copy of /mnt/data included: the old table then comes"
  echo "back only together with the data from $W/data-*.tar."
  if [ -n "$DRY" ]; then
    echo "DRY_RUN: nothing written"
    return
  fi
  confirm "This grows the data file system."
  on_panel "mkdir -p $R && rm -f $R/grow.status $HOLD && setsid sh -c 'resize2fs /dev/$data > $R/grow.log 2>&1; echo \$? > $R/grow.status' </dev/null >/dev/null 2>&1 &"
  for n in $(seq 1 120); do
    sleep 5
    st=$(on_panel "cat $R/grow.status 2>/dev/null" 2>/dev/null || true)
    [ -n "$st" ] && break
  done
  on_panel "cat $R/grow.log" | sed 's/^/  panel: /' || true
  [ "$st" = 0 ] || die "resize2fs did not finish (status: ${st:-none}); the data is still there, see the log"
  on_panel 'df -h /mnt/data | tail -1'
  echo "done: the data partition is grown. The boot partition is 64 MiB now: tools/remove_android.sh $HOST copy"
}

"step_$STEP"
