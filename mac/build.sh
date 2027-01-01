#!/bin/sh
# Builds Barograph.app for Apple silicon and Intel and puts it into dist/Barograph.dmg.
# Takes the version from APP_VERSION or else from Cargo.toml.
set -e
cd "$(dirname "$0")/.."
version=${APP_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
image=target/image
app=$image/Barograph.app
export MACOSX_DEPLOYMENT_TARGET=12.0

rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --locked --release --target aarch64-apple-darwin --target x86_64-apple-darwin

rm -rf "$image"
mkdir -p dist "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create target/*-apple-darwin/release/barograph -output "$app/Contents/MacOS/barograph"
# The numeric fields take digits and dots only: 0.5.1-dev.20 is 0.5.1.20.
sed "s/VERSION/$(echo "$version" | sed 's/[^0-9.]//g; s/\.\././g')/" mac/Info.plist > "$app/Contents/Info.plist"

icons=target/Barograph.iconset
rm -rf "$icons"
mkdir -p "$icons"
for size in 16 32 128 256; do
    sips -z $size $size docs/images/logo.png --out "$icons/icon_${size}x$size.png" > /dev/null
    sips -z $((size * 2)) $((size * 2)) docs/images/logo.png --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/Barograph.icns"

# Without a certificate, but Apple silicon starts nothing that is not signed at all.
codesign --force --sign - "$app"

python3 -m venv target/venv
target/venv/bin/pip install --quiet dmgbuild==2.0.0
rm -f dist/Barograph.dmg
target/venv/bin/dmgbuild -s mac/dmg.py Barograph dist/Barograph.dmg
