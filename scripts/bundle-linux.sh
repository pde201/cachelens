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

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release)
      PROFILE="release"
      CARGO_FLAGS+=(--release)
      shift
      ;;
    *)
      echo "Unknown option: $1" >&2
      echo "Usage: $0 [--release]" >&2
      exit 1
      ;;
  esac
done

ARCH="$(uname -m)"
echo "==> Building cachelens-app & cachelens-cli ($PROFILE, $ARCH)..."
cargo build -p cachelens-app -p cachelens-cli ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}

APP_BIN="$ROOT_DIR/target/$PROFILE/cachelens-app"
CLI_BIN="$ROOT_DIR/target/$PROFILE/cachelens-cli"
if [[ ! -x "$APP_BIN" || ! -x "$CLI_BIN" ]]; then
  echo "Expected built binaries missing under $ROOT_DIR/target/$PROFILE" >&2
  exit 1
fi

STAGE_NAME="cachelens-${VERSION}-linux-${ARCH}"
STAGE_DIR="$ROOT_DIR/dist/$STAGE_NAME"
rm -rf "$STAGE_DIR"
mkdir -p \
  "$STAGE_DIR/bin" \
  "$STAGE_DIR/share/applications" \
  "$STAGE_DIR/share/icons/hicolor/256x256/apps" \
  "$STAGE_DIR/share/icons/hicolor/512x512/apps"

cp "$APP_BIN" "$STAGE_DIR/bin/cachelens-app"
cp "$CLI_BIN" "$STAGE_DIR/bin/cachelens-cli"
chmod +x "$STAGE_DIR/bin/cachelens-app" "$STAGE_DIR/bin/cachelens-cli"

cp "$ROOT_DIR/assets/linux/dev.cachelens.app.desktop" \
  "$STAGE_DIR/share/applications/dev.cachelens.app.desktop"
cp "$ROOT_DIR/assets/icons/cachelens-256.png" \
  "$STAGE_DIR/share/icons/hicolor/256x256/apps/dev.cachelens.app.png"
cp "$ROOT_DIR/assets/icons/cachelens-512.png" \
  "$STAGE_DIR/share/icons/hicolor/512x512/apps/dev.cachelens.app.png"
cp "$ROOT_DIR/LICENSE" "$STAGE_DIR/LICENSE"

cat > "$STAGE_DIR/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${HOME}/.local"

mkdir -p \
  "$PREFIX/bin" \
  "$PREFIX/share/applications" \
  "$PREFIX/share/icons/hicolor/256x256/apps" \
  "$PREFIX/share/icons/hicolor/512x512/apps"

install -m 755 "$HERE/bin/cachelens-app" "$PREFIX/bin/cachelens-app"
install -m 755 "$HERE/bin/cachelens-cli" "$PREFIX/bin/cachelens-cli"
install -m 644 "$HERE/share/applications/dev.cachelens.app.desktop" \
  "$PREFIX/share/applications/dev.cachelens.app.desktop"
install -m 644 "$HERE/share/icons/hicolor/256x256/apps/dev.cachelens.app.png" \
  "$PREFIX/share/icons/hicolor/256x256/apps/dev.cachelens.app.png"
install -m 644 "$HERE/share/icons/hicolor/512x512/apps/dev.cachelens.app.png" \
  "$PREFIX/share/icons/hicolor/512x512/apps/dev.cachelens.app.png"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi

echo "Installed CacheLens into $PREFIX"
EOF
chmod +x "$STAGE_DIR/install.sh"

TAR_PATH="$ROOT_DIR/dist/${STAGE_NAME}.tar.gz"
rm -f "$TAR_PATH"
tar -C "$ROOT_DIR/dist" -czf "$TAR_PATH" "$STAGE_NAME"
echo "Linux bundle ready: $TAR_PATH"
