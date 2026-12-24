pkgname=noisetoggle
pkgver=0.2.0
pkgrel=1
pkgdesc="Volume wheel and app channels for PipeWire and EasyEffects"
arch=('x86_64')
url="https://github.com/Extrautior/noisetoggle-linux"
license=('MIT')
depends=('pipewire' 'pipewire-pulse' 'libpulse' 'dbus' 'fontconfig' 'hicolor-icon-theme'
         'libxkbcommon' 'wayland' 'libglvnd')
optdepends=('easyeffects: equalizer, surround and microphone effects')
makedepends=('cargo')
options=('!debug')
install=packaging/noisetoggle.install

# Built from this checkout: run "makepkg -si" in the repository.
_target="${CARGO_TARGET_DIR:-$startdir/target}"
build() {
  cd "$startdir"
  CARGO_TARGET_DIR="$_target" cargo build --release --locked
}

check() {
  cd "$startdir"
  CARGO_TARGET_DIR="$_target" cargo test --release --locked
}

package() {
  cd "$startdir"
  install -Dm755 "$_target/release/noisetoggle" "$pkgdir/usr/bin/noisetoggle"
  install -Dm644 packaging/70-noisetoggle.rules "$pkgdir/usr/lib/udev/rules.d/70-noisetoggle.rules"
  install -Dm644 packaging/noisetoggle.desktop "$pkgdir/usr/share/applications/noisetoggle.desktop"
  install -Dm644 packaging/noisetoggle-autostart.desktop "$pkgdir/etc/xdg/autostart/noisetoggle.desktop"
  install -Dm644 packaging/noisetoggle.png "$pkgdir/usr/share/icons/hicolor/256x256/apps/noisetoggle.png"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/noisetoggle/LICENSE"
}
