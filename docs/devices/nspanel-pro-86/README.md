# Sonoff NSPanel Pro 86

The square NSPanel Pro, 86 x 86 mm, and the first panel PanelOS ran on.

| | |
|---|---|
| Model ID | `nspanel-pro-86` |
| SoC | Rockchip PX30: 4x Cortex-A35, Mali-G31, 2 GB RAM |
| Screen | 480 x 480, MIPI DSI (Sitronix ST7701S) |
| Touch | Hynitron CST226SE |
| Sensors | light and proximity (Sensortek STK3x3x) |
| Audio | RK809 codec with the speaker, PDM microphones |
| Wi-Fi, Bluetooth | Realtek RTL8723DS |
| Stock firmware checked | 3.0.0 |

## What PanelOS does on it

Everything the [main page](../../../README.md) describes: the native interface, the voice satellite, the Music Assistant player, dashboard mode, the Home Assistant integration and page, signed updates from Home Assistant, the boot logo, animation and sound.

## Pages

- [Install guide](install.md): from the stock firmware to PanelOS, step by step.
- [Going back and restoring](restore.md): back to the stock firmware, and the rescue when the panel does not start.
- [Hardware](hardware.md): components, pins, partitions, the stock boot chain.
- [Bring-up notes](bringup.md): how mainline Linux was brought up on it.

## How to tell it

- The screen is square (480 x 480).
- Under PanelOS the device tree's `model` is "Sonoff NSPanel Pro 86".
