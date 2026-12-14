# Installing PanelOS

PanelOS runs on several wall panels, and each model has its own install guide: the way into the stock firmware, the backup and the image differ from model to model. Two parts are the same for every model and have pages of their own: [preparing the computer](computer.md), once for all your panels, and [connecting a panel to Home Assistant](connect.md), at the end of every install. The guides need no Linux knowledge.

## Which panel do you have?

| Panel | How to tell it | Install | Going back |
|---|---|---|---|
| [Sonoff NSPanel Pro 86](devices/nspanel-pro-86/README.md) | square screen (480 x 480), 86 x 86 mm | [install guide](devices/nspanel-pro-86/install.md) | [restore guide](devices/nspanel-pro-86/restore.md) |
| [Sonoff NSPanel Pro 120](devices/nspanel-pro-120/README.md) | tall screen (750 x 1334) | | |

More about each model: [devices](devices/README.md).

## Updating later

From PanelOS 0.1.0 on, a panel updates itself from Home Assistant: a new version shows under **Settings → Updates** and on the PanelOS page ([home_assistant.md](home_assistant.md#updates)). A panel on 0.0.9 or older, a panel without Home Assistant, or a system you built with your own key gets its update from the computer: "Updating later" in the panel's install guide (NSPanel Pro 86: [Updating later](devices/nspanel-pro-86/install.md#updating-later)).
