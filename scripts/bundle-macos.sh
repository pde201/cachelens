#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(grep -E '^version\s*=' "$ROOT_DIR/Cargo.toml" | head -n 1 | sed -E 's/.*"([^"]+)".*/\1/')"
if [[ -z "$VERSION" ]]; then
  VERSION="0.1.0"
fi

PROFILE="debug"
CARGO_FLAGS=()
MAKE_DMG=false
UNIVERSAL=false
NOTARIZE=false
SIGN_IDENTITY="${APPLE_SIGN_IDENTITY:-}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release)
      PROFILE="release"
      CARGO_FLAGS+=(--release)
      shift
      ;;
    --universal)
      UNIVERSAL=true
      shift
      ;;
    --sign)
      if [[ $# -lt 2 ]]; then
        echo "--sign requires an identity argument" >&2
        exit 1
      fi
      SIGN_IDENTITY="$2"
      shift 2
      ;;
    --notarize)
      NOTARIZE=true
      shift
      ;;
    --dmg)
      MAKE_DMG=true
      shift
      ;;
    *)
      echo "Unknown option: $1" >&2
      echo "Usage: $0 [--release] [--universal] [--sign <identity>] [--notarize] [--dmg]" >&2
      exit 1
      ;;
  esac
done

APP_DIR="$ROOT_DIR/dist/CacheLens.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

if [[ "$UNIVERSAL" == true ]]; then
  ARCH="universal"
  echo "==> Building cachelens-app ($PROFILE, aarch64 + x86_64)..."
  cargo build -p cachelens-app --target aarch64-apple-darwin ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}
  cargo build -p cachelens-app --target x86_64-apple-darwin ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}
  ARM_BIN="$ROOT_DIR/target/aarch64-apple-darwin/$PROFILE/cachelens-app"
  X86_BIN="$ROOT_DIR/target/x86_64-apple-darwin/$PROFILE/cachelens-app"
  lipo -create "$ARM_BIN" "$X86_BIN" -output "$APP_DIR/Contents/MacOS/cachelens-app"
else
  ARCH="$(uname -m)"
  echo "==> Building cachelens-app ($PROFILE, $ARCH)..."
  cargo build -p cachelens-app ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}
  BIN_PATH="$ROOT_DIR/target/$PROFILE/cachelens-app"
  if [[ ! -x "$BIN_PATH" ]]; then
    echo "Expected binary missing at $BIN_PATH" >&2
    exit 1
  fi
  cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/cachelens-app"
fi

ICNS_PATH="$ROOT_DIR/assets/macos/AppIcon.icns"
echo "==> Generating CacheLens AppIcon.icns..."
swift -module-cache-path "$ROOT_DIR/target/swift-module-cache" "$ROOT_DIR/assets/macos/generate_icon.swift" "$ICNS_PATH"

cp "$ROOT_DIR/assets/macos/Info.plist" "$APP_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $VERSION" "$APP_DIR/Contents/Info.plist"
cp "$ICNS_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"
chmod +x "$APP_DIR/Contents/MacOS/cachelens-app"

if [[ -n "$SIGN_IDENTITY" && "$SIGN_IDENTITY" != "-" ]]; then
  echo "==> Signing CacheLens.app (Developer ID + Hardened Runtime)..."
  codesign --force --deep --options runtime --timestamp \
    --entitlements "$ROOT_DIR/assets/macos/entitlements.plist" \
    --sign "$SIGN_IDENTITY" "$APP_DIR"
else
  echo "==> Signing CacheLens.app (ad-hoc)..."
  codesign --force --deep --sign - "$APP_DIR"
fi

DMG_PATH="$ROOT_DIR/dist/CacheLens-${VERSION}-${ARCH}.dmg"
if [[ "$MAKE_DMG" == true ]]; then
  echo "==> Creating $DMG_PATH..."
  DMG_STAGE="$(mktemp -d)"
  trap 'rm -rf "$DMG_STAGE"' EXIT
  cp -R "$APP_DIR" "$DMG_STAGE/CacheLens.app"
  ln -s /Applications "$DMG_STAGE/Applications"
  rm -f "$DMG_PATH"
  hdiutil create -volname "CacheLens" -srcfolder "$DMG_STAGE" -ov -format UDZO "$DMG_PATH" >/dev/null
  if [[ -n "$SIGN_IDENTITY" && "$SIGN_IDENTITY" != "-" ]]; then
    codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG_PATH"
  fi
  echo "DMG ready: $DMG_PATH"
fi

if [[ "$NOTARIZE" == true ]]; then
  if [[ -z "$SIGN_IDENTITY" || "$SIGN_IDENTITY" == "-" ]]; then
    echo "--notarize requires a Developer ID signature (--sign or APPLE_SIGN_IDENTITY)" >&2
    exit 1
  fi
  if [[ -z "${APPLE_NOTARY_PROFILE:-}" ]]; then
    echo "--notarize requires APPLE_NOTARY_PROFILE to be set" >&2
    exit 1
  fi
  if [[ "$MAKE_DMG" == true ]]; then
    echo "==> Submitting DMG for Apple notarization..."
    xcrun notarytool submit "$DMG_PATH" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
    xcrun stapler staple "$DMG_PATH"
  else
    NOTARY_ZIP="$(mktemp -u /tmp/cachelens-notary-XXXXXX.zip)"
    ditto -c -k --keepParent "$APP_DIR" "$NOTARY_ZIP"
    echo "==> Submitting app archive for Apple notarization..."
    xcrun notarytool submit "$NOTARY_ZIP" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
    rm -f "$NOTARY_ZIP"
  fi
  xcrun stapler staple "$APP_DIR"
  spctl --assess -vv "$APP_DIR"
fi

echo "App bundle ready: $APP_DIR (v$VERSION, $ARCH)"
