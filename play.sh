#!/usr/bin/env bash
# Starts the local Frontier Docker server stack and opens the all-in-one Frontier Launcher
# (with patched Xenia already embedded).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"

REPO="${FRONTIER_REPO:-alien-life/frontier}"
PORT="${FRONTIER_CONTROL_PORT:-8360}"
CONTROL_URL="http://127.0.0.1:${PORT}"
ASSET="frontier-launcher-linux-x64"
BIN_DIR="${ROOT}/bin"
BIN_LAUNCHER="${BIN_DIR}/frontier-launcher"

echo "==> Checking Docker..."
if ! docker info >/dev/null 2>&1; then
    echo "Docker does not appear to be running. Please start Docker and re-run ./play.sh." >&2
    exit 1
fi

# The released server image is downloaded; the image is built from this source tree instead when FRONTIER_BUILD=1 is set,
# or when the download is not possible (no release yet, no network).
BUILD=(-f docker-compose.yml -f docker-compose.build.yml)
if [ "${FRONTIER_BUILD:-0}" = 1 ]; then
    echo "==> Building the server image from this source tree (several minutes the first time)..."
    docker compose "${BUILD[@]}" up -d --build
elif docker compose pull --quiet 2>/dev/null; then
    echo "==> Starting Frontier server stack..."
    docker compose up -d
else
    echo "==> The released server image could not be downloaded: building it from this source tree (several minutes the first time)..."
    docker compose "${BUILD[@]}" up -d --build
fi

echo "==> Waiting for local server at ${CONTROL_URL}..."
READY=0
for _ in $(seq 1 60); do
    if curl -fsS "${CONTROL_URL}/api/launcher/connect" 2>/dev/null | grep -q '"server_ready": true'; then
        READY=1
        break
    fi
    sleep 1
done
if [ "$READY" -ne 1 ]; then
    echo "Server did not become ready within 60s. Check 'docker compose logs'." >&2
    exit 1
fi
echo "==> Server and gateway are ready."

find_launcher() {
    for c in \
        "$BIN_LAUNCHER" \
        "${ROOT}/${ASSET}" \
        "${ROOT}/frontier-launcher" \
        "${ROOT}/frontier" \
        "${HOME}/Downloads/${ASSET}" \
        "${HOME}/Downloads/frontier-launcher" \
        "${HOME}/Desktop/${ASSET}" \
        "${ROOT}/launcher/target/release/frontier-launcher"; do
        if [ -x "$c" ]; then
            echo "$c"
            return 0
        fi
    done
    return 1
}

# A downloaded launcher must match the checksum its release publishes (SHA256SUMS.txt); anything else is deleted.
verify_download() {
    local file="$1" sums="" want got
    sums="$(curl -fsSL "https://github.com/${REPO}/releases/latest/download/SHA256SUMS.txt" 2>/dev/null || true)"
    if [ -z "$sums" ] && command -v gh >/dev/null 2>&1; then
        sums="$(gh release download --repo "$REPO" --pattern SHA256SUMS.txt --output - 2>/dev/null || true)"
    fi
    want="$(printf '%s\n' "$sums" | awk -v a="$ASSET" '$2 == a || $2 == "*" a { print $1; exit }')"
    got="$(sha256sum "$file" | awk '{ print $1 }')"
    if [ -z "$want" ]; then
        echo "The release has no checksum for ${ASSET} (SHA256SUMS.txt): not running the download." >&2
        return 1
    fi
    if [ "$want" != "$got" ]; then
        echo "Checksum mismatch for ${ASSET}: the release says ${want}, the download is ${got}. Not running it." >&2
        return 1
    fi
    echo "    Checksum OK (${got})"
}

LAUNCHER="$(find_launcher || true)"

if [ -z "$LAUNCHER" ]; then
    mkdir -p "$BIN_DIR"
    URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"
    echo "==> Downloading all-in-one Frontier Launcher (emulator embedded)..."
    if curl -fSL --progress-bar "$URL" -o "${BIN_LAUNCHER}.tmp" 2>/dev/null; then
        if ! verify_download "${BIN_LAUNCHER}.tmp"; then
            rm -f "${BIN_LAUNCHER}.tmp"
            exit 1
        fi
        chmod +x "${BIN_LAUNCHER}.tmp"
        mv "${BIN_LAUNCHER}.tmp" "$BIN_LAUNCHER"
        LAUNCHER="$BIN_LAUNCHER"
    else
        rm -f "${BIN_LAUNCHER}.tmp"
        if command -v gh >/dev/null 2>&1; then
            echo "    Direct download unavailable (private repo?); trying GitHub CLI..."
            if gh release download --repo "$REPO" --pattern "$ASSET" --dir "$BIN_DIR" --clobber >/dev/null 2>&1 && [ -f "${BIN_DIR}/${ASSET}" ]; then
                if ! verify_download "${BIN_DIR}/${ASSET}"; then
                    rm -f "${BIN_DIR}/${ASSET}"
                    exit 1
                fi
                chmod +x "${BIN_DIR}/${ASSET}"
                mv "${BIN_DIR}/${ASSET}" "$BIN_LAUNCHER"
                LAUNCHER="$BIN_LAUNCHER"
            fi
        fi
    fi
fi

if [ -z "$LAUNCHER" ]; then
    XENIA_PATH="${FRONTIER_XENIA_BIN:-}"
    if [ -z "$XENIA_PATH" ]; then
        for xc in "${BIN_DIR}/xenia" "${ROOT}/xenia"; do
            if [ -x "$xc" ]; then
                XENIA_PATH="$xc"
                break
            fi
        done
    fi
    if [ -n "$XENIA_PATH" ] && [ -x "$XENIA_PATH" ] && command -v cargo >/dev/null 2>&1; then
        echo "==> Building all-in-one Frontier Launcher with embedded ${XENIA_PATH}..."
        mkdir -p "$BIN_DIR"
        (cd "${ROOT}/launcher" && FRONTIER_XENIA_BIN="$XENIA_PATH" cargo build --release -p frontier-launcher)
        cp "${ROOT}/launcher/target/release/frontier-launcher" "$BIN_LAUNCHER"
        chmod +x "$BIN_LAUNCHER"
        LAUNCHER="$BIN_LAUNCHER"
    fi
fi

if [ -z "$LAUNCHER" ]; then
    echo >&2
    echo "Could not find or download the prebuilt Frontier Launcher yet." >&2
    echo "  - If a GitHub Release exists, download '${ASSET}' to ./bin/frontier-launcher and chmod +x it" >&2
    echo "  - Or build locally with Rust: FRONTIER_XENIA_BIN=/path/to/xenia ./play.sh" >&2
    echo "  - Local server dashboard: ${CONTROL_URL}" >&2
    exit 1
fi

echo "==> Launching ${LAUNCHER}..."
export FRONTIER_SITE="${CONTROL_URL}"
exec "$LAUNCHER"
