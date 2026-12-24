#!/bin/bash
# Stages of the CachyOS test, each run as root in its own container:
#   lint     lint and unit-test NoiseToggle
#   package  build its package
#   openxlr  build the OpenXLR package from the AUR
#   desktop  install both as a user would and run the end-to-end test
set -euo pipefail
quiet() { "$@" >/tmp/step.log 2>&1 || { tail -60 /tmp/step.log; exit 1; }; }
packages() { quiet pacman -Syu --noconfirm --needed "$@"; }
user() {
  id tester &>/dev/null || useradd -m tester
  echo 'tester ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/tester
  chown -R tester "$@"
  # CachyOS tunes builds for the processor they are built on. These packages
  # run on others: the next test machine, and the computers of users.
  cat > /home/tester/.makepkg.conf <<'CONF'
CFLAGS="-march=x86-64 -mtune=generic -O2 -pipe -fno-plt"
CXXFLAGS="$CFLAGS"
RUSTFLAGS="-C target-cpu=x86-64"
CONF
  chown tester /home/tester/.makepkg.conf
}
case "$1" in
lint)
  packages base-devel git rust sudo
  user /cache
  cp -r /src /home/tester/noisetoggle && chown -R tester /home/tester/noisetoggle
  sudo -u tester bash -euc '
    cd ~/noisetoggle
    export CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/cache/target
    cargo clippy --all-targets -- -D warnings & lint=$!
    CARGO_TARGET_DIR=/cache/target-test cargo test
    wait $lint'
  ;;
package)
  packages base-devel git rust sudo pipewire dbus fontconfig hicolor-icon-theme ttf-dejavu noto-fonts
  user /artifacts /cache
  cp -r /src /home/tester/noisetoggle && chown -R tester /home/tester/noisetoggle
  sudo -u tester bash -euc '
    cd ~/noisetoggle
    export CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/cache/target
    [ -f Cargo.lock ] || cargo generate-lockfile
    cp Cargo.lock /artifacts/
    # OpenXLR is needed to run the program, not to build it. The lint stage
    # runs the unit tests.
    PKGDEST=/artifacts makepkg -d --nocheck --noconfirm'
  grep -q "target-cpu=x86-64\b" <(sudo -u tester bash -c "source /etc/makepkg.conf; for f in /etc/makepkg.conf.d/*.conf; do source \$f; done; source ~/.makepkg.conf; echo \$RUSTFLAGS")
  cd /tmp && tar -xf /artifacts/noisetoggle-0*.pkg.tar.zst usr/bin/noisetoggle
  sudo -u tester /tmp/usr/bin/noisetoggle --preview /artifacts/popup.png
  ;;
openxlr)
  packages base-devel git sudo
  user /cache
  quiet sudo -u tester bash -euc 'cd ~; git clone -q https://aur.archlinux.org/openxlr.git; cd openxlr; PKGDEST=/cache makepkg -s --noconfirm'
  ;;
desktop)
  packages sudo pipewire pipewire-pulse pipewire-audio wireplumber libpulse dbus kwin xorg-xwayland xorg-xdpyinfo mesa \
    vulkan-swrast wine mingw-w64-gcc mpv ttf-dejavu noto-fonts procps-ng \
    python-evdev python-dbus python-gobject python-numpy python-pillow
  user /artifacts
  quiet pacman -U --noconfirm /cache/openxlr-*.pkg.tar.zst /artifacts/noisetoggle-0*.pkg.tar.zst
  udevadm verify /usr/lib/udev/rules.d/70-noisetoggle.rules
  chmod 666 /dev/uinput; chmod 666 /dev/dri/* || true
  runtime=/run/user/$(id -u tester)
  install -d -m700 -o tester "$runtime"
  sudo -u tester env XDG_RUNTIME_DIR="$runtime" HOME=/home/tester PART="$2" dbus-run-session -- python -u /src/ci/e2e.py
  ;;
esac
