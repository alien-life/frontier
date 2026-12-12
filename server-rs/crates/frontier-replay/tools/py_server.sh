#!/bin/bash
# Runs the Python server (destiny_re/play/stable/server, the promoted tree) for a replay, the way run_xenia.sh --server runs it in a
# container, but as a plain process: bubblewrap gives it the /rpcs3 view the composed settings name (the repo READ-ONLY at /rpcs3, a per-run
# copy of the server tree at /rpcs3/destiny_re/server and a per-run state dir over its state/), host network, 127.0.0.1 only.
# The caller (frontier-replay) runs this under server-rs/tools/capped.sh. Nothing outside <run dir> is writable to the server.
#   py_server.sh <run dir> <settings file> <funnel port> [extra settings file]
# env: PY_SERVER_SRC (default destiny_re/play/stable/server), PY_SEED_ACCOUNTS (a JSON accounts file copied to state/accounts_replay.json),
#      RUST_BIN (a frontier-server binary: run IT with the same flags, rules and /rpcs3 view instead of the Python; V1's binary takes
#      sre_server's flags, frontier-shell config.rs)
set -euo pipefail
RUN="$(mkdir -p "$1" && cd "$1" && pwd)"; SETTINGS="$2"; PORT="$3"; EXTRA="${4:-}"
XD="$(cd "$(dirname "$0")/../../../.." && pwd)"; ROOT="$(cd "$XD/.." && pwd)"
SRC="$ROOT/${PY_SERVER_SRC:-destiny_re/play/stable/server}"
[ -d "$SRC/sre_server" ] || { echo "py_server: $SRC is not a server tree" >&2; exit 2; }
mkdir -p "$RUN/server_src" "$RUN/state" "$RUN/out"
for e in "$SRC"/* "$SRC"/.[!.]*; do
    [ -e "$e" ] || continue; [ "$(basename "$e")" = state ] && continue
    cp -r "$e" "$RUN/server_src/"
done
find "$RUN/server_src" -name __pycache__ -type d -prune -exec rm -rf {} + 2>/dev/null || true
[ -z "${PY_SEED_ACCOUNTS:-}" ] || cp "$PY_SEED_ACCOUNTS" "$RUN/state/accounts_replay.json"
cp "$SETTINGS" "$RUN/settings.txt"
[ -z "$EXTRA" ] || { echo; echo "# ---- frontier-replay: per-run overrides"; cat "$EXTRA"; } >> "$RUN/settings.txt"
# the container path of the run dir (the repo is at /rpcs3; the run dir is bound at the same place under it)
REL="${RUN#$ROOT/}"; [ "$REL" != "$RUN" ] || { echo "py_server: run dir must be inside $ROOT" >&2; exit 2; }
args=(--tmpfs /)
for e in /*; do
    n=$(basename "$e")
    case "$n" in proc|dev|tmp|home|rpcs3) continue ;; esac
    if [ -L "$e" ]; then args+=(--symlink "$(readlink "$e")" "$e"); else args+=(--ro-bind "$e" "$e"); fi
done
args+=(--proc /proc --dev /dev --tmpfs /tmp --ro-bind /home /home --ro-bind "$ROOT" /rpcs3
       --bind "$RUN" "/rpcs3/$REL" --bind "$RUN/server_src" /rpcs3/destiny_re/server --bind "$RUN/state" /rpcs3/destiny_re/server/state
       --chdir /rpcs3/destiny_re/server --die-with-parent
       --setenv XDR_SRV_SETTINGS "/rpcs3/$REL/settings.txt" --setenv PYTHONDONTWRITEBYTECODE 1 --setenv FRONTIER_CONTENT_ROOT /rpcs3/destiny_re)
PY="${PY_SERVER_PYTHON:-python3}"
if [ -n "${RUST_BIN:-}" ]; then
    RB="$(cd "$(dirname "$RUST_BIN")" && pwd)/$(basename "$RUST_BIN")"
    cp "$RB" "$RUN/frontier-server"     # the binary under test, frozen for this run (cargo may rebuild the target meanwhile)
    PY="/rpcs3/$REL/frontier-server"
    RUNNER='exec "$PY" --rules rules_x360.json'
else
    RUNNER='exec "$PY" -u -m sre_server --rules rules_x360.json'
fi
exec bwrap "${args[@]}" --setenv PY "$PY" bash -c 'set -e
python3 /rpcs3/XeniaDestiny/server/make_rules.py --base rules.json --patch /rpcs3/XeniaDestiny/server/rules_patch_x360.json \
    --settings "$XDR_SRV_SETTINGS" --out rules_x360.json >/dev/null
'"$RUNNER"' --run-dir "$0" --addr 127.0.0.1 --tcp-port "$1" --udp-port "$1" --direct-udp "" \
    --identity-from 127.0.0.1 --identity-required --no-stream-dumps' "/rpcs3/$REL/out" "$PORT"
