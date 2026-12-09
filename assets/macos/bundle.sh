#!/bin/sh
# Build "Sennheiser Control.app" into target/release. Run on a Mac: sh assets/macos/bundle.sh
set -eu
cd "$(dirname "$0")/../.."

# one binary for Apple silicon and Intel Macs
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release -p app --target aarch64-apple-darwin
cargo build --release -p app --target x86_64-apple-darwin
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1 | tr -d '\r')
app="target/release/Sennheiser Control.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/sennheiser-control" \
    target/aarch64-apple-darwin/release/sennheiser-control \
    target/x86_64-apple-darwin/release/sennheiser-control
sed "s/@VERSION@/$version/g" assets/macos/Info.plist > "$app/Contents/Info.plist"

# the icon comes from the PNGs the Linux install uses
set="$(mktemp -d)/AppIcon.iconset"
mkdir "$set"
cp assets/linux/sennheiser-control-16.png  "$set/icon_16x16.png"
cp assets/linux/sennheiser-control-32.png  "$set/icon_16x16@2x.png"
cp assets/linux/sennheiser-control-32.png  "$set/icon_32x32.png"
cp assets/linux/sennheiser-control-64.png  "$set/icon_32x32@2x.png"
cp assets/linux/sennheiser-control-128.png "$set/icon_128x128.png"
cp assets/linux/sennheiser-control-256.png "$set/icon_128x128@2x.png"
cp assets/linux/sennheiser-control-256.png "$set/icon_256x256.png"
iconutil -c icns "$set" -o "$app/Contents/Resources/AppIcon.icns"

# ad-hoc signature, so macOS remembers the Bluetooth permission between launches
codesign --force --sign - "$app"
echo "built $app"
