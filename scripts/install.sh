#!/usr/bin/env bash
set -euo pipefail

REPO="pde201/cachelens"
FALLBACK_TAG="v0.3.0"

OS="$(uname -s)"
if [[ "$OS" != "Linux" ]]; then
  echo "This installer is for Linux / Omarchy (detected OS: $OS)." >&2
  echo "On macOS, install with: brew install --cask pde201/tap/cachelens" >&2
  exit 1
fi

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
  x86_64|amd64)
    ARCH="x86_64"
    ;;
  aarch64|arm64)
    ARCH="aarch64"
    ;;
  *)
    echo "Unsupported Linux architecture: $ARCH_RAW (supported: x86_64, aarch64)" >&2
    exit 1
    ;;
esac

if ! command -v curl >/dev/null 2>&1; then
  echo "Error: curl is required to install CacheLens." >&2
  exit 1
fi

TAG="${CACHELENS_VERSION:-}"
if [[ -z "$TAG" ]]; then
  TAG="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
    | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
    | head -n 1 || true)"
  if [[ -z "$TAG" ]]; then
    TAG="$FALLBACK_TAG"
  fi
fi
if [[ "$TAG" != v* ]]; then
  TAG="v${TAG}"
fi
VERSION="${TAG#v}"

ASSET="cachelens-${VERSION}-linux-${ARCH}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "==> Downloading ${ASSET} (${TAG})..."
curl -fL --retry 3 -o "${TMP_DIR}/${ASSET}" "${BASE_URL}/${ASSET}"
curl -fL --retry 3 -o "${TMP_DIR}/SHA256SUMS.txt" "${BASE_URL}/SHA256SUMS.txt"

EXPECTED="$(grep "  ${ASSET}\$" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}' | head -n 1)"
if [[ -z "$EXPECTED" ]]; then
  EXPECTED="$(grep "${ASSET}" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}' | head -n 1)"
fi
if [[ -z "$EXPECTED" ]]; then
  echo "Error: checksum for ${ASSET} not found in SHA256SUMS.txt" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "${TMP_DIR}/${ASSET}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ASSET}" | awk '{print $1}')"
else
  echo "Error: sha256sum or shasum is required for checksum verification." >&2
  exit 1
fi

if [[ "$EXPECTED" != "$ACTUAL" ]]; then
  echo "Checksum verification failed for ${ASSET}!" >&2
  echo "  expected: ${EXPECTED}" >&2
  echo "  actual:   ${ACTUAL}" >&2
  exit 1
fi
echo "==> Verified SHA-256: ${ACTUAL}"

tar -C "$TMP_DIR" -xzf "${TMP_DIR}/${ASSET}"
STAGE_DIR="${TMP_DIR}/cachelens-${VERSION}-linux-${ARCH}"
if [[ ! -x "${STAGE_DIR}/install.sh" ]]; then
  echo "Error: expected installer missing in archive (${STAGE_DIR}/install.sh)" >&2
  exit 1
fi

"${STAGE_DIR}/install.sh"

case ":${PATH}:" in
  *":${HOME}/.local/bin:"*)
    ;;
  *)
    echo ""
    echo "Add ~/.local/bin to PATH if needed:"
    echo '  export PATH="$HOME/.local/bin:$PATH"'
    ;;
esac
