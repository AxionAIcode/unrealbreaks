#!/bin/sh
# Installs UnrealBreaks for you only, in ~/.local. No administrator rights.   ./install.sh --remove takes it out again.
set -eu
p="$HOME/.local"
remove() {
  rm -rf "$p/lib/unrealbreaks" "$p/share/doc/unrealbreaks"
  rm -f "$p/bin/ub" "$p/bin/unrealbreaks" "$p/share/applications/unrealbreaks.desktop" "$p/share/icons/hicolor/scalable/apps/unrealbreaks.svg"
}
if [ "${1:-}" = --remove ]; then remove; echo "Removed. Your chats and settings are still in ~/.unrealbreaks"; exit; fi
cd "$(dirname "$0")"
for x in ub unrealbreaks; do
  if [ -e "$p/bin/$x" ] && ! readlink "$p/bin/$x" | grep -q unrealbreaks; then echo "$p/bin/$x belongs to another program. Nothing was changed." >&2; exit 1; fi
done
remove
mkdir -p "$p"; cp -a files/. "$p/"
# menus don't always know ~/.local/bin
sed -i "s|^Exec=.*|Exec=\"$p/bin/unrealbreaks\"|" "$p/share/applications/unrealbreaks.desktop"
missing=$(ldd "$p/lib/unrealbreaks/UnrealBreaks" | sed -n 's/^[[:space:]]*\(.*\) => not found/\1/p')
if [ -n "$missing" ]; then
  echo "The window needs WebKitGTK 4.1, which is missing here. Install it with one of:"
  echo "  sudo apt install libwebkit2gtk-4.1-0     sudo dnf install webkit2gtk4.1     sudo pacman -S webkit2gtk-4.1"
fi
case ":$PATH:" in *":$p/bin:"*) ;; *) echo "Add $p/bin to your PATH to use ub in a terminal." ;; esac
echo "Installed. Open UnrealBreaks from your menu, or run: ub"
