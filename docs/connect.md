# Connecting a panel to Home Assistant

After the install, PanelOS starts with its setup screen. These steps are the same for every panel model. `PANEL` is the panel's IP address, as set in your panel's install guide.

## 1. Tell the panel where Home Assistant is

On the panel's setup screen:

- If your Home Assistant is listed (the panel found it on the network), tap it. When the panel found several, tap the row and pick yours.
- Otherwise type its address on the keyboard: its IP address (**?123** shows the digits) or a host name your network's DNS knows, plus `:8123` if your Home Assistant uses that port (installations from before 2026.8 and Docker installations do; Home Assistant OS installed since 2026.8 uses port 80). Without a port the panel tries 8123 first, then 80. Tap **Connect**.

The panel checks that Home Assistant answers at that address, saves it, and shows a **QR code** a moment later. If it says that Home Assistant did not answer, check the address and the port.

Alternatively, from the computer. First store the address of Home Assistant (leave out `:8123` if your Home Assistant uses port 80):

```
HA=http://<Home Assistant IP address>:8123
```

Then write it on the panel; the panel restarts and shows the QR code:

```
ssh -n -i /root/.ssh/nspanel_dev -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=/root/.ssh/panelos_known_hosts root@$PANEL "echo '{\"ha_url\": \"$HA\"}' > /mnt/persist/nspanel/app.json && nohup reboot >/dev/null 2>&1 </dev/null &"
```

## 2. Log in to Home Assistant

1. Scan the QR code with the phone's camera (Android: the camera app or Google Lens; iPhone: the Camera app), and open the link it shows.
2. The Home Assistant login page opens. It always asks for a user name and password, also when the phone is already logged in to Home Assistant, so log in with the user the panel should use (a separate, non-administrator Home Assistant user works well).
3. The panel connects by itself and shows your default dashboard. Which dashboard it shows is set in Home Assistant once the PanelOS integration is added ([part 3](#the-panelos-integration)): in its dashboard mode options, or with the panel's Dashboard select.

## 3. Add the panel to Home Assistant

1. If Home Assistant and the panel are in the same network segment, Home Assistant finds the panel by itself (mDNS): **Settings → Devices & services** shows it under Discovered; tap **Add**. Otherwise: **Settings → Devices & services → Add integration → ESPHome**.
2. Host: the panel's IP address (pre-filled when discovered). Port: `6053`. Leave the encryption key empty: Home Assistant gives the panel a key by itself right after adding it and connects encrypted from then on.
3. The panel appears as its voice device: the voice assistant (Assist satellite), volume, a microphone switch and a media player. Choose the wake words and the assistant on the device page. The panel's display settings and sensors come with the PanelOS integration below.

### The PanelOS integration

**With HACS** (updates arrive like any other):

[![Open your Home Assistant instance and open this repository in HACS.](https://my.home-assistant.io/badges/hacs_repository.svg)](https://my.home-assistant.io/redirect/hacs_repository/?owner=lauden-io&repository=PanelOS&category=integration)

1. Click the button, or in HACS open the menu (⋮, top right) →
   **Custom repositories**, paste `https://github.com/lauden-io/PanelOS`,
   choose the type **Integration** and add it.
2. Find **PanelOS** in HACS and download it.
3. Restart Home Assistant.

**With the Marketplace** (Home Assistant 2026.11 and later): **Settings → Marketplace → Add from link**,
paste `https://github.com/lauden-io/PanelOS`, download **PanelOS**, then restart Home Assistant.

**By hand:** copy `custom_components/panelos` into Home Assistant's
`custom_components` folder, then restart Home Assistant.

Then **Settings → Devices & services → Add integration → PanelOS**, Panel ID: the panel's name given at the install (in your panel's install guide). Further panels are added on the PanelOS page (**Add a panel**). The panel's pages, looks, voice and display settings are then set on the PanelOS page. More: [home_assistant.md](home_assistant.md).
