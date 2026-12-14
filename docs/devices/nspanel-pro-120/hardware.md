# Hardware (Sonoff NSPanel Pro 120)

Measured on one Sonoff NSPanel Pro 120 unit (stock firmware 4.5.1, Android 8.1, vendor kernel 4.4.138) through ADB with root, and under PanelOS. How mainline Linux runs on it: [bringup.md](bringup.md).

## Main components

| Part | Chip | Bus / address | Stock driver | Notes |
|---|---|---|---|---|
| SoC | Rockchip RK3326S (PX30S), 4x Cortex-A35 | | | the S variant of the RK3326, see [The SoC](#the-soc-rk3326s); DT model string: "Rockchip PX30 evb ddr3 board" |
| GPU | Mali-G31 MP1 (Bifrost) | | mali | mainline: Panfrost (id 0x7093) |
| RAM | 2 GB DDR3 | | | |
| Storage | eMMC, 14942208 sectors (~7.1 GiB) | mmcblk1 | | |
| Display | 750x1334 MIPI-DSI panel, Jadard JD9365-class controller, 4 lanes | DSI | vendor | mainline `panel-jadard-jd9365da-h3` with a new descriptor (`kernel/patches/nspanel-pro-120/0001`), see [Display panel](#display-panel) |
| Touch | Chipsemi CHSC5448 | i2c-1 0x2e | semi_touch | no mainline driver: `kernel/patches/nspanel-pro-120/0006`, see [Touch controller](#touch-controller) |
| Light + proximity | Sensortek STK3A5X | i2c-2 0x46 | ls_stk3a5x, ps_stk3a5x | mainline `stk3310` binds to it |
| Unknown | "tp" | i2c-1 0x3c | smatek_dridev | vendor device, function unknown (on the NSPanel Pro 86 at i2c-2) |
| PMIC + audio codec | Rockchip RK809 | i2c-0 0x20 | rk808, rk809-codec | codec flags as on the NSPanel Pro 86; see [PMIC](#pmic) for the two differences |
| Microphones | digital (PDM) | SoC PDM controller ff0a0000 | AISpeech voice HAL | PDM pins: clk0 GPIO2_C6, clk1 GPIO3_C7, data 0 GPIO2_C5, data 1–3 GPIO3_D0–D2 |
| Wi-Fi + Bluetooth | Realtek RTL8723DS | SDIO (024c:d723), BT on UART1 | 8723ds (out of tree) | mainline: rtw88 8723DS SDIO (works); a second Wi-Fi enable line, GPIO3_B2, besides WL_REG_ON |
| Zigbee | Silicon Labs EFR32MG21 (module SM-044 V1.1) | UART5 (ff178000) | userspace | TX GPIO3_A1, RX GPIO3_A2, CTS GPIO3_A3, RTS GPIO3_A5 (the port the stock app opens) |
| Keys | three GPIO inputs | GPIO3_B0, GPIO3_A6, GPIO3_A7 | gpio-keys (KEY_F2/F3/F4) | enabled in the stock device tree, all low; what they are on this board is not known |
| Backlight | PWM | pwm1, period 25000 ns | pwm-backlight | |
| Thermal | soc-thermal, gpu-thermal | /sys/class/thermal | | needs the S variant's sensor setup ([bringup.md](bringup.md#the-s-variant)) |

GPIO pins it shares with the NSPanel Pro 86: panel reset GPIO3_A0, Wi-Fi host wake GPIO0_A5, BT reset GPIO0_C1, BT wake GPIO0_A1, BT host wake GPIO0_B2, BT RTS GPIO1_C3, touch interrupt GPIO0_B5 and reset GPIO0_B4.

## Board

Board marking `NSPANEL PRO 120-V1.2`, dated 2024. The board has a header for four relay outputs (`RL1`–`RL4`, GPIO3_C2..C5 in the stock device tree); no relays are fitted on the 120.

## The SoC (RK3326S)

- The OTP starts with `52 4B 33 26` ("RK" 0x33 0x26); the NSPanel Pro 86's PX30 starts with "PX30". `ro.board.platform` is `rk3326`.
- It is the S variant: DDR_GRF_CON1 (0xff630004) bits 15:14 are 3, the test the Rockchip vendor kernel uses. The stock kernel switches its temperature sensor, video PHY and OTP handling to the S versions at run time.
- The RK3326 has no VOPL: the panel runs on the VOPB.
- The D-PHY is the 2.5 GHz class of the RK3568.

## PMIC

The RK809 runs as on the NSPanel Pro 86, with two differences in the stock device tree:

- **LDO9 is 1.5 V** (the 86: 3.0 V). An image for the 86 would put 3.0 V on this rail, so it must not run on a 120.
- The two switch outputs are swapped: SWITCH1 feeds the panel (3.3 V), SWITCH2 the 5 V host output.

## Display panel

- 750 x 1334 portrait, 4 DSI lanes, pixel clock 67 MHz, horizontal 750 + 20/20/40, vertical 1334 + 12/2/8, burst video mode with LPM; about 444 Mbit/s per lane.
- The stock device tree carries two init sequences (192 and 251 commands). The stock bootloader reads the panel's ID1 (DCS 0xDA) before any init command: 0x93 selects the first, anything else the second. The measured unit answers 0x86 and runs the second.
- The vendor device tree gives the panel's size as 72 x 70 mm, which is wrong (copied from another panel).

## Touch controller

Chipsemi CHSC5448 at i2c-1 0x2e; the interrupt line idles high and pulses low once for each report (falling edge), reset is active low. Registers are 32-bit addresses written big-endian before each read.

- **Chip type**: write `20 00 00 80`, read 4 bytes: `01 01 4d 00` (0x01 = CHSC5448).
- **Report**: 28 bytes at 0x2000002c.
  - byte 0: 0xff for a touch report;
  - byte 1: number of fingers down;
  - five records of 5 bytes: x low, y low, size, (y high << 4 | x high), (state << 4 | id); state 0 = down, 8 = contact, 4 = up; unused records are all 0xff;
  - byte 27: checksum (all 28 bytes add up to 0 modulo 256).
- Coordinates are screen pixels, 0..750 x 0..1334, no swap or mirror; five fingers.
- **Reset**: after the reset pulse the chip acknowledges its address at once but returns garbage for about 80–90 ms.
- The report reaches about 110 frames a second during a swipe.

## eMMC partition map

The stock partition table is the same as the NSPanel Pro 86's ([its hardware notes](../nspanel-pro-86/hardware.md#emmc-partition-map)) for every partition except `userdata`, which runs to the end of the smaller eMMC: 6961088 sectors (~3.3 GiB) from sector 7981056. Unlike the 86's, the 120's backup GPT (in the last sector, 14942207) is valid.

## Stock boot chain

- Stock U-Boot: Rockchip `next-dev` 2017.09, built 2026-05-19, a newer tree than the NSPanel Pro 86's. Its default `kernel_addr_r` is **0x00280000** (the 86: 0x02080000), `fdt_addr_r` 0x08300000, `ramdisk_addr_r` 0x0a200000.
- Boot image (v0, page 2048): kernel 19832840 bytes, ramdisk 1478972, second stage 3297280 (larger logos than on the 86).
- The resource partition holds `rk-kernel.dtb`, `logo.bmp`, `logo1`–`3.bmp` and the battery images, like the 86's.
- As on the 86, the stock Android writes its own recovery image back at every boot (`flash_recovery`).
- The stock bootloader puts the panel ID it read on the kernel command line (`mipi_id=0x86` on the measured unit).

## Telling the models apart

- On the stock firmware: `getprop ro.product.version` is `NSPanel120P_<version>` on the 120 and `NSPanel86P_<version>` on the NSPanel Pro 86 (the number is the vendor image's version, not the eWeLink firmware number). `ro.product.model` and the host name are the same on both. `wm size` gives 750x1334 on the 120.
- Under PanelOS: the device tree's `model` ("Sonoff NSPanel Pro 120") and `compatible` (`sonoff,nspanel-pro-120`).
