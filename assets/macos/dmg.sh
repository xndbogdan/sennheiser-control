#!/bin/sh
# Build "Sennheiser Control.app" and pack it into a disk image: the app on the left, an arrow, and a
# shortcut to Applications to drag it onto. Run on a Mac: sh assets/macos/dmg.sh
#
# The window is laid out by scripting the Finder, which macOS asks permission for the first time.
# Where that is not possible (no desktop session, permission refused) the image is still built,
# with a plain window. The picture is drawn by dmg-background.swift.
set -eu
cd "$(dirname "$0")/../.."

sh assets/macos/bundle.sh
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1 | tr -d '\r')
name="Sennheiser Control"
dmg="target/release/Sennheiser-Control-$version.dmg"
volume="/Volumes/$name"
if [ -e "$volume" ]; then
    echo "$volume is mounted: eject it first" >&2
    exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/stage/.background"
# ditto keeps the signature's extended attributes intact
ditto "target/release/$name.app" "$work/stage/$name.app"
ln -s /Applications "$work/stage/Applications"
cp assets/macos/dmg-background.tiff "$work/stage/.background/background.tiff"

# a writable image first: the Finder stores the window layout in it (.DS_Store)
hdiutil create -quiet -volname "$name" -srcfolder "$work/stage" -fs HFS+ -format UDRW "$work/rw.dmg"
hdiutil attach -quiet -readwrite -noverify -noautoopen "$work/rw.dmg"

# positions are icon centres in a 560 x 360 window and match the picture; the bounds add the title bar
if osascript >/dev/null <<SCRIPT
with timeout of 60 seconds
    tell application "Finder"
        tell disk "$name"
            open
            set current view of container window to icon view
            set toolbar visible of container window to false
            set statusbar visible of container window to false
            set bounds of container window to {200, 120, 760, 508}
            set opts to icon view options of container window
            set arrangement of opts to not arranged
            set icon size of opts to 112
            set text size of opts to 13
            set background picture of opts to file ".background:background.tiff"
            set position of item "$name.app" of container window to {150, 160}
            set position of item "Applications" of container window to {410, 160}
            close
            open
            update without registering applications
            delay 1
            close
        end tell
    end tell
end timeout
SCRIPT
then
    # the Finder writes the layout a moment after the window closes
    n=0
    until [ -s "$volume/.DS_Store" ] || [ "$n" -ge 20 ]; do
        sleep 0.5
        n=$((n + 1))
    done
else
    echo "warning: could not lay out the window through the Finder; the image gets a plain one" >&2
fi
rm -rf "$volume/.fseventsd"
sync
hdiutil detach -quiet "$volume" || { sleep 2; hdiutil detach -quiet -force "$volume"; }

rm -f "$dmg"
hdiutil convert -quiet "$work/rw.dmg" -format UDZO -imagekey zlib-level=9 -o "$dmg"
echo "built $dmg"
