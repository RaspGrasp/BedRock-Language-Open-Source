#!/bin/bash
# BedRock 4.0.0 installer for Linux.
#   ./install.sh              install brcx + brc3, register .brx/.br, set the icon
#   ./install.sh --uninstall  remove everything this script installed

INSTALL_DIR="/usr/local/bin"
ICON_NAME="bedrock-icon.png"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

SUDO=""
[ "$(id -u)" -ne 0 ] && SUDO="sudo"

if [ "${1:-}" = "--uninstall" ]; then
    echo "Removing BedRock 4.0.0..."
    $SUDO rm -f "$INSTALL_DIR/brcx" "$INSTALL_DIR/brc3"
    $SUDO rm -f /usr/share/mime/packages/bedrock.xml
    $SUDO rm -f /usr/share/applications/bedrock.desktop
    $SUDO rm -f /usr/share/pixmaps/application-x-br.png /usr/share/pixmaps/text-x-bedrock.png /usr/share/pixmaps/bedrock-icon.png
    for SIZE in 16x16 22x22 24x24 32x32 48x48 64x64 128x128 256x256 scalable; do
        $SUDO rm -f "/usr/share/icons/hicolor/$SIZE/mimetypes/application-x-br.png" \
                   "/usr/share/icons/hicolor/$SIZE/mimetypes/text-x-bedrock.png"
        [ -d "/usr/share/icons/Mint-Y" ] && $SUDO rm -f "/usr/share/icons/Mint-Y/mimetypes/$SIZE/application-x-br.png" \
                                                              "/usr/share/icons/Mint-Y/mimetypes/$SIZE/text-x-bedrock.png"
    done
    $SUDO update-mime-database /usr/share/mime 2>/dev/null
    $SUDO update-desktop-database /usr/share/applications 2>/dev/null
    $SUDO gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null
    rm -rf ~/.cache/thumbnails/* 2>/dev/null
    nemo -q 2>/dev/null || true
    echo "Done."
    exit 0
fi

echo "Installing BedRock 4.0.0..."

find_bin() {
    local name="$1" d
    for d in "$HERE/bin-linux-x86_64" "$HERE/dist" "$HERE/target/release" "$HERE"; do
        [ -f "$d/$name" ] && { printf '%s\n' "$d/$name"; return 0; }
    done
    return 1
}

BRCX="$(find_bin brcx || true)"
BRC3="$(find_bin brc3 || true)"
if [ -z "$BRCX" ]; then
    echo "Error: brcx was not found. Build it with: cargo build --release"
    exit 1
fi

echo "Installing brcx to $INSTALL_DIR..."
$SUDO cp "$BRCX" "$INSTALL_DIR/brcx"
$SUDO chmod +x "$INSTALL_DIR/brcx"
if [ -n "$BRC3" ]; then
    echo "Installing brc3 (deprecated shim) to $INSTALL_DIR..."
    $SUDO cp "$BRC3" "$INSTALL_DIR/brc3"
    $SUDO chmod +x "$INSTALL_DIR/brc3"
fi

FOUND_ICON="$HERE/assets/$ICON_NAME"
[ -f "$FOUND_ICON" ] || FOUND_ICON="$(find "$HERE" -name "$ICON_NAME" -type f 2>/dev/null | head -n 1)"
if [ -z "$FOUND_ICON" ] || [ ! -f "$FOUND_ICON" ]; then
    echo "Error: $ICON_NAME was not found in the package."
    exit 1
fi

echo "Installing the BedRock icon..."
$SUDO mkdir -p /usr/share/pixmaps
$SUDO cp "$FOUND_ICON" /usr/share/pixmaps/application-x-br.png
$SUDO cp "$FOUND_ICON" /usr/share/pixmaps/text-x-bedrock.png
$SUDO cp "$FOUND_ICON" /usr/share/pixmaps/bedrock-icon.png

SIZES=("16x16" "22x22" "24x24" "32x32" "48x48" "64x64" "128x128" "256x256" "scalable")
for SIZE in "${SIZES[@]}"; do
    $SUDO mkdir -p /usr/share/icons/hicolor/${SIZE}/mimetypes
    $SUDO cp "$FOUND_ICON" /usr/share/icons/hicolor/${SIZE}/mimetypes/application-x-br.png
    $SUDO cp "$FOUND_ICON" /usr/share/icons/hicolor/${SIZE}/mimetypes/text-x-bedrock.png
    if [ -d "/usr/share/icons/Mint-Y" ]; then
        $SUDO mkdir -p /usr/share/icons/Mint-Y/mimetypes/${SIZE} 2>/dev/null
        $SUDO cp "$FOUND_ICON" /usr/share/icons/Mint-Y/mimetypes/${SIZE}/application-x-br.png 2>/dev/null
        $SUDO cp "$FOUND_ICON" /usr/share/icons/Mint-Y/mimetypes/${SIZE}/text-x-bedrock.png 2>/dev/null
    fi
done

echo "Registering .brx and .br as BedRock source files..."
$SUDO mkdir -p /usr/share/mime/packages
$SUDO bash -c 'cat > /usr/share/mime/packages/bedrock.xml << "EOF"
<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="text/x-bedrock">
    <comment>BedRock source file</comment>
    <comment xml:lang="ar">ملف مصدر BedRock</comment>
    <glob pattern="*.brx" weight="80"/>
    <sub-class-of type="text/plain"/>
    <icon name="text-x-bedrock"/>
    <generic-icon name="text-x-bedrock"/>
  </mime-type>
  <mime-type type="application/x-br">
    <comment>BedRock source file (legacy .br)</comment>
    <glob pattern="*.br" weight="60"/>
    <sub-class-of type="text/plain"/>
    <icon name="application-x-br"/>
    <generic-icon name="application-x-br"/>
  </mime-type>
</mime-info>
EOF'

echo "Registering the editor entry..."
$SUDO bash -c 'cat > /usr/share/applications/bedrock.desktop << "EOF"
[Desktop Entry]
Type=Application
Name=BedRock
Exec=brcx %f
Icon=text-x-bedrock
MimeType=text/x-bedrock;application/x-br;
Terminal=true
Categories=Development;
EOF'

echo "Updating caches..."
$SUDO update-mime-database /usr/share/mime
$SUDO update-desktop-database /usr/share/applications
$SUDO gtk-update-icon-cache -f -q /usr/share/icons/hicolor
[ -d "/usr/share/icons/Mint-Y" ] && $SUDO gtk-update-icon-cache -f -q /usr/share/icons/Mint-Y

xdg-mime default bedrock.desktop text/x-bedrock 2>/dev/null
xdg-mime default bedrock.desktop application/x-br 2>/dev/null

rm -rf ~/.cache/thumbnails/* 2>/dev/null
nemo -q 2>/dev/null || true

echo
echo "BedRock 4.0.0 installed."
echo
echo "  brcx --version"
echo "  brcx examples/kernel.brx --target x86 -o kernel.elf"
echo "  qemu-system-x86_64 -kernel kernel.elf"
