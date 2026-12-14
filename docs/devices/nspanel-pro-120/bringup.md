# Bring-up notes (Sonoff NSPanel Pro 120)

How mainline Linux and PanelOS were brought up on the panel, with the facts and pitfalls found on the way. The hardware itself: [hardware.md](hardware.md).

## Getting in

- **ADB**: developer mode and ADB in the eWeLink app, as on the NSPanel Pro 86. The panel's own settings have a second way in: **Advanced settings** opens the full Android settings, where System → About tablet → tapping Build number turns on the developer options; that gives USB debugging only, not ADB over Wi-Fi.
- Network ADB asks for no authorisation (`ro.adb.secure=0`); `su 0` gives root.
- **The `su` of this firmware** drops the arguments of the first command of a script (`su 0 sh -c "<script>"`), and a `2>/dev/null` inside it stops that command from running. Scripts given to it start with a harmless first line and redirect nothing to `/dev/null`; a written partition is checked with an md5 read back from the partition itself, not from a temporary copy.
- Several separate `adb shell "su -c …"` calls in a row have ended with the ADB port dropping packets until USB debugging was switched off and on; one `adb shell` running one script did not. The cause is not known.

## Test boots

- An image goes into the **recovery** partition over Wi-Fi ADB and starts once with `adb reboot recovery`, as on the 86. The stock Android writes its own recovery back at every start, so an image is written and started in one go.
- The stock U-Boot loads the kernel slot at 0x00280000. That leaves no room below it for the chain loader to unpack a packed kernel into (it unpacks to 2 MiB into DRAM), so the 120's image carries the kernel unpacked (`tools/build_image.sh MODEL=nspanel-pro-120` does this by itself, `KERNEL_PACK=none`).
- As on the 86, a test boot goes back to the stock Android by itself when the new system finds no network within 90 s, panics, or stops feeding the watchdog (the board's device tree enables it). A hang in the stock U-Boot, which PanelOS does not change, needs a power cycle.
- A full CRU reset from user space (writing the CRU's global reset register) also clears the boot-mode register and the pstore area: a recovery boot started that way comes up in Android, and its logs are gone.

## The S variant

Mainline Linux has no support for the S variant of the PX30/RK3326. What PanelOS adds:

- **Temperature sensor** (`kernel/patches/nspanel-pro-120/0002`, `rockchip,px30s-tsadc`): linear code table, its own trim and mode bits, values as in the Rockchip vendor kernel (4.19 and 5.10). Without it the mainline driver reads a false critical temperature and shuts the panel down about one second into the boot.
- **MIPI DSI**: see [Display](#display).
- The D-PHY needs no own data: the device tree names `rockchip,rk3568-dsi-dphy` as its fallback, the same 2.5 GHz class.
- The GPU's power domain needs nothing special: five runtime wake and suspend cycles of Panfrost on the 120 came back each time with the GPU's ID.

## Display

The panel descriptor (`kernel/patches/nspanel-pro-120/0001`) reads ID1 (DCS 0xDA) before the init, as the stock bootloader does, and picks the init sequence by it (0x93: the first, anything else: the second), at every power-on. Three settings of the DSI host make the link work on this SoC (`kernel/patches/nspanel-pro-120/0003`–`0005`):

- **Fixed PHY timers.** The mainline host computes its LP↔HS transition times from a table; with these values the colours come out shifted by one byte (red shown as blue) except for a narrow strip at the left of every line. The values the vendor bootloader writes (data lanes 0x10/0x14, clock lane 0x40/0x40) give a clean picture.
- **Clock lane in LP while commands go out.** The panel has to leave reset with every lane in LP-11. Mainline keeps the clock lane in HS in command mode; the panel then ignores its init sequence and does not answer reads.
- **The real lane rate.** The PHY's PLL runs at 444 Mbit/s for a requested 446; the host has to compute its line timing from the real rate, otherwise the picture shears (lines drift diagonally).

A DCS read that fails (no answer from the panel) leaves data lane 0 turned around to receive; only a full display off and on (`echo 4 > /sys/class/graphics/fb0/blank`, then `echo 0`) brings the host back.

## Touch

`kernel/patches/nspanel-pro-120/0006` adds a driver for the Chipsemi CHSC5xxx family (`chipsemi,chsc5448`): a reset pulse, then 100 ms before the first read (the chip answers garbage for about 80–90 ms), the chip type read as a presence check, and on each interrupt one 28-byte report, dropped when its checksum is wrong. The protocol: [hardware.md](hardware.md#touch-controller). Coordinates go to the input layer as they come; the device tree gives the size (750 x 1334). The input device is "Chipsemi CHSC5x Touchscreen".
