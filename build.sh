#!/bin/sh
# Builds the programs and the packages for the system it runs on. Everything lands in dist/.
#   Linux: a .deb and a .tar.gz with an install script     macOS: a .dmg for Apple and Intel Macs
set -eu
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=${CARGO_TARGET_DIR:-target}
mkdir -p dist
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT

if [ "$(uname)" = Darwin ]; then
  export MACOSX_DEPLOYMENT_TARGET=11.0
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin
  app="$work/dmg/UnrealBreaks.app/Contents"
  mkdir -p "$app/MacOS" "$app/Resources" "$work/icon.iconset"
  for b in UnrealBreaks ub; do lipo -create -output "$app/MacOS/$b" "$target/aarch64-apple-darwin/release/$b" "$target/x86_64-apple-darwin/release/$b"; done
  for s in 16 32 128 256 512; do
    sips -z $s $s installer/icon-mac.png --out "$work/icon.iconset/icon_${s}x$s.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) installer/icon-mac.png --out "$work/icon.iconset/icon_${s}x$s@2x.png" >/dev/null
  done
  iconutil -c icns "$work/icon.iconset" -o "$app/Resources/icon.icns"
  sed "s/@VERSION@/$version/g" installer/Info.plist > "$app/Info.plist"
  cp LICENSE THIRD-PARTY.txt "$app/Resources/"
  # signed for this computer only; a paid Apple certificate would remove the warning on other Macs
  codesign --force --deep -s - "$work/dmg/UnrealBreaks.app"
  ln -s /Applications "$work/dmg/Applications"
  hdiutil create -quiet -ov -volname UnrealBreaks -srcfolder "$work/dmg" -format UDZO "dist/UnrealBreaks-$version-mac.dmg"
else
  cargo build --release --locked
  arch=$(dpkg --print-architecture 2>/dev/null || uname -m)
  # one tree for both packages
  d="$work/deb/usr"
  install -Dm755 "$target/release/UnrealBreaks" "$d/lib/unrealbreaks/UnrealBreaks"
  install -Dm755 "$target/release/ub" "$d/lib/unrealbreaks/ub"
  install -Dm644 installer/unrealbreaks.desktop "$d/share/applications/unrealbreaks.desktop"
  install -Dm644 installer/icon.svg "$d/share/icons/hicolor/scalable/apps/unrealbreaks.svg"
  install -Dm644 LICENSE "$d/share/doc/unrealbreaks/copyright"
  install -Dm644 THIRD-PARTY.txt "$d/share/doc/unrealbreaks/THIRD-PARTY.txt"
  mkdir -p "$d/bin"; ln -s ../lib/unrealbreaks/ub "$d/bin/ub"; ln -s ../lib/unrealbreaks/UnrealBreaks "$d/bin/unrealbreaks"
  t="$work/unrealbreaks-$version-linux-$arch"
  mkdir "$t"; cp -a "$d" "$t/files"; install -m755 installer/install.sh "$t/install.sh"
  tar -C "$work" --owner=0 --group=0 -czf "dist/unrealbreaks-$version-linux-$arch.tar.gz" "$(basename "$t")"
  if command -v dpkg-deb >/dev/null; then
    mkdir "$work/deb/DEBIAN"
    sed "s/@VERSION@/$version/; s/@ARCH@/$arch/; s/@SIZE@/$(du -sk "$d" | cut -f1)/" installer/deb-control > "$work/deb/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$work/deb" "dist/unrealbreaks_${version}_$arch.deb" >/dev/null
  fi
fi
ls -lh dist
