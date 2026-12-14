# Devices

The panels PanelOS runs on, one folder each. The NSPanel Pro 86 was the first. Each page says what PanelOS does on the panel and leads to its install and restore guides, its hardware notes and the notes on how mainline Linux was brought up on it.

| Panel | Model ID | SoC | Screen | Touch | Pages |
|---|---|---|---|---|---|
| [Sonoff NSPanel Pro 86](nspanel-pro-86/README.md) | `nspanel-pro-86` | Rockchip PX30 | 480 x 480, Sitronix ST7701S | Hynitron CST226SE | [install](nspanel-pro-86/install.md), [restore](nspanel-pro-86/restore.md), [hardware](nspanel-pro-86/hardware.md), [bring-up](nspanel-pro-86/bringup.md) |
| [Sonoff NSPanel Pro 120](nspanel-pro-120/README.md) | `nspanel-pro-120` | Rockchip RK3326S | 750 x 1334, JD9365-class | Chipsemi CHSC5448 | [hardware](nspanel-pro-120/hardware.md), [bring-up](nspanel-pro-120/bringup.md) |

The model ID names the panel in the build (`tools/build_image.sh MODEL=<model ID>`), in the source tree and in these folders.

## What a model is made of

The root file system, the panel app and the Home Assistant integration are the same for every model. What differs sits in a few places:

- `kernel/dts/`: the board's device tree.
- `kernel/patches/<model ID>/`: the mainline kernel patches the model needs; each model builds in its own kernel tree, with its own patches only.
- `kernel/configs/<model ID>.config`: its drivers, merged after the common `kernel/configs/panelos.config`.
- `tools/build_image.sh`: one entry per model (device tree, kernel packing, the drivers the build checks for).
- `docs/devices/<model ID>/`: its pages.
