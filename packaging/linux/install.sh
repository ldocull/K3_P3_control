#!/bin/sh
# Install Radio_Head for this user (no root needed): the program into ~/.local/bin, and a
# menu entry with its icon. Run it from the unpacked Radio_Head folder:  ./install.sh
# (Debian / Ubuntu / Mint users can install the .deb from the Releases page instead.)
set -e
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
icons="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/128x128/apps"
mkdir -p "$bin" "$apps" "$icons"
install -m 755 "$here/Radio_Head" "$bin/Radio_Head"
install -m 644 "$here/radio_head.png" "$icons/radio_head.png"
sed "s|^Exec=.*|Exec=$bin/Radio_Head|" "$here/radio_head.desktop" > "$apps/radio_head.desktop"
chmod 644 "$apps/radio_head.desktop"
# The menu entry from before version 2, when the program was called K3_P3
rm -f "$apps/k3_p3.desktop" "$icons/k3_p3.png"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$apps" || true
echo "Installed $bin/Radio_Head and a menu entry (Radio Head Control)."
if ! id -nG | tr ' ' '\n' | grep -qx dialout; then
    echo "Note: add yourself to the dialout group for the radio's serial port, then log out and in:"
    echo "    sudo usermod -aG dialout $USER"
fi
