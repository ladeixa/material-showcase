#!/usr/bin/env bash
set -euo pipefail

# Audited minimal bootstrapper for Material 3 Showcase GitHub Releases.
# Verifies SHA256SUMS before extracting anything; installs rootless to ~/.local/bin.

REPO="${SHOWCASE_REPO:-material-showcase/material-showcase}"
VERSION="${SHOWCASE_VERSION:-latest}"
BIN_DIR="${HOME}/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/material-showcase"

ARCH="$(uname -m)"
case "${ARCH}" in
    x86_64|amd64)   TARGET="x86_64-unknown-linux-gnu" ;;
    aarch64|arm64)  TARGET="aarch64-unknown-linux-gnu" ;;
    *)
        echo "Error: unsupported architecture '${ARCH}' (supported: x86_64, aarch64)" >&2
        exit 1
        ;;
esac

if [[ "${VERSION}" == "latest" ]]; then
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

ARCHIVE="material-showcase-${TARGET}.tar.gz"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "${TMPDIR}"' EXIT

echo "Downloading ${ARCHIVE} and SHA256SUMS from ${BASE_URL}..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMPDIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS" -o "${TMPDIR}/SHA256SUMS"

echo "Verifying SHA-256 checksum..."
(cd "${TMPDIR}" && grep -E "^[0-9a-fA-F]{64} [ *]${ARCHIVE}\$" SHA256SUMS | sha256sum -c -)

tar -xzf "${TMPDIR}/${ARCHIVE}" -C "${TMPDIR}"
mkdir -p "${BIN_DIR}"
install -m 755 "${TMPDIR}/material-showcase" "${BIN_DIR}/material-showcase"
ln -sf "material-showcase" "${BIN_DIR}/showcase"

if [[ -d "${TMPDIR}/assets" ]]; then
    install -Dm644 "${TMPDIR}/assets/material-showcase.svg" "${DATA_DIR}/assets/material-showcase.svg"
    install -Dm644 "${TMPDIR}/assets/defaults/config.toml" "${DATA_DIR}/defaults/config.toml"
    install -Dm644 "${TMPDIR}/assets/defaults/fastfetch.jsonc" "${DATA_DIR}/defaults/fastfetch.jsonc"
    install -Dm644 "${TMPDIR}/assets/defaults/quotes.lua" "${DATA_DIR}/defaults/quotes.lua"
    install -Dm755 "${TMPDIR}/assets/libexec/pipes-runner.sh" "${DATA_DIR}/libexec/pipes-runner.sh"
else
    echo "Error: release archive is missing bundled assets/ directory" >&2
    exit 1
fi

echo "Installed ${BIN_DIR}/material-showcase, ${BIN_DIR}/showcase, and bundled assets in ${DATA_DIR}."
echo "Run '${BIN_DIR}/showcase install --dry-run' to preview icons, desktop entries, native shell completions, and migration."
