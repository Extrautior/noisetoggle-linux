# NoiseToggle for Linux

The volume wheel part of [NoiseToggle](https://github.com/Extrautior/NoiseToggle), for CachyOS and other Arch systems with KDE Plasma. [OpenXLR](https://github.com/emaspa/openxlr) takes the place of Elgato Wave Link.

- Turn the headset wheel and the channel of the app you are using gets louder or quieter. The rest stays as it is.
- Press mute to choose another channel by hand: turn to pick it, press again, turn to change it.
- A small popup shows the channel and its volume, also above fullscreen games.
- The tray menu lists the running apps. Pick a channel for each one there.
- Windows games started through Steam, Proton or Wine go to the Game channel by themselves.

## Install on CachyOS

1. Install OpenXLR. It is built on your computer, which takes a few minutes.

   ```sh
   paru -S openxlr
   ```

2. Download `noisetoggle-…-x86_64.pkg.tar.zst` from the [latest release](https://github.com/Extrautior/noisetoggle-linux/releases/latest) and install it:

   ```sh
   sudo pacman -U ~/Downloads/noisetoggle-*.pkg.tar.zst
   ```

3. Start the mixer, now and at every login:

   ```sh
   systemctl --user enable --now openxlr-daemon
   ```

4. Open **OpenXLR** from the application menu and pick your headset as the monitor output.

5. Test the wheel. Turn it when asked:

   ```sh
   noisetoggle --check
   ```

6. Start **NoiseToggle** from the application menu. After this it starts at login.

## Tray menu

| Entry | What it does |
|---|---|
| Running apps | Shows the channel of each app and lets you change it. OpenXLR remembers the choice. "Leave alone" keeps the app out of the mixer. |
| Wheel follows the focused app | Off: the wheel stays on one channel until you press to choose another. |
| Change only that app, not its channel | Two apps in one channel keep separate volumes. |
| Skip silent channels | Choosing by hand only stops at channels that are playing. |
| Volume step, Mix, Popup screen | As named. |

Settings are in `~/.config/noisetoggle/settings.toml`. Set `wheel_devices = ["part of the name"]` there to use only certain devices, or to use the volume keys of a normal keyboard.

## If something does not work

- **`noisetoggle --check` finds no wheel.** Unplug the headset receiver and plug it in again, so the new permission applies. If that does not help, restart.
- **The wheel changes the wrong channel.** An app that is not playing through OpenXLR cannot be matched, and the loudest channel is used instead. Look for the app in the tray menu.
- **The wheel changes the normal system volume.** OpenXLR is not running. NoiseToggle gives the wheel back to the desktop until it is.

## How it works

The wheel's input device is taken over so the desktop does not change the system volume too. Its other keys, such as play and pause, are passed on. The included permission rule covers volume wheels and media keys only; NoiseToggle has no access to what you type. A small script in KWin reports which window has the focus, and PipeWire tells which channel that window plays into.

Every change is tested on CachyOS with KWin, PipeWire, OpenXLR, a Windows test program under Wine and a virtual wheel: see [`ci/`](ci).

To build it yourself, run `makepkg -si` in this folder.

MIT license.
