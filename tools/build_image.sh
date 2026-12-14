#!/usr/bin/env bash
# Build the full development image for the recovery slot:
# mainline kernel (kernel/) + Buildroot root filesystem (buildroot/) as initramfs.
# Runs in WSL/Linux as root. Output: $OUT/recovery-dev.img (+ md5), also copied
# to /tmp/nspanel_out (another model's to /tmp/nspanel_out-<model>).
#
# Environment (defaults):
#   REPO   this repository               KSRC  mainline kernel source tree
#   BRSRC  Buildroot source tree         OUT   output directory
#   JOBS   parallel jobs                 NSPANEL_SSH_PUBKEY_FILE  key for root SSH login
#   MODEL  the panel model (docs/devices/): nspanel-pro-86 (default) or nspanel-pro-120.
#          It picks the device tree, the kernel patches (kernel/patches/<model>/) and
#          the model's config fragment (kernel/configs/<model>.config). Every model but
#          the first has its own kernel tree and output folder: KSRC
#          /root/nspanel/src/linux-<model> (KERNEL_DIR=linux-<model> tools/fetch_sources.sh),
#          OUT and the copy in /tmp with the suffix -<model>
#   STOCK_RESOURCE  the stock resource partition from a backup of a panel of this model
#                   (nspanel-pro-86 default: the first /root/nspanel-backups/*/resource.img)
#   KERNEL_PACK     lz4 (nspanel-pro-86 default: packed kernel, the chain loader unpacks
#                   it; keeps the image small for the boot partition) or none
#                   (nspanel-pro-120 default: its U-Boot loads the kernel slot at 0x280000,
#                   inside the area the loader unpacks to)
#   PANELOS_VERSION the version (default: app/Cargo.toml's); it goes into the image
#                   header's name field and /etc/panelos-version
#   PANELOS_BUILDER_KEY  a public key (PEM, tools/panelos_package.py keygen) the image
#                   trusts for updates besides tools/keys/*.pem: a self-built system's
#                   own packages (source B in Home Assistant). Never the private key.
#   RELEASE=1       the release image: no SSH key, no SSH server, the app without its
#                   development aids, the kernel without its debugging aids
#                   (docs/security.md); its own output folders (default
#                   /root/nspanel/br-out-release, /root/nspanel/out-release)
#   PARTS_ONLY=1    only what an update package is made of (kernel.bin, ramdisk.cpio.xz,
#                   cmdline.txt): no stock resource partition needed, no boot image
#                   (the GitHub Actions build; each panel adds its own second stage)
#   PACKAGE=1       also the update package (tools/panelos_package.py, not signed) in
#                   $OUT/package, with UI_BUNDLE and WEB_BUNDLE (defaults: $OUT/panelos-ui.squashfs,
#                   /root/nspanel/br-web/images/rootfs.squashfs)
set -euo pipefail

# WSL appends the Windows PATH (with spaces), which Buildroot refuses.
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

REPO="${REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
MODEL="${MODEL:-nspanel-pro-86}"
# Per model: device tree, the suffix of its own folders (the first model keeps the
# folders it always had), kernel packing, and the drivers its config must build in.
case "$MODEL" in
  nspanel-pro-86) DTB_NAME=px30-sonoff-nspanel-pro-86; SUFFIX=""; PACK_DEFAULT=lz4
    MODEL_OPTIONS="DRM_PANEL_SITRONIX_ST7701 TOUCHSCREEN_HYNITRON_CSTXXX" ;;
  nspanel-pro-120) DTB_NAME=rk3326-sonoff-nspanel-pro-120; SUFFIX=-nspanel-pro-120; PACK_DEFAULT=none
    MODEL_OPTIONS="DRM_PANEL_JADARD_JD9365DA_H3 TOUCHSCREEN_CHIPSEMI_CHSC5X" ;;
  *) echo "ERROR: MODEL=$MODEL is not a panel model (nspanel-pro-86, nspanel-pro-120)"; exit 1 ;;
esac
KSRC="${KSRC:-/root/nspanel/src/linux$SUFFIX}"
BRSRC="${BRSRC:-/root/nspanel/src/buildroot}"
RELEASE="${RELEASE:-0}"
if [ "$RELEASE" = 1 ]; then
  KIND=release
  OUT="${OUT:-/root/nspanel/out-release$SUFFIX}"
  BROUT="${BROUT:-/root/nspanel/br-out-release}"
  APP_WORK="${APP_WORK:-/root/nspanel/app-build-release}"
  # nobody's key in a release image
  unset NSPANEL_SSH_PUBKEY_FILE
  export PANELOS_RELEASE=1
else
  KIND=development
  OUT="${OUT:-/root/nspanel/out$SUFFIX}"
  BROUT="${BROUT:-/root/nspanel/br-out}"
  APP_WORK="${APP_WORK:-/root/nspanel/app-build}"
  export NSPANEL_SSH_PUBKEY_FILE="${NSPANEL_SSH_PUBKEY_FILE:-/root/.ssh/nspanel_dev.pub}"
  export PANELOS_RELEASE=0
fi
BREXT="${BREXT:-/root/nspanel/br2-external}"
JOBS="${JOBS:-$(nproc)}"
# The release build takes things out of the root file system (post-build.sh), which Buildroot would not put
# back: a Buildroot output folder serves one kind of image only.
if [ -f "$BROUT/.panelos-image-kind" ] && [ "$(cat "$BROUT/.panelos-image-kind")" != "$KIND" ]; then
  echo "ERROR: $BROUT was used for a $(cat "$BROUT/.panelos-image-kind") image; use another BROUT for a $KIND image"
  exit 1
fi
VERSION="${PANELOS_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/app/Cargo.toml" | head -1 | tr -d '\r')}"
# the header's name field holds 16 bytes; the updater reads versions as major.minor.patch[-pre]
if ! [[ "$VERSION" =~ ^[0-9]{1,9}\.[0-9]{1,9}\.[0-9]{1,9}([-+][0-9A-Za-z.+-]*)?$ ]] || [ "${#VERSION}" -gt 16 ]; then
  echo "ERROR: version '$VERSION' is not major.minor.patch[-pre] of at most 16 characters"
  exit 1
fi
if [ -n "${PANELOS_BUILDER_KEY:-}" ] && ! grep -q "BEGIN PUBLIC KEY" "$PANELOS_BUILDER_KEY" 2>/dev/null; then
  echo "ERROR: PANELOS_BUILDER_KEY=$PANELOS_BUILDER_KEY is not a public key (PEM); never give the private key"
  exit 1
fi
echo "== PanelOS $VERSION, $KIND image, model $MODEL"
# Backlight from the bootloader logo on (the boot animation and S20backlight
# use the same value).
BOOT_BRIGHTNESS=180
KERNEL_PACK="${KERNEL_PACK:-$PACK_DEFAULT}"

PARTS_ONLY="${PARTS_ONLY:-0}"
STOCK_RESOURCE="${STOCK_RESOURCE:-$([ "$MODEL" = nspanel-pro-86 ] && ls /root/nspanel-backups/*/resource.img 2>/dev/null | head -1 || true)}"
if [ "$PARTS_ONLY" = 1 ]; then
  echo "== the parts of an update package only (no boot image, no stock resource partition)"
elif [ -z "$STOCK_RESOURCE" ] || [ ! -f "$STOCK_RESOURCE" ]; then
  echo "ERROR: no stock resource partition found. Back up a panel first (install guide,"
  echo "step 6) or set STOCK_RESOURCE=/path/to/resource.img. The stock U-Boot needs its own"
  echo "device tree from it: for the boot logo and for loading the image in about 2 s."
  exit 1
fi
[ "$PARTS_ONLY" = 1 ] || echo "== stock resource partition: $STOCK_RESOURCE"

mkdir -p "$OUT" "$BROUT"

if [ "$RELEASE" != 1 ] && [ ! -f "$NSPANEL_SSH_PUBKEY_FILE" ]; then
  echo "== generating a development SSH key (outside the repo)"
  mkdir -p "$(dirname "$NSPANEL_SSH_PUBKEY_FILE")"
  ssh-keygen -q -t ed25519 -N "" -C nspanel-dev -f "${NSPANEL_SSH_PUBKEY_FILE%.pub}"
fi

########## kernel ##########
(
  export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu-
  cd "$KSRC"
  echo "== kernel: patches"
  for p in "$REPO/kernel/patches/$MODEL"/*.patch; do
    if git apply --check -R "$p" 2>/dev/null; then
      echo "already applied: $(basename "$p")"
    else
      git apply "$p"
      echo "applied: $(basename "$p")"
    fi
  done
  cp "$REPO/kernel/dts/$DTB_NAME.dts" arch/arm64/boot/dts/rockchip/
  grep -q "$DTB_NAME.dtb" arch/arm64/boot/dts/rockchip/Makefile ||
    echo "dtb-\$(CONFIG_ARCH_ROCKCHIP) += $DTB_NAME.dtb" >> arch/arm64/boot/dts/rockchip/Makefile
  echo "== kernel: config"
  make defconfig >/dev/null
  cp "$REPO/kernel/configs/panelos.config" "$OUT/panelos.config"  # merge_config.sh cannot handle spaces
  cp "$REPO/kernel/configs/$MODEL.config" "$OUT/model.config"
  fragments=("$OUT/panelos.config" "$OUT/model.config")
  if [ "$RELEASE" = 1 ]; then
    cp "$REPO/kernel/configs/release.config" "$OUT/release.config"
    fragments+=("$OUT/release.config")
  fi
  scripts/kconfig/merge_config.sh -m .config "${fragments[@]}" >/dev/null
  make olddefconfig >/dev/null
  missing=0
  for o in DRM_ROCKCHIP ROCKCHIP_VOP ROCKCHIP_DW_MIPI_DSI PHY_ROCKCHIP_INNO_DSIDPHY \
           DRM_FBDEV_EMULATION FRAMEBUFFER_CONSOLE BACKLIGHT_PWM \
           PWM_ROCKCHIP I2C_RK3X MFD_RK8XX_I2C REGULATOR_RK808 MMC_DW_ROCKCHIP PSTORE_RAM \
           PSTORE_CONSOLE ROCKCHIP_THERMAL SYSCON_REBOOT_MODE BLK_DEV_INITRD \
           CFG80211 MAC80211 RTW88_8723DS PWRSEQ_SIMPLE RESET_GPIO EXT4_FS \
           INPUT_EVDEV I2C_CHARDEV IIO STK3310 \
           SND SND_SOC SND_SOC_ROCKCHIP_I2S SND_SOC_RK817 SND_SIMPLE_CARD \
           SND_SOC_ROCKCHIP_PDM SND_SOC_DMIC DW_WATCHDOG WATCHDOG_HANDLE_BOOT_ENABLED \
           DRM_PANFROST PM_DEVFREQ SQUASHFS SQUASHFS_ZSTD BLK_DEV_LOOP RD_XZ $MODEL_OPTIONS; do
    grep -q "^CONFIG_$o=y" .config || { echo "NOT BUILT IN: CONFIG_$o"; missing=1; }
  done
  [ "$missing" -eq 0 ] || exit 1
  if [ "$RELEASE" = 1 ]; then
    for o in DEVMEM DEBUG_FS MAGIC_SYSRQ; do
      grep -q "^CONFIG_$o=y" .config && { echo "STILL BUILT IN (release): CONFIG_$o"; exit 1; }
    done
  fi
  echo "== kernel: build"
  make -j"$JOBS" Image "rockchip/$DTB_NAME.dtb" 2>&1 | grep -E "error|Error" || true
  ls -la arch/arm64/boot/Image "arch/arm64/boot/dts/rockchip/$DTB_NAME.dtb"
  # The stock U-Boot gets the stock device tree and the boot logo (resource
  # image in the boot image's second stage); the chain loader in front of the
  # kernel hands the kernel its own device tree (tools/chainload).
  if [ "$PARTS_ONLY" != 1 ]; then
    bash "$REPO/tools/make_uboot_dtb.sh" "$STOCK_RESOURCE" scripts/dtc/dtc "$BOOT_BRIGHTNESS" "$OUT/uboot.dtb"
    python3 "$REPO/tools/pack_rk_resource.py" "$OUT/resource.img" \
      "rk-kernel.dtb=$OUT/uboot.dtb" "logo.bmp=$REPO/assets/bootlogo.bmp"
  fi
  bash "$REPO/tools/chainload/build.sh" "$KSRC" "$OUT/chain.bin"
  # Packed (LZ4) by default: about 1 s to unpack (caches on), but the stock
  # U-Boot loads the 10 MB smaller image that much faster; same boot time.
  pack=""
  [ "$KERNEL_PACK" = lz4 ] && pack=--lz4
  python3 "$REPO/tools/arm64_chain_pack.py" "$OUT/chain.bin" "arch/arm64/boot/dts/rockchip/$DTB_NAME.dtb" \
    arch/arm64/boot/Image "$OUT/kernel.bin" $pack
)

########## root filesystem ##########
echo "== rootfs: Buildroot"
rm -rf "$BREXT"
cp -r "$REPO/buildroot" "$BREXT"
# Windows line ends out of the text files only (grep -I skips binaries): the
# same step on every file removed the 0D of each 0D 0A pair in splash.bin and
# broke the boot animation.
find "$BREXT" -type f -exec grep -Il . {} + | while IFS= read -r f; do sed -i 's/\r$//' "$f"; done
find "$BREXT" -type f -exec chmod 644 {} +
chmod 755 "$BREXT/board/nspanel/post-build.sh" "$BREXT"/board/nspanel/rootfs_overlay/etc/init.d/* \
  "$BREXT"/board/nspanel/rootfs_overlay/usr/sbin/*
# The version (S50/S51 mount the bundle set of the running version, the updater compares it) and the keys the
# updater trusts: the project's release keys (tools/keys) and the builder's own public key.
printf '%s\n' "$VERSION" > "$BREXT/board/nspanel/rootfs_overlay/etc/panelos-version"
KEYS="$BREXT/board/nspanel/rootfs_overlay/etc/panelos/keys"
mkdir -p "$KEYS"
for k in "$REPO"/tools/keys/*.pem; do
  if [ -f "$k" ]; then install -m 644 "$k" "$KEYS/"; fi
done
if [ -n "${PANELOS_BUILDER_KEY:-}" ]; then install -m 644 "$PANELOS_BUILDER_KEY" "$KEYS/builder.pem"; fi
echo "== trusted update keys: $(cd "$KEYS" && ls *.pem 2>/dev/null | tr '\n' ' ')"
# Buildroot never removes old overlay files from the target: a key dropped here must not stay trusted.
rm -rf "$BROUT/target/etc/panelos/keys"
# Small helper tools (board/nspanel/src/*.c), compiled static into the overlay
mkdir -p "$BREXT/board/nspanel/rootfs_overlay/usr/sbin"
for c in "$BREXT"/board/nspanel/src/*.c; do
  bin="$BREXT/board/nspanel/rootfs_overlay/usr/sbin/$(basename "$c" .c)"
  aarch64-linux-gnu-gcc -static -Os -Wall -o "$bin" "$c" -lm
  aarch64-linux-gnu-strip "$bin"
  chmod 755 "$bin"
done
make -C "$BRSRC" O="$BROUT" BR2_EXTERNAL="$BREXT" panelos_defconfig >/dev/null
# Buildroot does not rebuild a package when its options change: an older
# output directory still has wpa_supplicant without syslog support.
if grep -qs '^#CONFIG_DEBUG_SYSLOG=y' "$BROUT"/build/wpa_supplicant-*/wpa_supplicant/.config; then
  make -C "$BRSRC" O="$BROUT" BR2_EXTERNAL="$BREXT" wpa_supplicant-dirclean >/dev/null
fi
# The same for e2fsprogs: an older output directory has no resize2fs (the data file system grows at boot).
if [ ! -e "$BROUT"/build/e2fsprogs-*/resize/resize2fs ] && ls -d "$BROUT"/build/e2fsprogs-* >/dev/null 2>&1; then
  make -C "$BRSRC" O="$BROUT" BR2_EXTERNAL="$BREXT" e2fsprogs-dirclean >/dev/null
fi
# Panel app (Rust, app/): needs Buildroot's host Rust and the target
# libraries it links (ALSA, fontconfig, TensorFlow Lite, WebRTC audio
# processing) first; the binary then goes into the overlay.
echo "== panel app"
make -C "$BRSRC" O="$BROUT" -j"$JOBS" host-rustc alsa-lib fontconfig tensorflow-lite webrtc-audio-processing 2>&1 | tail -2
BROUT="$BROUT" WORK="$APP_WORK" RELEASE="$RELEASE" bash "$REPO/tools/build_app.sh" 2>&1 | tail -2
install -D -m 755 "$APP_WORK/target/aarch64-unknown-linux-gnu/release/nspanel-app" \
  "$BREXT/board/nspanel/rootfs_overlay/usr/bin/nspanel-app"
# Wake word models (microWakeWord), cached outside the repo, not committed.
# The public models of ESPHome voice satellites, all under a licence
# (esphome/micro-wake-word-models and OHF-Voice/micro-wake-word: Apache-2.0).
# "stop" is internal (stops an answer or a ringing timer), not offered as a
# wake word. Models without a stated licence are not shipped.
WW_CACHE="${WW_CACHE:-/root/nspanel/wakeword-cache}"
# A fixed commit of the model repository; every file is checked against
# tools/wakewords.sha256.
WW_ESPHOME=https://raw.githubusercontent.com/esphome/micro-wake-word-models/40ff33f57f8fc6ad71a75ef085abbf742495b225/models/v2
WW_OHF=https://github.com/OHF-Voice/micro-wake-word/releases/download
WW_DIR="$BREXT/board/nspanel/rootfs_overlay/usr/share/nspanel/wakewords"
mkdir -p "$WW_DIR"
# Buildroot never removes old overlay files from the target: start the
# model folder afresh, so a model dropped from this list is gone.
rm -rf "$BROUT/target/usr/share/nspanel/wakewords"
for entry in   "okay_nabu $WW_OHF/okay_nabu_20241226.3"   "stop $WW_OHF/stop"   "hey_jarvis $WW_ESPHOME"   "hey_mycroft $WW_ESPHOME"   "alexa $WW_ESPHOME"   "hey_home_assistant $WW_ESPHOME/experiments"   "okay_computer $WW_ESPHOME/experiments"   "choo_choo_homie $WW_ESPHOME/experiments"   "hey_peppa_pig $WW_ESPHOME/experiments"; do
  set -- $entry
  m=$1; base=$2
  cache="$WW_CACHE/$(echo "$base" | md5sum | cut -c1-8)"
  mkdir -p "$cache"
  for ext in tflite json; do
    [ -s "$cache/$m.$ext" ] || curl -fsSL -o "$cache/$m.$ext" "$base/$m.$ext"
    sum=$(awk -v f="$m.$ext" '$2 == f {print $1}' "$REPO/tools/wakewords.sha256")
    if [ -z "$sum" ] || ! echo "$sum  $cache/$m.$ext" | sha256sum -c --quiet; then
      echo "wake word model $m.$ext: checksum missing or wrong (tools/wakewords.sha256)" >&2
      exit 1
    fi
    install -m 644 "$cache/$m.$ext" "$WW_DIR/"
  done
done
make -C "$BRSRC" O="$BROUT" -j"$JOBS" 2>&1 | tail -5
echo "$KIND" > "$BROUT/.panelos-image-kind"
ROOTFS="$BROUT/images/rootfs.cpio.xz"
ls -la "$ROOTFS"

########## boot image ##########
echo "== boot image"
# Kernel messages only on the serial console (and pstore), not on the display:
# the boot splash owns the screen; no blinking cursor on the empty console.
# gpt: the kernel also reads the backup partition table when the primary one is
# damaged (a power cut while tools/repartition.sh writes it); without it a
# damaged primary table leaves the kernel with no partitions at all, even with
# a valid backup.
CMDLINE="earlycon=uart8250,mmio32,0xff160000 console=ttyS2,1500000n8 vt.global_cursor_default=0 loglevel=7 panic=10 clk_ignore_unused pd_ignore_unused regulator_ignore_unused gpt rdinit=/init"
# panelos.id: the panel finds the partition it was started from by it (the slot whose header carries the id of
# /proc/cmdline); it is made from the kernel's and the ramdisk's SHA-256, so two different builds never share one.
BOOT_ID=$(python3 "$REPO/tools/panelos_package.py" id "$OUT/kernel.bin" "$ROOTFS")
# what an update package is made of (the second stage stays out: each panel takes its own)
cp "$ROOTFS" "$OUT/ramdisk.cpio.xz"
printf '%s\n' "$CMDLINE" > "$OUT/cmdline.txt"
if [ "$PARTS_ONLY" = 1 ]; then
  # the panel's own second stage (about 0.3 MB) comes on top
  parts=$(( $(stat -c %s "$OUT/kernel.bin") + $(stat -c %s "$OUT/ramdisk.cpio.xz") ))
  echo "kernel + ramdisk: $parts bytes; with a panel's second stage the image must fit 33554432 bytes (stock table) or 67108864 (PanelOS table)"
  [ "$parts" -le $((131072 * 512 - (1 << 20))) ] || { echo "ERROR: too big for the recovery partition"; exit 1; }
  echo "done: $OUT/kernel.bin $OUT/ramdisk.cpio.xz $OUT/cmdline.txt (PanelOS $VERSION, $KIND image, id $BOOT_ID)"
  exit 0
fi
python3 "$REPO/tools/mkbootimg_v0.py" --kernel "$OUT/kernel.bin" --ramdisk "$ROOTFS" \
  --second "$OUT/resource.img" --cmdline "$CMDLINE panelos.id=$BOOT_ID" --name "$VERSION" -o "$OUT/recovery-dev.img"
size=$(stat -c %s "$OUT/recovery-dev.img")
limit=$((131072 * 512))
echo "recovery-dev.img: $size bytes (recovery partition: $limit)"
[ "$size" -le "$limit" ] || { echo "ERROR: image does not fit the recovery partition"; exit 1; }
# Without the stock Android the boot partition holds a second copy (tools/remove_android.sh), and the A/B update
# keeps an image in each slot: those need an image that fits the boot partition. Its size depends on the panel's
# partition table, which a build cannot see: 32 MiB in the stock table, 64 MiB in the PanelOS table
# (tools/repartition.sh), so both are shown. tools/remove_android.sh reads the panel's own boot partition and
# refuses an image that does not fit; a bigger one still boots from recovery.
for table in "stock table:65536" "PanelOS table:131072"; do
  boot=$(( ${table##*:} * 512 ))
  if [ "$size" -le "$boot" ]; then
    echo "fits the boot partition of the ${table%%:*} ($boot): $((boot - size)) bytes left"
  else
    echo "WARNING: $((size - boot)) bytes too big for the boot partition of the ${table%%:*} ($boot): recovery only there"
  fi
done
(cd "$OUT" && md5sum recovery-dev.img > recovery-dev.img.md5 && cat recovery-dev.img.md5)
if [ "${PACKAGE:-0}" = 1 ]; then
  UI_BUNDLE="${UI_BUNDLE:-$OUT/panelos-ui.squashfs}"
  WEB_BUNDLE="${WEB_BUNDLE:-/root/nspanel/br-web/images/rootfs.squashfs}"
  echo "== update package (not signed)"
  python3 "$REPO/tools/panelos_package.py" build --out "$OUT/package" --version "$VERSION" \
    --kernel "$OUT/kernel.bin" --ramdisk "$OUT/ramdisk.cpio.xz" --ui "$UI_BUNDLE" --web "$WEB_BUNDLE" \
    --cmdline "$CMDLINE"
fi
mkdir -p "/tmp/nspanel_out$SUFFIX"
cp "$OUT/recovery-dev.img" "$OUT/recovery-dev.img.md5" "/tmp/nspanel_out$SUFFIX/"
chmod -R a+rX "/tmp/nspanel_out$SUFFIX"
echo "done: /tmp/nspanel_out$SUFFIX/recovery-dev.img (PanelOS $VERSION, $KIND image, model $MODEL)"
