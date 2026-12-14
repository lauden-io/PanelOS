# Sonoff NSPanel Pro 120

The NSPanel Pro with the tall screen.

| | |
|---|---|
| Model ID | `nspanel-pro-120` |
| SoC | Rockchip RK3326S (PX30S): 4x Cortex-A35, Mali-G31, 2 GB RAM |
| Screen | 750 x 1334 portrait, MIPI DSI on 4 lanes (Jadard JD9365-class) |
| Touch | Chipsemi CHSC5448 |
| Sensors | light and proximity (Sensortek STK3A5X) |
| Audio | RK809 codec, PDM microphones |
| Wi-Fi, Bluetooth | Realtek RTL8723DS |
| Stock firmware checked | 4.5.1 |

## What PanelOS does on it

Checked on the panel with its own image (`tools/build_image.sh MODEL=nspanel-pro-120`):

- the kernel starts from the stock bootloader, with the temperature sensors of the S variant;
- the display: the panel's own init at every start, the picture, display off and on;
- touch: taps, swipes and two fingers at once (the controller reports up to five);
- Wi-Fi, with its power save off;
- the panel app runs, with the layout of the 480 x 480 screen in the top-left corner.

Not checked on it yet: the light and proximity sensor's readings (its driver binds), the speaker, the microphones and the voice satellite, the three keys, the Zigbee module.

## Pages

- [Hardware](hardware.md): components, pins, partitions, the stock boot chain.
- [Bring-up notes](bringup.md): getting in, test boots, what mainline Linux needs on the S variant, the display and touch.

## How to tell it

- The screen is taller than wide (750 x 1334).
- On the stock firmware: `getprop ro.product.version` starts with `NSPanel120P_`.
- Under PanelOS the device tree's `model` is "Sonoff NSPanel Pro 120".
