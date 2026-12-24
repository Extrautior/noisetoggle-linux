# NoiseToggle for Linux

Volume channels for your apps, and a volume wheel that follows the app you are using. For CachyOS and other Arch systems with KDE Plasma. It is the Linux version of the wheel part of [NoiseToggle](https://github.com/Extrautior/NoiseToggle).

- Turn the headset wheel or keyboard knob and the channel of the app you are using gets louder or quieter. The rest stays as it is.
- Press mute to choose another channel by hand: turn to pick it, press again, turn to change it.
- A window shows the channels. Drag an app to another channel, or click it to choose one.
- A small popup shows the channel and its volume, also above fullscreen games.
- Games, voice chat, music players and browsers go to their own channel by themselves.

It works with [EasyEffects](https://github.com/wwmm/easyeffects), and also without it. NoiseToggle only sets each app's own volume in PipeWire, before the sound reaches the effects. No audio passes through NoiseToggle.

## Install on CachyOS

1. Download `noisetoggle-…-x86_64.pkg.tar.zst` from the [latest release](https://github.com/Extrautior/noisetoggle-linux/releases/latest) and install it:

   ```sh
   sudo pacman -U ~/Downloads/noisetoggle-*.pkg.tar.zst
   ```

2. For an equalizer, surround or microphone effects, install EasyEffects too:

   ```sh
   sudo pacman -S easyeffects
   ```

3. Test the wheel:

   ```sh
   noisetoggle --check
   ```

4. Start **NoiseToggle** from the application menu. After this it starts at login, in the tray.

**Coming from version 0.1?** OpenXLR is no longer used. Quit NoiseToggle, install the new version and remove OpenXLR if nothing else needs it. Channels start at their defaults.

## Channels

A channel is a volume shared by its apps. The first ones are Game, Voice Chat, Music, Browser and System; add, rename or remove them in the window. An app keeps its channel and its own volume after a restart. The wheel never changes apps in **No channel**.

The tray icon opens the window. Its menu has the running apps and the settings too.

Settings are in `~/.config/noisetoggle/settings.toml`, channels and apps in `channels.toml` next to it. Set `wheel_devices = ["part of the name"]` to use only certain wheels or knobs. Without that line, all of them work.

## If something does not work

- **`noisetoggle --check` says to quit NoiseToggle first.** Quit it from the tray menu, then try again.
- **`noisetoggle --check` finds no wheel.** Unplug the headset receiver or keyboard and plug it in again, so the new permission applies. If that does not help, restart.
- **An app is in the wrong channel.** Drag it to the right one in the window. NoiseToggle remembers it.
- **The wheel changes the normal system volume.** NoiseToggle is not running, or the sound system is not. It gives the wheel back to the desktop until the sound system answers.

## How it works

The wheel's input device is taken over so the desktop does not change the system volume too. Its other keys, such as play and pause, are passed on. The included permission rule covers volume wheels and media keys only; NoiseToggle has no access to what you type. A small script in KWin reports which window has the focus, and PipeWire tells which app that is.

Changes are tested on CachyOS with KWin, PipeWire, a Windows test program under Wine and a virtual wheel: see [`ci/`](ci). EasyEffects is not part of that test.

To build it yourself, run `makepkg -si` in this folder.

MIT license.
