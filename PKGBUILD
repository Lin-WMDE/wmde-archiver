# Maintainer: WMDE <https://wmde.fun>
#
# Builds our own Lin-WMDE/wmde-archiver (branch wmde). No upstream: written here and never
# merged from anywhere. The file manager hands every archive operation to it.
#
# libarchive is read in process; 7z and RAR go through the 7z program. Creating and changing
# RAR archives needs RARLAB's rar, which may not be redistributed - it stays optional and comes
# from the AUR on the user's own machine.
pkgname=wmde-archiver
pkgver=0.1.0
pkgrel=1
pkgdesc="WMDE archiver - open, unpack and create archives"
arch=('x86_64')
url="https://wmde.fun"
license=('GPL-3.0-only')
# runtime: wayland client (libcosmic winit/wayland). Vulkan is reached through dlopen,
# so makepkg cannot see it in ldd - the loader and a driver come from wmde-desktop.
# glib2: a file opened from an archive goes to its application through `gio open`.
# noto-fonts: the toolkit embeds no fonts, the interface is drawn with Noto Sans.
depends=('glibc' 'gcc-libs' 'noto-fonts' 'wayland' 'libarchive' '7zip' 'glib2')
optdepends=('wmde-icons-base: WMDE icon theme'
            'rar: create and change RAR archives (AUR, proprietary)')
makedepends=('rust' 'cargo' 'just' 'git' 'wayland' 'clang' 'lld' 'pkgconf' 'libarchive')
checkdepends=('7zip')
source=("$pkgname::git+https://github.com/Lin-WMDE/wmde-archiver.git#branch=wmde")
sha256sums=('SKIP')

pkgver() {
  cd "$srcdir/$pkgname"
  # WMDE version: <COSMIC major.minor>.<WMDE release>.<commits since the nearest tag>.g<short>.
  local desc
  desc=$(git describe --long --tags --match 'pre-*' --abbrev=7 2>/dev/null || true)
  if [ -n "$desc" ]; then
    printf '1.12.4.%s.g%s' "$(printf '%s' "$desc" | sed -E 's/.*-([0-9]+)-g[0-9a-f]+$/\1/')" "$(git rev-parse --short=7 HEAD)"
  else
    printf '1.12.4.%s.g%s' "$(git rev-list --count HEAD)" "$(git rev-parse --short=7 HEAD)"
  fi
}

build() {
  cd "$srcdir/$pkgname"
  # x86-64-v3 (AVX2/BMI2) baseline for the WMDE repo; runs on Haswell+ (and the VM).
  export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-cpu=x86-64-v3"
  just build-release
}

check() {
  cd "$srcdir/$pkgname"
  # The format engine is the whole of the risk and needs no display. Tests that drive the
  # 7z program skip themselves where it is not installed.
  just test
}

package() {
  cd "$srcdir/$pkgname"
  # installs /usr/bin/wmde-archiver, the desktop entries and their hicolor icons.
  just rootdir="$pkgdir" prefix=/usr install
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
