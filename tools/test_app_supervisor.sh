#!/bin/sh
# Tests the app's supervisor (S90nspanel-app) and the test start's guard
# (S41testboot) with apps that keep stopping: fake apps in a stand-in root
# (NSPANEL_TEST_ROOT), and stand-ins for `reboot`, `nspanel-bootmode` and
# `logger` that only note their calls. Nothing of the PC is touched.
#
#   tools/test_app_supervisor.sh
#   BUSYBOX=/path/to/busybox tools/test_app_supervisor.sh   (the scripts under that busybox's sh)
#
# Cases (about a minute):
#   1. the GPU app stops at once, again and again: after three the image app runs; each end noted
#   2. the image app stops at once during an update's start with the stock Android kept: the guard
#      sets the boot command to Android and restarts at once, not after its 180 s
#   3. the same during an A/B test start: the guard restarts at once
#   4. an app that keeps running during that start: the guard waits for the health check as before
#   5. both apps stop at once: the GPU app gets another try after the image app's crash loop
#   6. the GPU app stops at once during an update's start with the stock Android kept, the image app runs:
#      the guard goes back at once all the same (the image app taking over is not a healthy start)

here=$(cd "$(dirname "$0")" && pwd)
init="$here/../buildroot/board/nspanel/rootfs_overlay/etc/init.d"
SH=${BUSYBOX:+$BUSYBOX }sh
tmp=$(mktemp -d)
failed=0
groups=""

cleanup() {
	for g in $groups; do kill -s KILL -- "-$g" 2>/dev/null; done
	rm -rf "$tmp"
}
trap cleanup EXIT INT TERM

fail() { echo "FAIL: $*"; failed=1; }
ok() { echo "ok: $*"; }

# A stand-in root for case $1 (R), its stand-in commands first on PATH.
root() {
	R="$tmp/$1"
	mkdir -p "$R/bin" "$R/usr/bin" "$R/var/run" "$R/tmp" "$R/mnt/persist/nspanel/update" "$R/dev" "$R/etc" \
		"$R/proc" "$R/sys/class/block/mmcblk0p6"
	: > "$R/dev/kmsg"
	: > "$R/calls"
	echo "open system" > "$R/bootmode"
	cat > "$R/bin/reboot" <<-EOF
		#!/bin/sh
		echo "reboot \$(cut -d. -f1 /proc/uptime)" >> "$R/calls"
	EOF
	cat > "$R/bin/nspanel-bootmode" <<-EOF
		#!/bin/sh
		case "\$1" in
		status) cat "$R/bootmode" ;;
		android) echo "android \$(cut -d. -f1 /proc/uptime)" >> "$R/calls"; echo "android" > "$R/bootmode" ;;
		open) echo "open system" > "$R/bootmode" ;;
		esac
	EOF
	cat > "$R/bin/logger" <<-EOF
		#!/bin/sh
		cat >> "$R/app.log"
	EOF
	chmod +x "$R/bin/"*
	# the stand-ins must be what the scripts find
	[ "$(PATH="$R/bin:$PATH" command -v reboot)" = "$R/bin/reboot" ] || { echo "the reboot stand-in is not first on PATH"; exit 1; }
}

# A fake app at $1: "crash" stops at once with status 101 (a panic), "run" keeps running.
app() {
	mkdir -p "$(dirname "$1")"
	case "$2" in
	crash) body='exit 101' ;;
	run) body='exec sleep 600' ;;
	esac
	printf '#!/bin/sh\necho "%s $(cut -d. -f1 /proc/uptime)" >> "%s/starts"\n%s\n' "$3" "$R" "$body" > "$1"
	chmod +x "$1"
}

gpu_app() {
	app "$R/opt/panelos-ui/bin/nspanel-app" "$1" gpu
	mkdir -p "$R/opt/panelos-web/usr/lib"
	: > "$R/opt/panelos-web/usr/lib/libgbm.so.1"
}

# An update's start of 0.1.1 from recovery (its note, its version, the recovery header with its id).
update_start() {
	echo '{"version":"0.1.1","from":"0.1.0","phase":"ready"}' > "$R/mnt/persist/nspanel/update/trying.json"
	echo "0.1.1" > "$R/etc/panelos-version"
	echo "console=ttyS2 panelos.id=fdb296f97bbfa87b" > "$R/proc/cmdline"
	echo "PARTNAME=recovery" > "$R/sys/class/block/mmcblk0p6/uevent"
	{ head -c 64 /dev/zero; printf 'console=ttyS2 panelos.id=fdb296f97bbfa87b'; head -c 2048 /dev/zero; } > "$R/dev/mmcblk0p6"
}

# Runs init script $1 with "start" in its own process group (killed at the end); from a copy without carriage
# returns (a checkout on Windows has them).
start() {
	tr -d '\r' < "$init/$1" > "$tmp/$1"
	NSPANEL_TEST_ROOT="$R" PATH="$R/bin:$PATH" setsid $SH "$tmp/$1" start > /dev/null 2>&1 &
	groups="$groups $!"
}

# Waits until file $1 has a line matching $2, at most $3 s.
wait_for() {
	i=0
	while [ $i -lt "$3" ]; do
		grep -q "$2" "$1" 2>/dev/null && return 0
		sleep 1
		i=$((i + 1))
	done
	return 1
}

lines() { grep -c "$2" "$1" 2>/dev/null; }

boot=$(cat /proc/sys/kernel/random/boot_id)

# 1 ------------------------------------------------------------------------
root gpu-loop
gpu_app crash
app "$R/usr/bin/nspanel-app" run image
start S90nspanel-app
if wait_for "$R/starts" '^image' 30; then
	[ "$(lines "$R/starts" '^gpu')" = 3 ] || fail "1: the GPU app started $(lines "$R/starts" '^gpu') times before the image app (3 expected)"
	[ -e "$R/tmp/nspanel-gpu-off" ] || fail "1: no /tmp/nspanel-gpu-off"
	[ "$(lines "$R/mnt/persist/nspanel/app-crashes" "^$boot [0-9]* gpu 101 [0-9]*\$")" = 3 ] || fail "1: app-crashes: $(cat "$R/mnt/persist/nspanel/app-crashes")"
	grep -q "using the image app until reboot" "$R/dev/kmsg" || fail "1: no kernel log line"
	[ -e "$R/tmp/nspanel-app-crashloop" ] || fail "1: the crash loop not marked"
	ok "1: the GPU app's crash loop: the image app runs ($(tr '\n' ' ' < "$R/starts"))"
else
	fail "1: the image app did not start: $(cat "$R/starts" "$R/dev/kmsg")"
fi

# 2 ------------------------------------------------------------------------
root android-kept
update_start
app "$R/usr/bin/nspanel-app" crash image
start S41testboot
start S90nspanel-app
t0=$(cut -d. -f1 /proc/uptime)
if wait_for "$R/calls" '^reboot' 40; then
	t=$(( $(sed -n 's/^reboot //p' "$R/calls") - t0 ))
	sed -n 1p "$R/calls" | grep -q '^android' || fail "2: the boot command was not set to Android before the restart: $(cat "$R/calls")"
	grep -q "keeps stopping, restarting into the boot partition now" "$R/dev/kmsg" || fail "2: no kernel log line of the guard"
	[ "$(lines "$R/starts" '^image')" = 3 ] || fail "2: the image app started $(lines "$R/starts" '^image') times (3 expected)"
	[ "$(lines "$R/mnt/persist/nspanel/app-crashes" "^$boot [0-9]* image 101 [0-9]*\$")" -ge 3 ] || fail "2: app-crashes: $(cat "$R/mnt/persist/nspanel/app-crashes")"
	[ "$t" -lt 30 ] || fail "2: the restart came $t s after the start"
	ok "2: Android kept, the image app's crash loop: Android set and restarted $t s after the start"
else
	fail "2: no restart within 40 s: $(cat "$R/calls" "$R/dev/kmsg")"
fi

# 3 ------------------------------------------------------------------------
root ab
update_start
echo "android" > "$R/bootmode"
app "$R/usr/bin/nspanel-app" crash image
start S41testboot
start S90nspanel-app
t0=$(cut -d. -f1 /proc/uptime)
if wait_for "$R/calls" '^reboot' 40; then
	t=$(( $(sed -n 's/^reboot //p' "$R/calls") - t0 ))
	grep -q '^android' "$R/calls" && fail "3: the boot command was touched: $(cat "$R/calls")"
	[ "$t" -lt 30 ] || fail "3: the restart came $t s after the start"
	ok "3: A/B test start, the image app's crash loop: restarted $t s after the start"
else
	fail "3: no restart within 40 s: $(cat "$R/calls" "$R/dev/kmsg")"
fi

# 4 ------------------------------------------------------------------------
root steady
update_start
app "$R/usr/bin/nspanel-app" run image
start S41testboot
start S90nspanel-app
sleep 3
rm "$R/mnt/persist/nspanel/update/trying.json"
if wait_for "$R/dev/kmsg" "0.1.1 passed its health check" 5; then
	sleep 2
	[ -s "$R/calls" ] && fail "4: $(cat "$R/calls")"
	[ -e "$R/mnt/persist/nspanel/app-crashes" ] && fail "4: crashes noted: $(cat "$R/mnt/persist/nspanel/app-crashes")"
	ok "4: an app that runs: the guard waited for the health check, no restart"
else
	fail "4: $(cat "$R/dev/kmsg")"
fi

# 5 ------------------------------------------------------------------------
root both
gpu_app crash
app "$R/usr/bin/nspanel-app" crash image
start S90nspanel-app
if wait_for "$R/dev/kmsg" "the GPU app gets another try" 40; then
	sleep 3
	order=$(cut -d' ' -f1 "$R/starts" | uniq -c | awk '{print $2 "x" $1}' | tr '\n' ' ')
	case "$order" in
	"gpux3 imagex3 gpux"*) ok "5: both apps stop: $order" ;;
	*) fail "5: order of starts: $order" ;;
	esac
	[ -e "$R/tmp/nspanel-app-crashloop" ] || fail "5: no /tmp/nspanel-app-crashloop"
else
	fail "5: $(cat "$R/starts" "$R/dev/kmsg")"
fi

# 6 ------------------------------------------------------------------------
root gpu-android-kept
update_start
gpu_app crash
app "$R/usr/bin/nspanel-app" run image
start S41testboot
start S90nspanel-app
t0=$(cut -d. -f1 /proc/uptime)
if wait_for "$R/calls" '^reboot' 40; then
	t=$(( $(sed -n 's/^reboot //p' "$R/calls") - t0 ))
	sed -n 1p "$R/calls" | grep -q '^android' || fail "6: the boot command was not set to Android before the restart: $(cat "$R/calls")"
	[ "$(lines "$R/starts" '^gpu')" = 3 ] || fail "6: the GPU app started $(lines "$R/starts" '^gpu') times (3 expected)"
	[ "$t" -lt 30 ] || fail "6: the restart came $t s after the start"
	ok "6: Android kept, the GPU app's crash loop (the image app running): Android set and restarted $t s after the start"
else
	fail "6: no restart within 40 s: $(cat "$R/calls" "$R/dev/kmsg")"
fi

[ $failed = 0 ] && echo "all cases passed"
exit $failed
