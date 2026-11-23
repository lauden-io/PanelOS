# Design decisions

| Decision | Reason |
|---|---|
| Replace the vendor firmware completely | Removes the software bloat; on the NSPanel Pro, Android 8.1 caps the WebView at Chromium 138 on every Sonoff firmware |
| Mainline Linux kernel from the start | Long-term maintainability, open GPU driver (Panfrost), no vendor kernel lock-in |
| Buildroot root filesystem | Small, fast boot, reproducible |
| Native Rust app with the Slint UI toolkit | Native pages drawn by the app, rendered directly on DRM/KMS; Home Assistant's own dashboard only in the optional web view; small and fast on a Cortex-A35 |
| Home Assistant WebSocket API for the pages and the PanelOS integration, ESPHome native API for the voice satellite | No broker; the voice satellite works with Home Assistant's built-in ESPHome integration, the display and its settings come with the PanelOS integration |
| Zigbee radio optional, router role at most | Not needed for the panel's main job |
| Keep the stock U-Boot (no mainline U-Boot for now) | Replacing it is the only step that can brick the panel, and the USB rescue mode depends on it; it keeps the install simple for everyone. With the chain loader below it shows the boot logo and takes about 2.5 s |
| The stock U-Boot gets the stock device tree, the kernel its own (chain loader in front of the kernel) | The stock U-Boot drives its own display and storage with the boot image's device tree: with the mainline one it showed no logo and took about 45 s, vendor nodes mixed into it made it hang. The stock device tree comes from each user's own backup, it is not redistributed |
| Kernel packed with LZ4 in the boot image, unpacked by the chain loader with caches on; the initramfs packed with xz | Every image has to fit the `boot` partition (needed for A/B: 32 MiB in the stock partition table, 64 MiB in the PanelOS table of 0.1.0); the packed kernel loads at the same boot time as the unpacked one; `tools/build_image.sh` warns when an image does not fit, and `tools/remove_android.sh` refuses to copy it |
| The PanelOS partition table (0.1.0, draft): `boot` 64 MiB, one data partition over the old Android area | Without the stock Android its partitions lie unused, and a full PanelOS image no longer fits the 32 MiB `boot` partition, while A/B needs the same image in both slots. Both boot stages find their partitions by name in the GPT, so the table can change while U-Boot and the idbloader stay untouched (see [Partition table](#partition-table-010-draft)) |
| The panel keeps trying for good when Home Assistant or the network is away | After a power cut Home Assistant or the router may take minutes or hours; the panel must come back by itself, without a restart |
| Hold the UI back until the clock and the first Home Assistant data are in | The first screen shows the right time and current states, not 1970 and empty tiles; the boot animation shows the wait |
| Features inspired by an open-source Flutter panel app, no code reused | Feature ideas only |
| Project licence AGPL-3.0-or-later | Slint is used under GPLv3 (its royalty-free licence excludes embedded systems); GPLv3 §13 permits combining it with AGPL-3.0 code |

## Kernel line

The current base is the latest stable kernel (7.3.x). There is no 7.x longterm kernel yet; by long-standing practice the last mainline release of a year becomes the next longterm kernel, so the 2026 one is expected to be 7.4 (a convention, not a promise). Plan: track the latest stable and move to the 2026 longterm kernel once it is announced (https://www.kernel.org/releases.json).

## Updates

- **One signed package per release** (`tools/panelos_package.py`): the kernel, the ramdisk, the UI bundle and the web bundle, a manifest with each part's size and SHA-256, and an Ed25519 signature over the manifest. The panel installs only packages signed by a key built into its own system (the release key, its offline backup, and in a self-built system the builder's key); see [security.md](security.md#updates). No second stage in a package: it holds each panel's own stock device tree, which may not be passed on, so the panel puts the new boot image together itself from the package's kernel and ramdisk and the second stage of the image it runs, byte for byte as the build does.
- **Built by GitHub Actions, signed by hand.** A workflow builds the release image's parts and the package without any key; the package is signed on my computer and attached to the GitHub release with its signature. Home Assistant takes it from there (source A), or from a package a user built and signed with their own key (source B).
- **Which partition runs.** Each image carries its version in the header's `name` field and an id of its kernel and ramdisk on its kernel command line (`panelos.id=`). The command line reaches `/proc/cmdline` through the stock U-Boot and the chain loader, so the slot whose header carries the running id is the one that was started. U-Boot itself says nothing about it.
- A/B, updated in the background, with test boot and automatic fallback. PanelOS runs from RAM, so the panel stays fully usable while an update is downloaded, written and checked; only the restart interrupts it. The two slots are the recovery partition and, once the stock Android is removed (`tools/remove_android.sh`), the boot partition. The stock U-Boot has no slot retry counter, and its misc boot command wins over the one-shot boot, so only the recovery slot can be test-booted once. The order is therefore: the running version is copied to the boot partition (it becomes the backup), the new version is written to the recovery partition and verified, and the panel restarts into it once (one-shot recovery boot with the default boot cleared). It becomes the default only after a health check (Wi-Fi, app running, Home Assistant connected); if it fails or hangs, the panel restarts by itself and comes up from the boot partition with the previous version. Both restarts are automatic: into the new version at a quiet moment (or at once when asked), and back to the previous one when the new one fails, without anyone at the panel. A failed update is reported: before the test start the panel notes the version it tries on its persistent partition; a start with another version and that note still there means the update failed, and the panel says so on its screen and in Home Assistant (the update entity shows the failure, plus a notification with the reason), then clears the note. The version goes into each image's header (`name` field), so the panel can tell which slot holds what. Android's A/B ("seamless") updates work the same way, with the slot switching done by a bootloader that counts tries; here the one-shot boot and the health check take that part. The health check has 180 s (`S41testboot` restarts a test boot whose new version has not made itself the default by then). After it there is no automatic way back (the stock U-Boot counts no tries); "Roll back" in Home Assistant clears the default boot and restarts into the previous version, with its own bundles. That is the only way down: an update to a version older than the running one is refused.
- **Bundles per version.** Each version's bundles are kept in `panelos/system/<version>` on the data partition; the boot scripts mount the set of the running version, so the previous version in the boot partition finds its own. Kept are the running version's and the other slot's; the folders are locked (immutable attribute), no user-facing function touches them, and only the updater removes a set no slot holds any more. Bundles that did not change are linked, not fetched again. The download is staged on the data partition (too big for RAM and for the 112 MiB `backup` partition) and resumed per file.
- **The restart waits for a quiet moment**: no ring, no voice, no sound playing, nobody touching the panel for two minutes; or at once when asked.
- **With the stock Android kept** there is room for one PanelOS only, so there is no A/B: the update writes the new version over the running one in recovery, and if it breaks, that is the accepted risk (every release is tested first). The one-shot test boot stays, as it costs nothing: a new version that does not pass its health check ends in the stock Android, which is still reachable over ADB for the command-line install. There is no Roll back, and an update cannot be cancelled once it is written. Only one set of bundles is kept, on the persistent partition beside the settings (384 MiB, too small for two sets of about 230 MB): once the new image is written, the running version's bundles are removed, its set and the files from before the sets. The running app keeps reading them until the restart (a removed file stays readable through its loop device, and its room comes back when the loop device lets go of it or, after a restart without unmounting, through ext4's orphan clean-up when the next system mounts the partition). New bundles that fit beside the old ones come with the update; the others are downloaded by the new version after its health check, into the room the old ones left. Until then it runs the system image's app with its plain screens, Home Assistant shows the download as a repair, and once they are in place the panel restarts once more at a quiet moment.
- Home Assistant: an `update` entity (installed version, latest version, release notes, install command, progress), so the update shows up under Settings → Updates like any other; auto-update is optional.
- First install over Wi-Fi ADB from the stock firmware (no opening the case), every later update over the air.
- Later, perhaps: a settings page on the panel for updates, and updates without Home Assistant (GitHub Releases directly, or a local file).

## Partition table (0.1.0, draft)

`tools/repartition.sh`, install guide step 15; the table is in [hardware.md](hardware.md#panelos-partition-table-010-draft).

- **Found by name.** The idbloader looks up `uboot` and `trust` in the GPT, the stock U-Boot `misc`, `boot`, `recovery` and the others; there are no fixed offsets except the idbloader's fallback when no GPT can be read at all. So partitions can move as long as the names stay.
- **`boot` grows backwards over `kernel`.** `kernel` is exactly the 32 MiB in front of `boot`, and PanelOS does not use it (U-Boot reads it only in its fallback for Rockchip-format images, which starts the stock kernel). `uboot`, `trust`, `misc`, `resource`, `recovery`, `security` and `cache` keep their sectors: the default boot (the misc command, then recovery) and `/mnt/persist` are not touched.
- **`keypart` and `STSN` stay, behind `cache`.** The stock U-Boot reads them into its boot arguments (it goes on without them, but 512 KiB keeps its path as it is). Moved behind `cache`, they let one data partition run to the end of the eMMC.
- **Entries 1 to 12 without a gap.** U-Boot's name lookup stops at the first empty entry. `uboot` and `trust` stay entries 1 and 2 at their sectors, so the idbloader's fallback stays right.
- **Never without a valid table.** First everything the new table needs is put in place in space the old table does not use (the boot image, `keypart`, `STSN`, the data file system with a copy of `/mnt/data`), so the new table is complete the moment it is written. Then the backup GPT, the primary entries, the primary header last, each with fsync and read back before the next. A power cut leaves the old table, or the new one in its backup copy; the idbloader rewrites a damaged primary GPT from the backup. The kernel gets `gpt` on its command line: without it a damaged primary GPT leaves it with no partitions at all, even with a valid backup.
- **The data file system made before the switch ends in front of the old `keypart`.** Until the switch the stock U-Boot still reads the old `keypart` and `STSN`, so they are not touched. After the restart the file system grows over the rest while mounted (`resize2fs`), first by the grow step, later at boot (S10persist) when it is smaller than its partition. Until the grow step the old table and the old `/mnt/data` stay as a way back.
- **Rejected:** `boot` moved into the old `system` area (it would leave the old `boot` and `kernel` as a 64 MiB hole); the small Android partitions left in place (they would split the free space in two); deleting a single entry (U-Boot would not find anything behind the gap).
- **Checked offline:** the new table passes sfdisk, sgdisk, the kernel's own partition scan and a checker that follows the stock U-Boot's rules (`tools/gpt_layout.py`, `tests/`). Whether the real idbloader and U-Boot take it shows only at the first start on a panel.

## User interface

- Native: Rust + Slint, drawn by the panel itself, far faster than the web view; dashboard mode stays the secondary way.
- The many pages bring many large images, photos and fonts. They live on disk in a bundle of their own (like the web bundle: SquashFS, on the data partition once the stock Android is removed), not in the boot image, and a page loads what it needs.
- Everything is optimised as far as the hardware allows: the heaviest page is built first and measured on the panel (frame times, CPU per core, memory, temperature, the voice satellite alongside), and the results set per-layer budgets and fallbacks for every other page.

## Home Assistant connection

- **Pages and the panel's device**: Home Assistant's WebSocket API; the PanelOS integration sends the pages and settings and adds the panel's display, settings and sensors as entities.
- **Voice**: the panel speaks the ESPHome native API for its voice satellite, so Home Assistant's built-in ESPHome integration adds it like any ESPHome device (the Assist satellite, volume, microphone switch, wake word sensors). Several panels work side by side, each with the name given at installation; automations can switch modes.
- **No token typing on the panel.** Pairing uses Home Assistant's standard OAuth (IndieAuth) login: the panel shows a QR code, the user scans it with a phone and logs in to Home Assistant as usual, Home Assistant redirects to the panel (client_id and redirect_uri on the panel's own address), and the panel exchanges the code for a refresh token. The token is visible and revocable in the Home Assistant user profile.
- The QR login shows Home Assistant's normal login form, so any user can log in, for example a dedicated non-admin "panel" user, independent of the account the phone's Home Assistant app uses (a private browser window avoids any confusion). An on-panel login with a touch keyboard is planned as an alternative.
- **Dashboard choice:** the panel lists the Home Assistant dashboards its user may open; the user picks one on the PanelOS page or with the panel's Dashboard select in Home Assistant.
- **Native pages:** the app draws its own pages from the entity states, not Home Assistant's web frontend or its cards; Home Assistant's dashboards, custom cards included, show in the web view (dashboard mode).

## Display modes

| Mode | What it is | Engine |
|---|---|---|
| Dashboard (default) | A Home Assistant dashboard in the web view, custom (HACS) cards included; without the web bundle the panel's own pages | WPE WebKit through `panelos-web` from the web bundle, GPU through Panfrost |
| Assistant | The panel as a smart display: its own pages (custom pages with the clock, the weather and widgets, music, timers and the others), set on the PanelOS page; while you talk to it, what it heard and what it answers, full screen | Rust/Slint app; set in the PanelOS integration (`custom_components/panelos`) |

- The **voice satellite** works in every mode: PDM microphones → on-device wake word → Home Assistant Assist pipeline, echo cancellation with the player's own output as reference, TTS and media through the speaker.
- **Configuration in three layers:**
  1. On the panel (settings list): what must work without Home Assistant – Wi-Fi, pairing, brightness, theme, screensaver, time format, voice, sound, touch, about.
  2. In Home Assistant: the PanelOS device's entities (mode, dashboard, theme, brightness, screensaver, time format, sensors) and the ESPHome voice device's (wake words, volume, microphone mute).
  3. Content: the pages, their looks and the alerts on the PanelOS page; Home Assistant dashboards for dashboard mode.

## Future plans

See the [README](../README.md#future-plans).

## Stock firmware redistribution

The stock firmware backup is not published: it is Sonoff's copyrighted software, and several partitions carry device-unique identity (MAC addresses, keys, serial numbers, licence flags) that must never be copied to another unit. Instead the project ships the backup tool so every user backs up their own panel, and the installer has to support the firmware versions people actually run. Downgrading 4.x to 3.0.0 is not a planned path.

## Install compatibility

- Required: Wi-Fi ADB **with root** (`su`), as on the stock 3.0.0 userdebug build. Some community reports say newer stock firmware removed basic tools (`dd`, `chmod`, ...); the installer should bring its own static tools.
- Only the 86 model (480x480, ST7701S) so far. The 120 model and the second generation are different hardware.
- Known to work: a unit rooted on an older stock firmware and then updated to 3.0.0 (the stock launcher blocks OTA updates on rooted units, so it stays there).
- Verified on stock firmware 3.0.0 only. The stock U-Boot on 4.x firmware may load kernels differently; the installer should check prerequisites and refuse to write anything if they are not met (today it checks the image's size and checksum only).

## Open questions

- Whether the two microphone channels are two capsules or one capsule read on both clock edges.
- Identify the device at i2c-2 0x3c and the Zigbee UART.
