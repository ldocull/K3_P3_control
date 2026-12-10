#!/bin/sh
# Install K3_P3 for this user (no root needed): the program into ~/.local/bin, and a
# menu entry with its icon. Run it from the unpacked K3_P3 folder:  ./install.sh
# (Debian / Ubuntu / Mint users can install the .deb from the Releases page instead.)
set -e
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
icons="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/128x128/apps"
mkdir -p "$bin" "$apps" "$icons"
install -m 755 "$here/K3_P3" "$bin/K3_P3"
install -m 644 "$here/k3_p3.png" "$icons/k3_p3.png"
sed "s|^Exec=.*|Exec=$bin/K3_P3|" "$here/k3_p3.desktop" > "$apps/k3_p3.desktop"
chmod 644 "$apps/k3_p3.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$apps" || true
echo "Installed $bin/K3_P3 and a menu entry (K3 P3 Control)."
if ! id -nG | tr ' ' '\n' | grep -qx dialout; then
    echo "Note: add yourself to the dialout group for the radio's serial port, then log out and in:"
    echo "    sudo usermod -aG dialout $USER"
fi
