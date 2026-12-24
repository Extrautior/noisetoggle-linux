#!/bin/bash
# Runs as root in a CachyOS container: builds both packages, installs them as
# a user would, then runs the end-to-end test.
set -euo pipefail
pacman -Syu --noconfirm --needed base-devel git rust sudo pipewire pipewire-pulse pipewire-audio wireplumber \
  libpulse dbus kwin xorg-xwayland mesa vulkan-swrast wine mingw-w64-gcc mpv ffmpeg ttf-dejavu noto-fonts \
  python-evdev python-dbus python-gobject python-numpy python-pillow >/tmp/pacman.log 2>&1 || { tail -40 /tmp/pacman.log; exit 1; }
id tester &>/dev/null || useradd -m tester
echo 'tester ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/tester
mkdir -p /cache /artifacts
chown -R tester /cache /artifacts
cp -r /src /home/tester/noisetoggle && chown -R tester /home/tester/noisetoggle
if ! ls /cache/openxlr-*.pkg.tar.zst &>/dev/null; then
  sudo -u tester bash -c 'cd ~ && git clone -q https://aur.archlinux.org/openxlr.git && cd openxlr && PKGDEST=/cache makepkg -s --noconfirm' >/tmp/openxlr.log 2>&1 || { tail -60 /tmp/openxlr.log; exit 1; }
fi
pacman -U --noconfirm /cache/openxlr-*.pkg.tar.zst
sudo -u tester bash -c 'cd ~/noisetoggle && { [ -f Cargo.lock ] || cargo generate-lockfile; } && cp Cargo.lock /artifacts/ && cargo clippy --all-targets -- -D warnings && PKGDEST=/artifacts makepkg -s --noconfirm'
pacman -U --noconfirm /artifacts/noisetoggle-0*.pkg.tar.zst
udevadm verify /usr/lib/udev/rules.d/70-noisetoggle.rules
sudo -u tester noisetoggle --preview /artifacts/popup.png
chmod 666 /dev/uinput
export XDG_RUNTIME_DIR=/run/user/$(id -u tester)
install -d -m700 -o tester "$XDG_RUNTIME_DIR"
sudo -u tester env XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" HOME=/home/tester dbus-run-session -- python -u /src/ci/e2e.py
