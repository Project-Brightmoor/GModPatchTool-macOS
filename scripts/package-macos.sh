#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
SDK_PATH="$(xcrun --show-sdk-path)"
ARCH_MODE="${1:-arm64}" # arm64 (default, zero macOS 28 warning) | universal | x86_64
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
OUT_DIR="$ROOT_DIR/dist"
APP_DIR="$OUT_DIR/GModPatchTool.app"
CONTENTS="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS/MacOS"
RES_DIR="$CONTENTS/Resources"
APP_RES_SRC="$ROOT_DIR/macos/App/Resources"
APP_SWIFT_SRC="$ROOT_DIR/macos/App/Sources"

VERSION="$(tr -d '[:space:]' < "$ROOT_DIR/version.txt").0.0"

echo "1/5 Building Rust core ($ARCH_MODE, deployment target 11.0)..."
rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RES_DIR"

export MACOSX_DEPLOYMENT_TARGET=11.0
case "$ARCH_MODE" in
  arm64)
    cargo build --release --locked --target aarch64-apple-darwin
    cp "$ROOT_DIR/target/aarch64-apple-darwin/release/gmodpatchtool" "$MACOS_DIR/gmodpatchtool-core"
    ;;
  universal)
    cargo build --release --locked --target aarch64-apple-darwin
    cargo build --release --locked --target x86_64-apple-darwin
    lipo -create \
      -output "$MACOS_DIR/gmodpatchtool-core" \
      "$ROOT_DIR/target/aarch64-apple-darwin/release/gmodpatchtool" \
      "$ROOT_DIR/target/x86_64-apple-darwin/release/gmodpatchtool"
    ;;
  x86_64)
    cargo build --release --locked --target x86_64-apple-darwin
    cp "$ROOT_DIR/target/x86_64-apple-darwin/release/gmodpatchtool" "$MACOS_DIR/gmodpatchtool-core"
    ;;
  *)
    echo "Usage: $0 [arm64|universal|x86_64]" >&2
    exit 1
    ;;
esac
chmod 755 "$MACOS_DIR/gmodpatchtool-core"

echo "2/5 Building native macOS 27.3 SwiftUI UI..."
unset MACOSX_DEPLOYMENT_TARGET
swiftc -O -whole-module-optimization \
  -Xlinker -dead_strip \
  -sdk "$SDK_PATH" \
  -target arm64-apple-macosx27.3 \
  -parse-as-library \
  "$APP_SWIFT_SRC"/*.swift \
  -o "$MACOS_DIR/GModPatchTool"
chmod 755 "$MACOS_DIR/GModPatchTool"

echo "3/5 Bundling resources & validating plists..."
cp "$ROOT_DIR/GModPatchToolLogo.icns" "$RES_DIR/GModPatchToolLogo.icns"
cp "$APP_RES_SRC/PrivacyInfo.xcprivacy" "$RES_DIR/PrivacyInfo.xcprivacy"
cp "$APP_RES_SRC/Credits.html" "$RES_DIR/Credits.html"
cp -R "$APP_RES_SRC/en.lproj" "$RES_DIR/en.lproj"
cp -R "$APP_RES_SRC/ru.lproj" "$RES_DIR/ru.lproj"
sed "s/20260722\.0\.0/$VERSION/g" "$APP_RES_SRC/Info.plist" > "$CONTENTS/Info.plist"
printf 'APPL????' > "$CONTENTS/PkgInfo"

plutil -lint "$CONTENTS/Info.plist" "$RES_DIR/PrivacyInfo.xcprivacy" "$RES_DIR/en.lproj/InfoPlist.strings" "$RES_DIR/ru.lproj/InfoPlist.strings"

echo "4/5 Signing bundle with identity '$SIGN_IDENTITY'..."
xattr -cr "$APP_DIR" 2>/dev/null || true

CORE_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --entitlements "$ROOT_DIR/macos/entitlements.plist")
APP_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [ "$SIGN_IDENTITY" != "-" ]; then
  CORE_SIGN_ARGS+=(--options runtime --timestamp)
  APP_SIGN_ARGS+=(--options runtime --timestamp)
fi

codesign "${CORE_SIGN_ARGS[@]}" "$MACOS_DIR/gmodpatchtool-core"
codesign "${APP_SIGN_ARGS[@]}" "$MACOS_DIR/GModPatchTool"
codesign "${APP_SIGN_ARGS[@]}" "$APP_DIR"

lipo -info "$MACOS_DIR/gmodpatchtool-core"
lipo -info "$MACOS_DIR/GModPatchTool"
codesign --verify --deep --strict --verbose=2 "$APP_DIR"

echo "5/5 Creating DMG..."
if [ "${CREATE_DMG:-0}" = "1" ]; then
  DMG_PATH="$OUT_DIR/GModPatchTool-macOS-27.3.dmg"
  rm -f "$DMG_PATH"
  STAGE_DIR="$(mktemp -d)"
  trap 'rm -rf "$STAGE_DIR"' EXIT
  cp -R "$APP_DIR" "$STAGE_DIR/"
  ln -s /Applications "$STAGE_DIR/Applications"
  diskutil image create from --format UDZO --volumeName "GModPatchTool" "$STAGE_DIR" "$DMG_PATH"
  if [ "$SIGN_IDENTITY" != "-" ]; then
    codesign --force --sign "$SIGN_IDENTITY" --timestamp "$DMG_PATH"
  fi
  echo "Created DMG: $DMG_PATH"
fi

echo "Done: $APP_DIR"
