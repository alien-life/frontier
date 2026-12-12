#!/bin/bash
# The Rust game server (server-rs, frontier-server) in place of the Python one for a Xenia lane run. NOT run by agents: live
# lane runs are the orchestrator's decision (server-rs/ARCHITECTURE.md 9.3). Notes: server-rs/notes/NOTES_V1.md (V1-8).
#
# Two modes:
#
#   server-rs/tools/lane_rust.sh run [run_xenia.sh options ...]
#       HOST side. Checks the lane guard (the user's own client must not be running), that the release binary exists, then
#       starts tools/run_xenia.sh with `--server XeniaDestiny/server-rs/tools/lane_rust.sh` (and `--lane auto` unless a --lane
#       is given). Everything else is run_xenia.sh's (the iso, --name, --timeout, --display virtual, -- <xenia args>; the
#       settings file through XDR_SRV_SETTINGS exactly as play_x360.sh / bt_set.sh pass it). Example:
#         XDR_SRV_SETTINGS=/rpcs3/XeniaDestiny/server/composed/settings_frontier_dev.txt \
#           server-rs/tools/lane_rust.sh run --iso <iso> --name rust-orbit --timeout 900 --display virtual
#
#   /rpcs3/XeniaDestiny/server-rs/tools/lane_rust.sh --run-dir <run dir> [sre_server flags]
#       CONTAINER side: what run_xenia.sh execs in the dre-<slot>-srv container instead of XeniaDestiny/server/run.sh (same
#       network namespace, cwd = the run's snapshot of destiny_re/server at /rpcs3/destiny_re/server, env XDR_SRV_SETTINGS /
#       SRE_* / DRE_UID / DRE_GID as run_xenia.sh sets them). Composes the rule table the way server/run.sh + make_rules.py do,
#       natively (frontier-shell config: --rules-base / --rules-patch / --settings, NOTES_W4 W4-3), or uses the prebuilt table
#       with XDR_RULES_PREBUILT=1 (as the AWS install does), and runs the binary in the foreground on the funnel 18080. The run
#       dir gets server/server.jsonl and server/ready exactly as from the Python (run_xenia.sh waits for that file).
#
# Build first (host, capped): CAP=6G server-rs/tools/capped.sh cargo build --release -p frontier-server
# The binary is built on the host (glibc 2.35) and runs in destiny-re-harness (Ubuntu 24.04, glibc 2.39): compatible.
# Override the binary with FRONTIER_BIN=<container path>.
#
# L1 (2026-10-28): `lane_rust.sh snap` copies target/release/frontier-server to target/lane/frontier-server (+ .info: git head,
# sha256, time), and the container side prefers that snapshot, so a crate owner's rebuild never swaps the binary under a lane.
# Each run records the binary it ran in <run>/server/rust_bin.txt. Session tools (play_x360.sh / xe2e.py / coop_x360.py) reach this
# script through server-rs/tools/lanes/rust_shim.sh (a run_xenia.sh wrapper); see server-rs/notes/NOTES_L1.md.
set -euo pipefail

if [ "${1:-}" = snap ]; then
    HERE="$(cd "$(dirname "$0")/../.." && pwd)"
    SRC="$HERE/server-rs/target/release/frontier-server"; DST="$HERE/server-rs/target/lane"
    [ -x "$SRC" ] || { echo "no release binary at $SRC" >&2; exit 2; }
    mkdir -p "$DST"; cp -p "$SRC" "$DST/frontier-server.new"; mv -f "$DST/frontier-server.new" "$DST/frontier-server"
    { echo "head $(git -C "$HERE" rev-parse --short HEAD)"; echo "sha256 $(sha256sum "$DST/frontier-server" | cut -c1-16)"
      echo "built $(date -u -r "$SRC" +%Y-%m-%dT%H:%M:%SZ)"; echo "snap $(date -u +%Y-%m-%dT%H:%M:%SZ)"
      echo "dirty $(git -C "$HERE" status --short -- server-rs/crates | wc -l) paths under server-rs/crates"; } > "$DST/frontier-server.info"
    cat "$DST/frontier-server.info"; exit 0
fi

if [ "${1:-}" = run ]; then
    shift
    HERE="$(cd "$(dirname "$0")/../.." && pwd)"          # XeniaDestiny
    BIN="$HERE/server-rs/target/release/frontier-server"
    [ -x "$BIN" ] || { echo "no release binary at $BIN (CAP=6G server-rs/tools/capped.sh cargo build --release -p frontier-server)" >&2; exit 2; }
    # lane guard (memory: lane-guard-staging-client): never beside the user's own prod or staging client
    if pgrep -af "the-frontier/bin|the-frontier-staging/bin" >/dev/null; then
        echo "the user's client is running (the-frontier / the-frontier-staging): no lane runs now" >&2
        exit 3
    fi
    LANE_ARGS=(--lane auto)
    for a in "$@"; do [ "$a" = --lane ] && LANE_ARGS=(); [ "$a" = -- ] && break; done
    exec "$HERE/tools/run_xenia.sh" --server XeniaDestiny/server-rs/tools/lane_rust.sh "${LANE_ARGS[@]}" "$@"
fi

# ---- container side ---------------------------------------------------------------------------------------------------
ROOT=/rpcs3
SRV="$(pwd)"                                            # /rpcs3/destiny_re/server (the run's snapshot)
LANEBIN="$ROOT/XeniaDestiny/server-rs/target/lane/frontier-server"
if [ -n "${FRONTIER_BIN:-}" ]; then BIN="$FRONTIER_BIN"; elif [ -x "$LANEBIN" ]; then BIN="$LANEBIN"
else BIN="$ROOT/XeniaDestiny/server-rs/target/release/frontier-server"; fi
[ -x "$BIN" ] || { echo "lane_rust.sh: no frontier-server at $BIN" >&2; exit 2; }
SETTINGS="${XDR_SRV_SETTINGS:-$ROOT/XeniaDestiny/server/settings_x360.txt}"
# frontier-world's content root (catalogs, scenarios; and gamestate.DEFAULT_FILE = <root>/server/state/accounts.json, which run_xenia.sh
# mounts from XeniaDestiny/server/state): the snapshot's parent, as the Python's sre_server finds it
export FRONTIER_CONTENT_ROOT="${FRONTIER_CONTENT_ROOT:-$ROOT/destiny_re}"
if [ "${XDR_RULES_PREBUILT:-0}" = 1 ] && [ -f "$SRV/rules_x360.json" ]; then
    RULES=(--rules "$SRV/rules_x360.json")
else
    RULES=(--rules-base "$SRV/rules.json" --rules-patch "$ROOT/XeniaDestiny/server/rules_patch_x360.json" --settings "$SETTINGS")
fi
# the server's process runs as root in the container (as the Python): its output is handed back to the user at the end
RUN_DIR=""
prev=""
for a in "$@"; do [ "$prev" = --run-dir ] && RUN_DIR="$a"; prev="$a"; done
if [ -n "$RUN_DIR" ]; then
    mkdir -p "$RUN_DIR/server"
    { echo "bin $BIN"; echo "sha256 $(sha256sum "$BIN" | cut -c1-16)"; [ -f "$BIN.info" ] && cat "$BIN.info"; echo "rules ${RULES[*]}"
      echo "content_root $FRONTIER_CONTENT_ROOT"; } > "$RUN_DIR/server/rust_bin.txt" 2>/dev/null || true
fi
"$BIN" "${RULES[@]}" "$@" &
PID=$!
trap 'kill -TERM "$PID" 2>/dev/null || true' TERM INT
set +e
wait "$PID"; CODE=$?
# a trapped signal returns from the first wait early: wait for the server's own exit
kill -0 "$PID" 2>/dev/null && { wait "$PID"; CODE=$?; }
set -e
if [ -n "$RUN_DIR" ] && [ -n "${DRE_UID:-}" ] && [ "$(id -u)" = 0 ]; then
    chown -R "$DRE_UID:${DRE_GID:-$DRE_UID}" "$RUN_DIR/server" 2>/dev/null || true
fi
exit "$CODE"
