pkgname=noisetoggle
pkgver=0.1.0
pkgrel=1
pkgdesc="Volume wheel for OpenXLR mixer channels that follows the focused app"
arch=('x86_64')
url="https://github.com/Extrautior/noisetoggle-linux"
license=('MIT')
depends=('openxlr' 'pipewire' 'dbus' 'fontconfig' 'hicolor-icon-theme')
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
  install -Dm644 packaging/noisetoggle.desktop "$pkgdir/etc/xdg/autostart/noisetoggle.desktop"
  install -Dm644 packaging/noisetoggle.png "$pkgdir/usr/share/icons/hicolor/256x256/apps/noisetoggle.png"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/noisetoggle/LICENSE"
}
