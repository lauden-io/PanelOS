# Changelog

## 0.1.1

**Upgrading from 0.1.0**: update the integration (Marketplace, HACS or a copy of `custom_components/panelos`), then restart Home Assistant. The panel stays on 0.1.0.

- Music pages: a Music Assistant player whose device shares its name with several other players (a receiver with its own player, a Chromecast and AirPlay) is no longer tied to one of them. While that one was off, the panel showed the music paused after 30 s, and the music looks stood still.

## 0.1.0

### Upgrading from 0.0.9

From 0.1.0 on the panel updates from Home Assistant; it gets 0.1.0 itself from the computer, as before ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-009)).

- **The integration first** (Marketplace, HACS or a copy of `custom_components/panelos`), then restart Home Assistant. It works with a panel on 0.0.9 too: its update entity shows the version it runs, but it installs nothing from Home Assistant.
- **Then the panel**, once more from the computer ([install guide](docs/install.md#updating-later), "Updating later"): build the new image and the new UI bundle, write the image, restart the panel and put the UI bundle on it; the web bundle stays as it is.
- **The keys**: the image decides which signing keys the panel trusts: always the project's release key and its backup key, and your own key only when the build gets it (`PANELOS_BUILDER_KEY`). Without it the panel installs only the official packages from Home Assistant, not your own.
- **The update entity**: from then on new versions show under Settings → Updates and on the PanelOS page's Software card; automatic updates are off until you switch them on.
- **Without the stock Android** (install guide, step 14) an update keeps the version before in the boot partition, for Roll back and as the fallback. The new partition table (install guide, step 15: the boot partition 64 MiB, `/mnt/data` about 6.6 GiB) is optional and only for panels without the stock Android; an update whose image does not fit the 32 MiB boot partition says so.
- **With the stock Android kept** there is nothing more to do: an update replaces the running version (there is no Roll back), and one that does not start ends in the stock Android, from where steps 8 and 9 of the install guide bring PanelOS back.
- **The official packages** on GitHub are release builds, without SSH: once a panel has installed one, the command-line tools no longer reach it (the install guide's steps 14 and 15, an image written by hand, restore.md), and it takes only packages signed with the project's keys. Roll back returns to the version before while it is in the boot partition.

### Updates from Home Assistant
- The panel updates itself from Home Assistant: it fetches a signed package from the integration (resumed where a download broke off), checks the signature and every part, writes the new version to the recovery partition while the running one stays in the boot partition, and restarts into it at a quiet moment. The new version becomes the default only after it has come up, reached Wi-Fi and Home Assistant and shown its screen within three minutes; otherwise the panel goes back to the previous version by itself and reports why. A later Roll back returns to the previous version.
- Each version's bundles are kept next to the previous version's on the data partition, locked against deletion, checked after each start and fetched again when one is damaged; bundles that did not change are not downloaded again.
- An update never installs a version older than the running one; Roll back is the way to the previous version. A package with the system the panel runs already installs nothing: the panel says so, and the previous version stays for Roll back.
- Automatic updates per panel: Off (an update installs when you start it), At a time I pick, or In a time window (both download and write a new version by themselves). Before the restart the panel shows its own card: with Off a 15 second countdown at a quiet moment (later on the card leaves the restart to Restart now in Home Assistant); with At a time I pick a question without a countdown, whose later picks a day and a time (a time can also be picked on the PanelOS page); with In a time window the countdown at a quiet moment inside the window (later waits for the next day's window). Restart now in Home Assistant restarts at once, without a card. No card over a ring, an alert, a voice conversation, setup screens, the home page's edit mode or a notification window. The restart fades the screen to black.
- A start the update did not ask for (a power cut, for example) while it waits for its restart comes up on the new version, with the same test start and fallback.
- With the stock Android kept there is room for one PanelOS only: an update is written over the running version, a failed test start ends in Android, and there is no Roll back; once written, an update can no longer be cancelled, and every start brings up the new version (a power cut before the restart too). The running version's bundles make room for the new ones: bundles that do not fit beside them are downloaded by the new version after its first start, followed by one more restart. Meanwhile the panel says on its screen what it does (finishing the update, downloading its files with the progress and the time left, that it restarts by itself) instead of showing its plain screens; the same while the app in the system image fetches missing or damaged bundles again.
- The panel installs only packages signed with a key built into its system: the project's release key (id 880da498), its offline backup key (id 0f3ae763), and in a self-built system the builder's own key (`PANELOS_BUILDER_KEY`). The public halves are in `tools/keys/`.
- Each image carries its version in its header and an id of its kernel and ramdisk on its kernel command line, so the panel knows which partition holds what and which one it was started from.
- The panel's system updates from Home Assistant (a panel running 0.1.0 or later): an update entity per panel with the version it runs, the newest it may have, release notes, install and progress; the versions come from the project's GitHub releases (looked at every 6 hours, pre-releases only when switched on) or from a package you built, uploaded on the PanelOS page or put into `panelos/updates` in the configuration folder.
- Packages are checked before a panel gets them (signature, checksums, model, the oldest version they update, the oldest integration that may offer them) and kept unpacked in Home Assistant's cache folder, which backups leave out; only what a panel may still need is kept.
- The PanelOS page's Device section has a Software card: installed and available version (tagged by its signature: Official build, Official pre-release or Your build), release notes, Install, Restart now, Roll back, Cancel, progress, a restart postponed or a time picked on the panel, the last update (a failure with its reason; while a newer update is under way, its steps stand in that place), the update history (downloads, the choices on the panel, restarts, installs, failures; the last 100 entries), automatic updates, pre-releases and your own packages. A failed update also shows on the update entity and in a notification.
- Reboot to Android, for a panel that keeps the stock Android: the PanelOS page's Device section has a Stock firmware card that says whether the panel keeps the stock Android, and while it does, Reboot to Android with a confirmation. The panel restarts into the stock firmware as it came; the stock firmware removes PanelOS when it starts, and a new install (the install guide, over Wi-Fi, with the panel closed) brings it back. Home Assistant keeps a copy of the panel's own settings before the restart and gives it back to the new install. Not while an update is under way, and never on a panel without the stock Android.
- While an update restarts the panel (restarting, starting the new version, fetching its files), the PanelOS page shows one steady Update in progress in the live picture, on All panels and on the Software card until the panel reports the end, instead of offline and online with each restart and a dot coming and going; a panel away for longer than two minutes shows offline as before. The panel reports how often its app stopped during the new version's start (`crashes` in the report), and the Software card, the update entity and the dot show it.

### Calendar
- The calendars have their colours from Home Assistant: the Calendar colour in a calendar's settings, or the colour its integration gave it (Google Calendar does), colours its dots, event bars and next event in every view and look, and the next event on the PanelOS page. Calendars without one keep the panel's colours; the wall calendar still writes in its pens (#103).
- The next event (the widget, the clocks' next event line, the clock faces and the screensaver) shows the calendars shown on the first calendar page, in their colours there, unless calendars are chosen for it in the custom page's settings (now also in the next event widget's settings). Before, it showed only calendars chosen there and stayed empty without them.
- The next event widget can leave out all-day events (its All-day events setting, on by default): one row high it then shows the next event with a time, where an all-day event stood before. A widget higher than one row lists the coming events, as many as fit.
- The screensaver's next event (also on the clock pages) has its own choice of calendars and its own All-day events setting, in the screensaver's settings; without a choice it stays the first custom page's.

### Alarms and timers
- A timer's ring at its full time (a new timer, until its first second has passed) stays in its place: rounded to its drawing steps, its arc could end just past its start and was then drawn around a circle one ring higher, over the tabs (seen with a second synthwave timer).
- Without a timers page in the page list, the temporary timers page a ring opened goes after Stop also when the panel left it without a swipe, and a change of the panel's settings during the ring no longer sends the panel to the first page while the temporary page is the last one (#92).
- An alarm with music from Music Assistant no longer stops the app when it starts or stops ringing: the app stopped and started again, and the music never played.
- An alarm's default sound rings only while none of its music plays: music Music Assistant plays through Sendspin counts too, and music that comes late stops the default sound. After the music stopped, the default sound waits 5 s, so a new stream between two tracks rings nothing.
- An alarm's music rises from quiet over 30 s also when Music Assistant plays it through Sendspin, counted from its first audio; the quiet start ends with the ring.
- While an alarm rings, its music is heard even when the panel's player is muted in Music Assistant or Home Assistant; the mute holds again when the ring ends.
- In the sunrise alarm look Stop and Snooze 9 min keep the theme's colours while the sky brightens, readable on the hills in both themes.
- The 24-hour dial's night lies on its ring and fades in after sunset and out before sunrise; the alarms tab's sleep arc lies on the ring too.
- Alarms, timers and critical alerts are heard on a muted panel: a ringing alarm or timer on a muted panel (volume 0) sounds at 70 %, an alarm's music rising from quiet to that, and a sounding critical alert is at least at 70 % on any panel (louder when the panel's volume is higher). The panel's volume comes back when the ring ends or the alert clears or is held silent.

### Keyboard
- Holding a letter and letting go types one character: the accented form the finger is on, or the plain letter while it is still on the key. Before, the letter and an accented form were both typed. A second finger ends the hold without typing.

### Power
- In Assistant mode the web view no longer runs: the browser and WebKit's processes start when dashboard mode is chosen or Home Assistant shows a dashboard, and end in Assistant mode (60 s after a shown dashboard went). Started, the dashboard loads behind the loading screen, which stays until the page is ready. A dashboard shown with `panelos.show_view` counts its seconds from the page being ready.
- The pages under the dashboard are no longer drawn and nothing on them runs: an animated page, a clock or a cameras page kept working behind the web view, and a still dashboard kept the app's main thread turning.
- The renderer no longer draws at every refresh while something moves, only to snap it once it stops: one frame 0.22 s after the last move. The wandering clock asks for a frame only once it has moved 1/8 px (from 7.5 px/s up, its default 20 included, that is still every refresh), and steps with the breathing colon.
- The app caps the CPU's top clock while nothing needs it (pages 816 MHz, dashboard and screensaver 1008 MHz, dark screen 600 MHz) and lifts it at once for a touch, voice, sound, music, a ring, a loading dashboard or an update; a guard raises a cap the load outgrows. Development: `/tmp/nspanel-cpu-free` turns it off.
- A dark screen (Screen off) draws nothing once its backlight is off: the screensaver's clock no longer runs behind it.
- A microphone buffer that runs over is logged.
- The nixie tube clock (screensaver face and home widget) with its seconds no longer builds all its tubes again 30 times a second: the tubes stay and change their digits, and a changed digit dies away over 120 ms as on the stopwatch's nixie tubes. The timer chips over the pages no longer build their two places again every second while timers count.
- The home page's moving weather icon (rain, snow, thunder) no longer makes new tinted copies of its pictures at every frame: a tinted picture is made once per colour and used again.

### Connection
- The Wi-Fi list's header stays at the top while the first scan runs; it stood in the middle of the screen over the empty list and jumped up when the networks came.
- "Try now" on the screen shown while Home Assistant cannot be reached tries at once (without a network the Wi-Fi is asked to connect first), and the screen counts down to the next attempt; before, the button did nothing and the screen always said "trying now…" (#121).

### Integration
- The panel's live picture on the PanelOS page has a page arrow on each side of its frame: each tap or click turns the panel one page on or back, as a swipe on the panel does.
- A calendar page's settings show each calendar with its colour on the panel: the one set in Home Assistant, else the panel's own.
- A calendar page's settings have one list of calendars: the ones ticked are the ones the page shows, and the calendar chip on the panel switches the same ones on and off. Every calendar of Home Assistant is ticked unless ticked off, the ones added later too; a calendar page from before shows what it showed (the calendars it did not have come switched off). Before, one list chose the page's calendars and another the ones shown.
- A dot by Device on the PanelOS page shows that a panel needs attention: it is offline or its entry is not loaded, an update failed or did not start, a version is ready for its restart or to install, or a package was not taken. Under Device the row that says why has the same dot. The All panels cards show it too, and with several panels the panel list and the panel switcher.
- On All panels the buttons stay inside their card, and on a phone the table of what each panel can do keeps the panels' names whole.
- The PanelOS page's Display section has a Boot card: the panel's boot sound on or off and, while it is on, its volume; also as the Boot sound switch and the Boot sound volume number of the panel's device.
- The explanations on the PanelOS page (the ⓘ texts, the update steps and the update history) and in the integration's settings dialogs are short and plain.

### Panel app
- No black screen between the start logo and the start page.
- The quick shade closes by the handle line at its bottom: a short flick up goes back from the second step to the first, a push all the way up (or a flick past the first step) closes it, and it follows the finger as when it is pulled down. A drag on the notifications in it only scrolls them.
- A boot sound with its own volume (30 % by default; the panel's other volumes do not change it). The Display page's Boot section switches it off and sets its volume; the Display page's sections have headings.
- An app that keeps stopping no longer leaves the panel dark: after three ends within 30 s in a row the GPU app gives way to the app in the system image (as before), an update's test start whose app keeps stopping goes back at once instead of after three minutes (also when the GPU app keeps stopping and the app in the system image takes over: that start does not count as healthy), and a GPU app switched off that way gets another try when the other app keeps stopping too. Bundles repaired while the app in the system image runs are put in use with one restart, and a failed update's state no longer stops the check and repair of the running version's bundles.
- The app in the system image starts without the UI bundle again (an update's first start with the stock Android kept, before it has its bundles): a font file missing from the bundle stopped it at once, again and again. A missing font is now left out and its texts take the system font.
- A notification opened on the notifications page has Dismiss in every look: in the pager look as the last line of the message on the LCD, in the style of the pager's menu (▼ moves the cursor onto it, OK or a tap on it dismisses), in the TV news look with the story's buttons as in the news window. The new-notification window's pager has the same DISMISS line instead of the button under it, and each press of its keys starts the window's time again.
- A PanelOS notification sent with until answered (`panelos.notify`) waits in the new-notification window until it is answered, also when the panel's Until answered setting is off, and comes to the front of the window (before, only the setting counted).
- A notification opened in the TV news look shows its text from the beginning, in as many lines as fit above its buttons (before, a longer text showed one line from its middle).
- In the sticky note look Dismiss and OK are written on the note, in the new-notification window and on the opened note: a red X and a green tick in hand-drawn circles in its lower right corner (a notification's own buttons as circled words) instead of the buttons under it.
- The panel's own message about an update that failed is a notification like the others: with New notifications set to Window it comes in the window (before, it only woke the screen and chimed), and it is on the notifications list with every setting. With Home Assistant's notification about the same failure on the panel it is one notification: Home Assistant's stands in its place, and dismissing either clears both on the panel.
- A Markdown link in a notification reads as its text on the panel, in the window, on the strip, on the list and in the opened notification ("Open PanelOS" instead of `[Open PanelOS](/panelos/p/…)`), and bold or italic text without its marks ("bold" instead of `**bold**`); a link opens nothing on the panel.

### Installation
- `tools/repartition.sh` gives a panel without the stock Android the PanelOS partition table over Wi-Fi, with the panel closed: the boot partition grows to 64 MiB, the size of the recovery partition, and the old Android area becomes one data partition (`/mnt/data` about 6.6 GiB instead of 3.5). Each step checks first and asks before it writes, and a valid partition table is on the eMMC at every moment (install guide, step 15; #123).
- `tools/remove_android.sh` reads the boot partition's size from the panel (32 MiB in the stock table, 64 MiB in the new one), and its restore refuses while the panel has the new table. Settings → Storage names the new table's spare partition as reserved, and the two PanelOS partitions by what they hold (the running version and the previous one).
- The data partition is found by its label and grows to fill its partition at start; the kernel reads the partition table's backup copy when the primary one is damaged.
- `tools/install_bundles.sh` removes the bundles that updates from Home Assistant kept for a version no system on the panel is any more (after Reboot to Android and a new install, the version that ran before filled the persistent partition) and says how much that freed; a set in use is never touched, and the previous version's stays for Roll back. When the running version's own set holds other bundles than the ones given, it goes before these are put in place, as that set would come first at every start.

### Build
- `tools/panelos_package.py` builds an update package, makes the signing keys (passphrase-protected), signs a package after checking every part, and checks one.
- `tools/build_image.sh`: `RELEASE=1` builds the release image without the development aids (no SSH key or server, the app without its `dev-aids` feature and without private details in its log, a kernel without `/dev/mem`, debugfs and magic SysRq); `PACKAGE=1` also builds the update package; `PARTS_ONLY=1` builds only a package's parts, without a panel's stock resource partition.
- A GitHub Actions workflow builds a release's package without any key, for signing on my computer.

### Docs
- The install guide: the new partition table (step 15) and updates from Home Assistant; decisions and security: how updates work, the signing keys and the release build.

## 0.0.9

**Upgrading from 0.0.8**: put the new UI bundle on the panel (`tools/build_ui_bundle.sh`, then `tools/install_bundles.sh <panel> ui`) and update the integration, then restart Home Assistant; the web bundle and the image stay as they are ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-008)).

### Voice
- "Stop" stops a ringing timer or alarm at once when the panel hears it, from 1.5 s after the ring's start; before, the speech recognition had to confirm it and over the ring it mostly heard nothing (#13).
- Other speech over a ring is made louder before the speech recognition (the echo canceller leaves it very quiet) and, when the assistant's language is not English, recognized in English at the same time, so a stop phrase is understood more often (#13).
- MP3 announcements are decoded in pure Rust (Symphonia) instead of minimp3, whose ring buffer dependency has an open double-free advisory (RUSTSEC-2025-0044).

### Weather backgrounds
- The swaying meadow with its sheen, the bending trees and the city's river are one picture the app draws up to 30 times a second instead of many picture strips: in strong wind the drawn scenes behind widgets hold 31–38 fps (before 30–33), the neutral scene on the weather details page 40 (before 27); they look and move as before (#81).
- The drifting sky glides at every speed: the night sky and the dusk and dawn light moved a whole pixel at a time, a visible step every few frames in a breeze.
- At night the photo themes' stars stand nearly still while the clouds drift on with the wind, pass over the stars and hide them; the clear night's sky with the Milky Way stays with its stars. The app draws the stars as one picture, so the starry night draws faster.
- Nothing of the land drifts with the clouds any more: trees, a ridge and roofs left in some sky photos are taken out. At night the dawn or dusk light of the land no longer shows at its edge (a warm fringe along the clear night's ridge).

### Timers
- On the synthwave timers page with two timers, the tens of seconds of a running time could stand still while the time ran on (a timer at zero still showing 20 s): each new digit is drawn fresh now.

### Dashboard mode
- What goes off a still dashboard no longer stays on the screen until the dashboard changes: a strip closed with its ×, the voice view, the pull to refresh disc, a ring or a status screen that ends. Before, the last picture stayed, up to a minute with a clock on the dashboard.
- A folded status screen's strip sits at the very top (the dashboard has no status bar), and a pull down on it opens the quick settings.
- The quick settings show no page row over the dashboard (it opened the settings of the page hidden behind it), and status screens come over the dashboard even if a page menu was left open: such a menu closes when the dashboard comes back.

### Integration
- Home Assistant's Wake word and Wake word 2 selects of the panel's voice device show the panel's wake words: Home Assistant kept them at "No wake word" for a panel with two, and picking one of them then left the panel with only that word. The panel reports its wake words, and the integration sets the selects whenever they differ, also after a change on the panel or on the PanelOS page.

### Panel app
- Slint 1.19.0 (before 1.18.1). Among its fixes: a text drawn once into a layer no longer stops updating when the text cache drops it, which caused a timer digit to stand still. The renderer keeps the PanelOS change for pictures at fractional positions (slow movement stays smooth); the other one, a layer of a removed page, is fixed upstream.
- The wander clock, the title marquee, the news crawl and a few smaller moving parts glide instead of stepping a pixel at a time; what stands still is drawn as sharp as before.
- The Home Assistant address (setup screen, Settings → Home Assistant) is typed on the full keyboard instead of the number pad, so a host name can be entered as well as an IP address (#119).
- "Change Home Assistant" on the pairing screen and on the screen shown while Home Assistant cannot be reached opens the address screen again, and "Change Wi-Fi" there opens the Wi-Fi settings; both did nothing before.

### Security
- The Home Assistant login token goes only to the address it was made for. A new address set on the panel keeps the login only when it is another of that Home Assistant's own addresses (Home Assistant names them over the existing connection); otherwise the old login is revoked and the panel pairs again. The WebSocket follows no redirects.
- Integration: a user who has not been shown to be the panel's own can no longer change which ESPHome device counts as the panel; a custom page's widgets sent from the panel are refused while "Allow editing on the panel" is off; new `panelos/ha_addresses` command.
- Sendspin: at most 8 connections, 4 of them from hosts not yet shown to be paired; the handshake must be done within 30 s; messages up to 96 KiB.
- Sound files: the lengths in a WAV header are bounded before anything is kept.
- The development echo-canceller dump records nothing while the microphone is muted.
- Build: dependencies only as locked, and the prebuilt Skia library only when its SHA-256 matches the pinned one.
- docs/security.md corrected and completed.

### Docs
- The install guide and the decisions say what `tools/build_image.sh` does with an image too big for the boot partition: it warns, and `tools/remove_android.sh` refuses to copy it.

## 0.0.8

**Upgrading from 0.0.7**: put the new UI bundle on the panel (`tools/build_ui_bundle.sh`, then `tools/install_bundles.sh <panel> ui`) and update the integration, then restart Home Assistant; the web bundle and the image stay as they are ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-007)).

### Several panels
- Several panels in one Home Assistant: each panel's ID is the short name it gets at installation. It is the PanelOS entry's Panel ID, `panel_id` in actions and messages, the ESPHome device and mDNS name, and part of its device names ("NSPanel Pro (kitchen)"). A panel without a name stays `nspanel-pro`, with all its devices and entities (#114).
- Settings → About shows the Panel ID; the PanelOS page's Add a panel fills in a panel that asks for its settings.

### Time
- The panel follows Home Assistant's time zone: clocks, the screensaver, alarms, timers, the calendar, to-do dates and notification times. A change in Home Assistant reaches the panel at once; before its first connection a panel uses Central European time (#112).

### Voice
- Do not disturb with voice answers not let through: the assistant still listens and answers on the screen, without its listening chime and without speaking, and a silent answer stays on the screen a little longer. The PanelOS page no longer shows a calls option (#113).
- A timer that starts ringing during a voice run is stopped at the run's end only by a stop phrase; any other sentence goes to the assistant. An English "stop" also counts when a speech recognition of another language writes it as it sounds (#13).
- Setting and cancelling a panel's alarms by voice answers and refreshes the PanelOS page (#109).

### Alarms, timers and stopwatch
- In dashboard mode a ringing timer or alarm, an open status screen, a critical alert and a doorbell's visitor view show over the dashboard until they end; before, they stayed hidden under it (#118).
- Switching off or deleting a snoozed alarm (on the panel, on the PanelOS page or by voice) ends its snooze; a snoozed alarm shows on until its snooze rings (#105).
- The alarm editor's sounds ring as they are named, and a sound picked on the panel stays after a change from Home Assistant.
- A timer's label takes at most 30 characters, on the panel and in the integration; a longer name is cut (#90).
- Stopwatch, nixie look: the hundredths change in every frame, a frame draws only what lights, Start after Reset begins at zero, and the tubes flicker only while the stopwatch shows (#78, #110). A running stopwatch keeps no other page drawing.

### Thermostat
- Every − / + press is one step from the value shown; a quick row of presses goes to the device as one value. A value the device does not report back within 30 s gives way to the device's real value (#53).
- Wall look: the drum counter shows the setting while the knob turns, and a turn is set however the touch ends; the ring lock holds on every thermostat page (#51).

### Music
- A player picked in Play on shows at once and stays; a player without a cover shows no cover of the one before; pausing with the turntable's arm stops the time at once (#49).
- Cassette: the keys and the volume sit clear of the page dots; the volume is held for half a second before it drags, the page does not turn meanwhile, and a tap sets the volume there; the half cassette's keys work (#35).

### Menus and settings
- A drag never changes a checkbox, a switch, a segmented control or a choice in a list, in every menu and settings page; only a tap does (#104).
- The settings list shows that it goes on: the last row shown fades out until the list reaches its end (#107).
- The thermostat's and the music page's buttons take taps, not drags.

### Pages and backgrounds
- The clock page takes every face, nixie, LCD quartz and twin-bell included (#106).
- Synthwave: every scene shows its dawn view in the morning, and a new sun position glides in; a scene picked on the panel shows at once, whichever page has the synthwave background (#117).
- Drawn weather scenes draw their still parts once into layers and nothing hidden; the synthwave palms come from one picture each (#81, #82).

### Home Assistant
- `panelos.show_view`: a camera view shows the camera given in `entity_id`; `seconds: 0` keeps the view until someone touches the screen; `home` shows the start page; weather, media and camera views come as a page of their own when the panel has none, and page views show over the dashboard too.
- The old Quick tiles option is gone from the setup and the Assistant mode options.
- The integration sets up a panel whose quick controls pages had more than eight tiles (#111).

### Security
- A panel's Home Assistant user is the one the panel reports over its encrypted ESPHome connection (the Panel user sensor); the integration accepts the panel's commands only from that user and administrators. A panel with an older app keeps the first user that connects, as before (#108).

### Connection and installation
- Wi-Fi takeover at installation reads each network saved in the stock firmware on its own (the one in use, else the first complete one); open and hidden networks and special characters work, WEP and enterprise networks are not taken over (#115).
- The roam check compares a network name's own bytes, so names with accents, emoji, quotes or spaces work (#68).
- `tools/build_ui_bundle.sh` builds the UI bundle and `tools/install_bundles.sh` puts the UI and web bundles on a panel; the install guide builds and installs both.
- The image fits the 32 MiB boot partition again, with about 1.2 MB to spare: its system files are packed with xz and FlatBuffers' compiler is left out. `tools/build_image.sh` prints the room left in the boot partition, or a warning when the image fits only the recovery partition (#116).

## 0.0.7

**Upgrading from 0.0.6**: put the new UI bundle (new fonts and pictures) and the new web bundle on the panel and update the integration, then restart Home Assistant ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-006)).

### Pages
- Every page kind can be on the list any number of times, each page with its own settings and data: music pages each on its own player, quick controls pages with their own tiles, a cameras page per door with its own doorbell, calendar and to-do pages with their own calendars and lists, clock, timers and notifications pages each in their own look.
- A look, an option or a player set on the panel goes to the page it was set on; a request that names a kind (a ring, `show_view`, the doorbell) goes to the page of that kind on screen, else the first.

### Menus
- No more bottom sheets: every picker and page settings menu comes out of what opened it, as an object of the look, each with its own motion. A tap beside a menu, its chip again or Done closes it; a look change reopens it as the new look's menu; leaving the page closes it.
- The quick shade's second step has a page row that opens the settings of the page on screen in its look's menu.
- Dropdown lists take taps and stay between the status bar and the bottom edge.

### Music
- "Play on" and the page's settings are menus of the look; long player names wrap.
- A pause holds the time shown; after Next or Previous the page never flips back to the old track; a player switch leaves nothing of the old player on the page.
- A flick across the time bar never seeks; the turntable's fader tells a flick from a tap.

### Thermostat
- The rooms, options and settings come out of each look as its own object.
- The dial's ring and the neon tube turn with the finger like the wall knob; a drag that starts on a ring or knob never turns the page.
- The remote's LCD clock follows the time format, and a tap on it switches 12H / 24H.
- The device chip says "No device" when the page has none.

### Timers, alarms and stopwatch
- The timers tab's menus are objects of its look; the grids show the four timers that end soonest; kitchen, hourglass and flip list every timer in chips and keep the round + whenever timers run.
- Whenever the tab comes into view, every timer runs from zero to where it stands in its look's way; a timer's time rolls its changed digits.
- A timer's label takes up to 60 characters; the keyboard counts them, shakes at the limit and keeps the end in view.
- Alarms can be added, edited and switched in every alarm look; the clock radio's preset keys add, switch and edit (hold) alarms, with a 12H / 24H switch on its body.
- Each alarm look rings in its own way; a snoozed alarm shows in the next-alarm line.
- Every stopwatch look lists its laps.
- The alarm and stopwatch tabs come into view in their look's way, like the timers tab.
- After a ring or a view shown for some seconds, the panel goes back to the page it was on, also from a temporary page.

### Calendar
- Every look has its own menus: the chip's picker (calendars shown or hidden, and the view in the plain look), settings, a day's list, the week's departures on the board, an event's details and an edit form with time drums in place.
- Events can be edited and deleted from the panel (calendars that allow it); a delete can be taken back for 5 s.
- Picking Day or 3 days in the view list works.
- Six-week months on the wall calendar end above the page dots.
- An event's details show its description in every look: without HTML, long links shortened to their host.
- The day, 3-day and week grids open on the current time and fit 8 to 18 on the screen; two fingers zoom the grid in and out. The 3-day view is today and the next two days.

### Cameras
- The page's settings are a card under the status bar (Picture, Show); the picture follows its setting (Fill the screen by default).
- Replies at the door: with a speaker at the door, the visitor window's microphone opens up to four replies; a tap has Home Assistant say one on that speaker in the chosen language.

### Notifications
- The settings open in each look's own menu with the look, the time format and, for the pager, its finish; in the plain look a tapped notification opens in the notification window's card.
- The pager's and the TV news clock turn exactly on the minute.
- The status strip runs under the status bar, which stays visible; its × closes it (a critical alert's strip has none); long titles wrap to two lines.
- The page lists the active status screens and critical alerts above the notifications.
- A status screen stays when its sensor is unavailable for up to 2 minutes (a reconnect, a restart).

### To-do
- The chip's list picker and the page settings are the look's own menus.
- A new item lands at the top of its list and opens in 250 ms; a ticked item stays struck through for 1.5 s, then folds away.

### Quick controls
- A long press shows a control's details in every look, including colour, colour temperature, effect and cover keys.
- Flight deck: painted group frames, automatic, off or custom, set in the integration; a colour light's lamp lights in its own colour at the throw, also after a restart.
- Mixing desk / flight deck: long names fit their tape or plate in smaller letters or two lines.
- Eight tiles a page; more go on another quick controls page (older pages with more are split when the integration starts).
- An on / off light's tile shows no level.

### Home and weather
- Editing a custom page on the panel (long press, lock, move, resize, remove, settings, add, background), switched on in the integration ("Allow editing on the panel"); the edit mode's menus are objects of the look.
- New widgets: Sensor, Timer, People and Details (wind, humidity, chance of rain, sunrise and sunset).
- The People widget shows Home Assistant's people, in as many rows as make the heads biggest; its people are chosen in its settings, in the integration and in the panel's widget menu (all ticked means everyone, also people added later).
- Glow Up in the background menu reads widgets without their own neon switch as the page draws them.
- People widget: each head shows the person's profile picture from Home Assistant ("Profile pictures", on by default); with "The ones away too", the people away are fainter inside a grey ring; its menu on the panel always offers every person.
- Weather details page: a background and weather widgets on the custom page's grid, edited the same way.
- Hourly and daily forecasts show as many cards as fit; the chance of rain reads on the light ground.
- Rain on the glass: drops on the glass over the photo backgrounds while it rains. Rain on the glass and Lightning are switches of the panel, on by default.
- Synthwave: cars drive on nine lanes; the Cars switch takes the cars off the road; the space scene changes by day, by night and at dawn; the timers' random scene is ready before the page opens and never changes on screen.

### Display and settings
- Time format (24-hour / 12-hour) for every clock time: on the panel's Display page, in the integration and on the looks' own keys; a change anywhere applies everywhere.
- Auto theme switches by the light in the room, by sunset and sunrise, or between set times; a change Auto makes by itself blends over 3 s.
- Wake distance near (30 cm), medium (40 cm) or far (45 cm), and a calibration started from the integration that shows how far the panel wakes.
- Child lock (a switch in Home Assistant): touches do nothing until the lock is held for 3 s; it locks again after a minute without a touch.
- The settings list opens Wi-Fi, Home Assistant, Display, Voice, Sound and About; a new Wi-Fi network is tried first and kept only when Home Assistant answers on it, otherwise the panel goes back to its network.
- Touch calibration has a Cancel button, and only touches near the point count.
- A press that moved a little no longer leaves the pages a few pixels off.

### Voice
- When a timer starts ringing during a voice run, the run's sentence stops the ring only when it is a stop phrase by itself; any other sentence goes on to the assistant.
- In the oscilloscope voice view "not understood" reads apart from the other states; the voice view measures the microphone only while it shows.
- Voice assistants can set, list and cancel a panel's alarms.

### Music Assistant
- Asking a panel for music by voice ("play Queen") plays on the player picked on its music page, or on the panel itself, as next, pause, stop and volume already did; a command that names a kind of device ("pause the TV") goes to Home Assistant's own handler. A command the chosen player cannot do gets Home Assistant's "not supported" reply; an unavailable player leaves it to Home Assistant; the media commands keep following the panel after reloads.
- The panel's sound keeps working whatever the length of a sound's last piece while Music Assistant plays. A host that has not paired with the panel can only pair: it cannot start, stop, clear or feed the music. A new Music Assistant connection starts the music's clock afresh, and a silent connection ends after 30 s.

### Connection
- When Sendspin music stalls (its buffer runs dry), the Wi-Fi roam check runs during the music and moves to an access point at least 10 dB stronger.
- Wi-Fi roaming can be switched off in the integration (on by default); the link watch keeps working.
- The connection log has wpa_supplicant's own link events: beacon losses, disconnects with their reason, connections; the roam check asks for the network by its real name.

### Security
- A panel's commands work only for the panel's own Home Assistant user (kept on its first connection) and administrators; the PanelOS page shows that user under Device → About, with Forget.
- Dashboard mode: the login token goes only to Home Assistant's own pages; other sites do not open in the web view.
- NTP from `pool.ntp.org` (with the next image).

### Home Assistant
- The integration's switches, segmented controls, weekday rows and checkboxes have the panel's jelly motion, with the mouse and with touch.
- Quick controls tiles are dragged into place by their handle, mouse and touch; the page list names each page's first tiles, cameras or calendars.
- The widget picker shows each widget with live content (clock, date, weather, forecasts, next event, music, sensors, people).
- The Voice section follows the satellite's wake words and shows option names instead of ids.
- The first click after the live screen's pause is no longer lost; the sound sheets' ⓘ bubbles open and close in place.
- A reload keeps the panel's last states and the 30 s reconnect grace.
- The calendar page keeps the calendars hidden on the panel; the cameras page card has Speaker at the door, up to four replies and their language.
- HACS and the Marketplace install the integration from `panelos.zip` on the release (2 MB) instead of the whole repository.

## 0.0.6

**Upgrading from 0.0.5**: put the new UI bundle on the panel and update the integration, then restart Home Assistant ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-005)); the image and the web bundle stay as they are.

### Voice
- A ringing timer stops only on a stop word or a short stop phrase; a one-word fragment of a conversation no longer stops it. Speech over the ring counts from 8 dB over its echo.
- After the wake word, listening ends when nobody speaks within 5 s.
- The voice view keeps the microphone level and trace live while it shows; the comic answer waits until the thinking is over, and its bubbles stay layers over the swaying halftone.
- The integration's wake word rows show and set what the satellite really listens for, by name.

### Music Assistant
- The panel is a Sendspin player: Music Assistant finds it, pairs with it through Home Assistant and plays on it, with no setup. The music plays under every other sound and pauses while the assistant listens.
- One volume: Music Assistant's volume of the panel is the panel's own.
- An app restart tells Music Assistant first, so it connects again as soon as the app is back.
- The music page lists the panel itself first; the player picker opens at the top of its list every time.
- Music by voice with no setup: Home Assistant's own media commands (next, previous, pause, resume, volume, mute; in every language it has, in many variations) said to the panel act on the player chosen on its music page. Previous by voice goes to the previous track, not to the start of the current one.
- Music commands said to the panel can follow the player picked on its music page or always use the panel itself (Voice page: Music commands; default: the selected player). The panel reports its picked player; voice setups ask the integration (`hass.data["panelos"]["voice_player"]`).

### Connection
- The Wi-Fi roam check also finds access points that hide their network name (it asks for the network by name).
- A connection log on the persistent partition: Home Assistant sessions ending and coming back, roam checks with the access points they saw, moves and reconnects, with the local time ([docs/app.md](docs/app.md#connection-start-and-outages)).
- The integration keeps the panel's entities (all but the restart and reboot buttons) with their last state for 30 s through a short drop or an app restart instead of turning them unavailable.
- Illuminance is reported from a change of 5 lx, at most once in 10 s, and again every 10 minutes.

### Status bar, shade, sheets, pages
- The wake hint takes the whole room when there is no mark (with marks it ends just before them) and follows a mute at once; the speaker mark leaves when its tap brings the volume back; the bell counts unread notifications only.
- A pull that starts on a mark opens the shade. Leaving a page closes its sheets, the page dots never lie over a sheet, and a sideways drag on a sheet neither turns the page nor taps a row.
- A dropdown opens upwards when it would not fit below.
- The theme change crossfades the whole screen.
- After a ring, or a view shown for some seconds (`panelos.show_view`), the panel goes back to the page it was on.
- A reload or the dashboard coming on screen shows the loading screen first, never a white web page.
- Settings: the storage page sits under the status bar; a row's value takes the rest of the row.

### Pages
- A page out of sight stands still: clocks, nixie glow and news crawls run only while their page is on screen (before, a clock on another page kept every page redrawing 30 times a second); the synthwave scene's cars and palms are planned only while a scene is on screen (before, a synthwave timers page on the list redrew every page once a second).
- Timers: the synthwave look's running time no longer stutters every second (only the digits that change are drawn again), +1 min with two synthwave timers, the last minute in the alert colour, the ringing screen in the timer's colour, the timers page's own synthwave scene (or a random one every time); the new-timer view over running synthwave timers keeps the scene under a veil.
- Stopwatch: one lap button (the flag) and the lap list in the nixie look, which now runs at ~45 fps instead of ~9.
- Clocks: only the colon, the second hands and the seconds line move (30 fps); a still clock stays still. Calm clocks: when nobody has been near and nothing was asked of the panel for 10 minutes, every clock's colon turns gradually over 5 s from breathing into a plain step, bright one second and dim the next, and the seconds tick once a second (one frame a second instead of 30); a touch, an approach or a request from Home Assistant brings the breathing back, gradually over 2 s. Screensaver faces nixie, LCD and twin-bell from the integration.
- Music: transfer and group buttons in both themes, an info bubble in the player picker, the cover options in the music sheet, no thumbs on the sliders at rest, a vertical drag across the time bar no longer seeks, the half cassette's volume bar works, the turntable's volume fader jumps to a tap and follows a drag from where it is; a start after a pause no longer shows paused for a moment with the time jumping back, and the panel's own player shows playing while Music Assistant plays on it.
- Thermostat: quick presses count one by one, the remote's clock runs, the swing labels make room, the wall look's knob turns with the finger like a real knob (relative, with its detents) and sends the target when the finger lifts.
- Quick controls: channels and levers centred for any count, labels fall back to the whole name, a light's effects in a dropdown, the deck's lamp in the light's own colour; the flight deck has a label field in the integration.
- Calendar: the top-right chip names the calendar. To-do: one list picker (the chip).
- Notifications: the fridge note shows in the first window; the pager window steps on a swipe, and the pager's finish changes without an app restart.

### Integration page
- A sheet slides in once: an ⓘ or any other change inside it no longer replays its entrance in the narrow layout.
- The ⓘ buttons in the sound sheets open their bubbles.
- The layout editor draws the page's own background until the panel's picture of that page arrives.
- A new critical alert's test waits until something that starts the alert is chosen.
- The panel's live screen stops on its last picture after a minute without use of the page and goes on with the next use (only while the page is the active window; making it active counts as use).

## 0.0.5

**Upgrading from 0.0.4**: update the panel and the integration together ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-004)); the new interface runs from the UI bundle and the web bundle ([docs/app.md](docs/app.md#build-run-develop)).

### A new interface on the GPU

- **Drawn on the GPU**: Skia on OpenGL ES (Mesa Panfrost) through GBM, with page flips; the app and the pictures and fonts of its pages come as a UI bundle, and the image's own app takes over when the bundle is missing.
- **Pages side by side without an end**: a status bar with the wake hint and one centred group of marks (microphone off, speaker off, timers, the bell), page dots that stick together and tear during a swipe, the timer island with each running timer's ring, temporary pages for what the list lacks.
- **Quick shade in two steps**: brightness with automatic brightness, volume, tiles (microphone, theme, do not disturb, screen off), what runs now (timers, the newest notifications); the settings list behind the PanelOS mark (Wi-Fi, Home Assistant, display, voice, sound, storage, touch calibration, restart).
- **One control set** with the PanelOS page: segmented controls, dropdowns, switches, check boxes, sliders with a value bubble, buttons; every sheet follows the finger, and tall ones open at medium height and go up to full.
- **Light, dark and automatic**, changing smoothly; the PanelOS palette, type and mark everywhere.

### Pages and their looks

- **Custom page**: widgets on a 4 × 4 grid (clock, date, weather now, next event, forecast curve, hourly and daily forecast, music) over a living weather background (photos, drawn scenes, a line drawing, a plain ground) or a synthwave night drive with neon letters and cars; several custom pages, each with its own background and widgets.
- **Clock faces**: digital, big digits, round, square, minimal, numerals, wandering, split-flap, the time in words, nixie tubes on a walnut plinth, an LCD quartz watch and a twin-bell alarm clock; on the clock page, as a widget and on the screensaver.
- **Weather**: cards, or a living photo of the sky as it is now.
- **Music**: plain with the cover behind, full cover, a turntable (arm to seek), a cassette and half a cassette; player picker, moving music to another player, grouping.
- **Timers, alarms and a stopwatch**: plain, kitchen timer, hourglass, synthwave and flip clock looks; the stopwatch as a chronograph, a timing tower, an LCD sports watch or nixie tubes; the alarms as a twin-bell clock, a sunrise, a clock radio or a 24-hour dial; a sheet per timer (+1 min, pause, cancel), alarms with days, label and sound.
- **Thermostat**: a dial, a remote control, a wall thermostat and a neon one; room by room, with fan, swing and presets.
- **Quick controls**: tiles with a details sheet, a mixing desk with faders and meters, a flight deck with toggle levers and lamps.
- **Cameras**: one big or all of them; the doorbell wakes the panel with the visitor on screen and, with a lock, hold to open.
- **Calendar**: agenda, day, three days, week and month, a departure board, a tear-off calendar and a wall calendar written in pen; event details from every view.
- **To-do lists**: plain, a shop receipt, a terminal, label tapes and a notepad in handwriting; adding with a description and a due date, ticking and unticking, several lists.
- **Notifications**: a list, fridge notes, a pager and the evening news.
- **Every look moves in its own way**, with small motions across every page.

### Over the pages

- **New notifications** in a window in the notifications page's look: several in one window, OK marks read, Dismiss removes; kept for a while or until answered.
- **Status screens and critical alerts** from the integration's rules: in their own colour, folded into a strip; a critical alert sounds until held.
- **Do not disturb** with what it lets through; the **screensaver** inside its window (dark room, times, sunset to sunrise, always), never while a timer runs.
- **Voice view** in four looks (plain, terminal, comic, oscilloscope): listening, listening for more, not understood, thinking, the answer typed as it is spoken; the oscilloscope draws the sound itself.
- **Keyboard** with accented letters on a long press, Latin and Cyrillic letters, a capital at the start.

### Voice, timers and sound

- **Timers live in Home Assistant**: started and changed on the panel or by voice from any device of the house (the panel named by its room), the same timers everywhere.
- **A spoken stop over a ringing timer or alarm**: the panel hears its own Stop and the wake words and checks short phrases with speech recognition, outside any conversation.
- **Sounds**: timers, alarms and critical alerts ring with a chosen sound (the panel's own, uploaded ones, or music from Music Assistant for alarms, rising from quiet).
- **The panel is a media player** in Home Assistant (music and announcements streamed to its speaker).

### Home Assistant

- **The PanelOS page rebuilt**: every panel with its live screen beside its settings; pages in swipe order with each look shown as the panel draws it, options per page, a widget editor with sizes and styles, alerts and status screens shared by all panels, voice, display, device, copy settings to other panels, add a panel; wide, medium and phone layouts, explanations behind (i) buttons.
- **PanelOS notifications**: a notify entity per panel and the `panelos.notify` action (title, message, icon, level, a picture, up to three buttons that fire `panelos_notification_action`, until answered).
- **Voice tools** for agents that use the Assist API: start, cancel and list a panel's timers by its room.
- **Sounds and alarms** on the page: a sound picker with listening, uploads (MP3, WAV, OGG, FLAC), the panel's alarms.
- Own critical alerts started by a device or an automation (`panelos.critical_alert`, `panelos.clear_critical_alert`); status screens started by automations.

### Connection

- Keep-alive with Home Assistant every second and a link watch that reconnects a link that says connected but carries nothing.
- The last settings from the integration are kept on the panel and used at start.
- Roaming also judges the link's quality and avoids a poor access point for two hours; Wi-Fi power save always off.

## 0.0.4

**Upgrading from 0.0.3**: the integration is now `panelos` instead of `nspanel_pro`. Write the new image to the panel, install PanelOS in Home Assistant, remove the old NSPanel Pro integration and its `custom_components/nspanel_pro` folder, restart Home Assistant and add PanelOS ([docs/home_assistant.md](docs/home_assistant.md#upgrading-from-003)).

### Home Assistant

- **The panel is a device of its own**: the integration is now `panelos` ("PanelOS") and adds the panel as a device (maker PanelOS, model NSPanel Pro 86 Gen1) with the display, the settings and the sensors. The panel reports them over its own Home Assistant connection (`panelos/report`) and takes the commands back on its subscription. The ESPHome device keeps the voice satellite (volume, microphone, wake word sensors), is named "NSPanel Pro Voice" and is shown as connected via the panel's device. Entities that were on the ESPHome device keep their entity ids, history and settings.
- Integration options as a menu: Dashboard mode (dashboard, header, sidebar), Assistant mode, Sensor reporting.
- **PanelOS page in the sidebar** (administrators), in the PanelOS look: all settings of a panel beside a live picture of its screen, the card resources it loads, its device facts; the sidebar icon is the PanelOS mark.

### Dashboard mode

- **Smooth scrolling**: while the dashboard is all there is on the screen, the browser draws straight into the display's buffers on the GPU and the display flips to them; no read-back, no copy, no drawing on the CPU. A frame reaches the screen in about 20 ms instead of 50, swipes run at 38–56 frames per second instead of 14–25.
- **Faster loading**: card resources the dashboard shown does not need are not loaded on the panel, worked out again whenever the dashboard changes (integration option, on by default; resources can be kept); about a quarter less load time on a dashboard with 35 resources.
- **Loading screen**: a PanelOS loading animation while a dashboard loads, covering Home Assistant's start-up, and the dashboard fades in once its cards and icons are there; it can be switched off (integration option).
- **Size**: dashboards can be drawn smaller or larger (50–150 %).
- **Pull to refresh**: pulling the dashboard down reloads it, as in a phone's browser, when the content is at its top; the top edge stays the swipe to the settings.
- Noto Sans as a second font in the web view: card texts no longer show boxes for characters such as Mushroom's separator.
- Dashboard mode is a secondary function next to the assistant; the docs say what a dashboard for the panel should look like (light and simple).
- **Home Assistant dashboards in a web view**: WPE WebKit on the GPU (Panfrost), logged in as the panel's own user like the Home Assistant apps, custom cards included; header and sidebar can be hidden. A swipe down from the top edge opens the settings. The browser is a separate SquashFS bundle on the persistent partition; without it the panel shows its native dashboard.

### Brand

- PanelOS has its own look: the mark (P in Morse, the red dots and the dashes), the logo, the Morse pattern, guidelines and a kit with icons, logos, a start-up film and its sound (`branding/`).

### Installation

- **Removing the stock Android** (optional install step 14, `tools/remove_android.sh`, over Wi-Fi, panel closed): PanelOS is copied to the boot partition, so a normal boot and the test-boot safety net start PanelOS instead of Android, and the old userdata partition (about 3.5 GiB) becomes `/mnt/data` for larger content. The way back writes the stock partitions from the backup (restore guide, case D). Tried on one panel (the way back not yet).
- e2fsprogs in the image (`mkfs.ext4`, `e2fsck`); `tools/build_image.sh` warns when the image would not fit the boot partition.

### Fixes

- Touch: the touch controller sends frames with a stale status byte while a finger rests and at the edges; the driver dropped them, so corners seemed insensitive and a long press did not register. The driver now reports them as the touch they are, paces them and ignores the repeat the controller sends after a release. Measured: 36 of 36 points at the first touch, corners included, no ghost touches (docs/devices/nspanel-pro-86/hardware.md).
- Touch test view for development (`/tmp/nspanel-touch-test`): nine points, each touch logged with its distance from its point.

## 0.0.3

### Security

- **Encrypted ESPHome API**: Home Assistant gives the panel a key right after adding it (as with ESPHome devices) and connects encrypted from then on; plaintext and other keys are refused. Only Home Assistant's address may connect (`api_allow` in `app.json` adds more).
- The API checks frame sizes, keeps at most three connections, and a malformed message ends only its own connection. A voice run streams the microphones for at most 30 s; conversation events only count while the panel's own run is going on.
- Audio is fetched only from Home Assistant's host, without redirects, with limits on size, format and length; one announcement at a time. The login token goes only to Home Assistant itself; logging out revokes it.
- mDNS answers only the panel's own network; the login web server stops after pairing; camera images are checked for size; only installed wake word models can be activated.
- SSH: root logs in with the key only (password locked); the host key is kept on the persistent partition, and the guides check it instead of ignoring it.
- Kernel and network settings: kernel addresses hidden from unprivileged users, no ICMP redirects or source routing.
- Build: kernel and Buildroot at fixed commits, wake word models checked against SHA-256 sums.
- Integration: `show_view` and `show_message` for administrators and automations only, message lengths limited.
- `docs/security.md`: what is protected, how, and the development aids that stay on for now.

### Voice

- **Long answers without gaps**: a streamed answer starts once 0.8 s of audio is in (at most 1.5 s), so a wait of up to about 0.8 s in Home Assistant's stream no longer cuts the speech; the answer starts up to 0.8 s later.
- The conversation stays on the screen until the answer has been spoken (Home Assistant ends the run when the speech starts).

### First start and discovery

- **Setup screen on the panel**: Home Assistant found on the network (mDNS) or its address typed on a keypad; the panel checks that Home Assistant answers there, saves it and shows the pairing QR code. No SSH needed for the first setup.
- **mDNS announcement** of the ESPHome API (`_esphomelib._tcp`), like any ESPHome device: Home Assistant discovers the panel and keeps its address up to date (inside one network segment). Built into the app, no system service.

### Power cuts and outages

- The panel keeps trying for good when Home Assistant or the network is away, and comes back by itself without a restart: retries every 0.5 s right after the start, then every 5 s without network and every 10 s at most while Home Assistant does not answer.
- A vanished Home Assistant is noticed within about 30 s; failures are logged once per cause instead of on every try.
- Clear status: "Waiting for the network…" or "Home Assistant not reachable, retrying…".
- No 1970 time on the screen: `--:--` until NTP or Home Assistant has set the clock.
- NTP starts whenever Wi-Fi gets an address, however late, and restarts if it exits.
- Assistant mode: the media card stays hidden until its first state arrives.

### Wi-Fi

- **Back to the nearer access point**: wpa_supplicant changes the access point only when the link breaks, so after an access point outage the panel stayed on a farther one for hours. Now, about every 30 minutes and only while the panel is idle (no voice run, no sound, no ringing timer), it scans and moves to an access point of the same network that is at least 10 dB stronger. There is no scan at -49 dBm or better (the thresholds of ESPHome's `wifi.roam`). The move is one-shot: the panel is never tied to one access point. One log line per check.
- wpa_supplicant logs connections, disconnections and access point changes to the system log (syslog support turned on in Buildroot, `-s`). `tools/build_image.sh` rebuilds wpa_supplicant once in an older Buildroot output directory.

### Display

- **Light and dark theme by the light sensor** from the first start, the setup screen included: dark below 10 lx, light above 30 lx, a change only after 10 s, so it does not flicker at dusk.
- **Brightness scale** even in perceived brightness, from 0.8 % (night) to 100 %, for automatic and manual brightness; in the evening (about 50 lx) the panel is now noticeably dimmer than before.
- **Smooth brightness changes**: fades every 20 ms instead of steps twice a second; the backlight has 1000 levels instead of 256.
- **Wake on approach works**, from about 40–45 cm: the proximity sensor runs at its most sensitive gain, 11.84 ms integration time and the IR LED at full power (at the driver's defaults it read 0). The threshold is the signal of a hand at 45 cm from a distance curve measured with a ruler, or 5 times the measured noise if that is more; a slow approach and a hand held just below the threshold do not raise it. The Presence entity uses the same detection.

### Home Assistant

- **Fewer database writes**: illuminance, SoC temperature and Wi-Fi signal are sent only after a set change instead of every minute's reading: light by 15 % of the last value sent (at least 5 lx), temperature by 1 °C and signal by 3 dB on five-minute averages. Each step can be set finer or coarser in the integration's options (**Sensor reporting**), with an explanation of what it means.
- The integration's options open with a choice between **Assistant mode** and **Sensor reporting**.

### Boot

- **Packed kernel**: the boot image is about 30.5 MB instead of 41 MB and fits the 32 MiB `boot` partition, the base for A/B updates. The chain loader unpacks it with caches on in about 1 s; the boot time stays the same.

## 0.0.2

### Boot

- **Super fast boot**: about 12 s from power on to the dashboard (stock firmware: about 53 s). The stock bootloader phase dropped from about 45 s to about 2.5 s.
- **PanelOS logo in the bootloader**: the stock U-Boot shows `assets/bootlogo.bmp` (the first frame of the boot animation) at the brightness of the animation.
- **Chain loader** in front of the kernel (`tools/chainload/`, packed by `tools/arm64_chain_pack.py`): the stock U-Boot gets the stock device tree, the kernel its own one, with the memory layout, command line, initramfs location and serial number carried over.
- **Watchdog**: the chain loader starts the SoC watchdog and the kernel feeds it; a boot that hangs early resets the panel by itself.
- The backlight starts at 180 (bootloader, kernel and boot animation alike), no jump in brightness.

### Panel app

- The UI takes over the display only when it has current content: the clock is set and the first Home Assistant states are in. The boot animation shows the wait.
- The clock comes from Home Assistant until NTP has set it, so it is right on the first screen, also on networks without internet access.
- While the network is not up yet, the Home Assistant connection is retried every 0.5 s instead of with a growing delay.
- Voice satellite: new sensors Wake level, Wake SNR and Wake score, sent with every wake word before the voice run, so Home Assistant can let the satellite that heard best answer.

### Install and build

- The build now takes the stock device tree from a panel backup (`resource` partition, `tools/make_uboot_dtb.sh`); the install guide backs up the panel before the build (steps 5–7 reordered).

### Documentation

- `docs/hardware.md`: the Zigbee module (EFR32MG21, EmberZNet 6.10.1 NCP, EZSP 8, Gecko Bootloader 1.12 with serial XMODEM upload) and the SoC console (UART2 TX on GPIO1_D2 and GPIO2_B4, not broken out to any pad).
- `docs/bringup.md`: chain loader, watchdog and boot times; `docs/decisions.md`: the stock-device-tree decision.

## 0.0.1

First version.

### System

- Mainline Linux kernel (7.3) trimmed to the board (17.8 MB Image) and a Buildroot root filesystem as initramfs, in the panel's recovery partition; the stock firmware and U-Boot stay untouched.
- Kernel patches: a panel descriptor for the Sitronix ST7701S display and CST226SE support in the Hynitron touch driver. Wi-Fi with rtw88 (RTL8723DS), audio through the RK809 codec, the PDM microphones, light and proximity sensor (STK3310).
- Default boot into PanelOS through the stock U-Boot's bootloader message (`nspanel-bootmode open | android | status`); one-shot test boots that fall back to the stock firmware without network (`S41testboot`).
- Settings, Wi-Fi configuration and the Home Assistant login on a persistent partition; Wi-Fi recovery by rebinding the SDIO controller.
- Boot animation from the first second of user space (`tools/splash/`, `nspanel-splash`); the UI comes as soon as Wi-Fi is up.

### Panel app (Rust + Slint, drawn straight to DRM/KMS)

- Native Home Assistant dashboard from a dashboard chosen for the panel: tiles, entities, headings, thermostat, media control, camera, weather, glance and gauge cards; tabs for several views; live states for exactly the dashboard's entities; dashboard edits appear at once.
- Control by tap; details layers for lights (brightness, colour temperature, colour), shutters, climate and media.
- Camera snapshots through Home Assistant, about 1 frame/s, full screen on tap.
- Pairing by QR code (Home Assistant's own login, OAuth), no token typing.
- Themes (dark, light, auto), settings screen, screensaver (clock or screen off), automatic brightness from the light sensor, wake on approach.
- Assistant mode: smart-display home screen with clock, weather and forecast, media card and quick tiles; weather, media, conversation, message and camera layers.

### Voice satellite (ESPHome native API)

- On-device wake words (microWakeWord: Okay Nabu, Hey Jarvis, Hey Mycroft, Alexa and experimental ones), selectable from Home Assistant; an internal "stop" model while the panel speaks or a timer rings.
- Assist pipelines, echo cancellation (WebRTC AEC3) while the speaker plays, so the wake word works during an answer too.
- Follow-up listening; an empty follow-up ends after 5 s.
- Timers with a full-screen alarm (stopped by "stop" or a short sentence without the wake word), announcements, volume and microphone mute.

### Home Assistant

- The panel is an ESPHome device for Home Assistant's built-in integration: settings and sensors as entities (screen, dashboard, theme, brightness, volume, illuminance, SoC temperature, Wi-Fi signal, presence and more).
- Optional integration `custom_components/nspanel_pro` (Home Assistant Marketplace, HACS or manual): assistant mode settings, `show_view` and `show_message` actions.

### Install and tools

- Install over Wi-Fi ADB from the rooted stock firmware, no opening the case (`tools/flash_recovery_adb.sh`); updates from a running PanelOS over SSH (`tools/flash_recovery_ssh.sh`).
- Backup of all stock partitions (`tools/backup_partitions.sh`) and restore paths, including the USB rescue mode (`docs/restore.md`).
- Step-by-step install guide for Windows (WSL), Linux and Mac (`docs/install.md`).
