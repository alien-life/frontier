#!/bin/bash
# X2: runs a Python reference script of frontier-world (py_ref.py's run() with the XeniaDestiny handler stack) in the view the composed
# prod settings expect, the way frontier-replay's py_server.sh runs the server: bubblewrap, the repo READ-ONLY at /rpcs3, a per-run copy
# of the server tree (default destiny_re/play/stable/server, the tree the gate's Python runs) at /rpcs3/destiny_re/server and an empty
# per-run state dir over its state/. Handlers write their state files there; nothing outside <run dir> is writable. No network use.
#   server-rs/tools/capped.sh crates/frontier-world/tools/py_ref_prod.sh <run dir> <settings.txt> <script under the repo> [args...]
# Before the script: make_rules.py composes rules_x360.json from <settings.txt> (as py_server.sh) and the bap-gateway rule's settings
# are written to <run dir>/settings.json; the script gets PY_REF_SETTINGS (that path) and PY_REF_OUT (<run dir>, writable).
# <run dir> must be inside the repo (e.g. server-rs/replay_runs/x2_ref, git-ignored).
set -euo pipefail
RUN="$(mkdir -p "$1" && cd "$1" && pwd)"; SETTINGS="$2"; SCRIPT="$3"; shift 3
XD="$(cd "$(dirname "$0")/../../../.." && pwd)"; ROOT="$(cd "$XD/.." && pwd)"
SRC="$ROOT/${PY_SERVER_SRC:-destiny_re/play/stable/server}"
[ -d "$SRC/sre_server" ] || { echo "py_ref_prod: $SRC is not a server tree" >&2; exit 2; }
rm -rf "$RUN/server_src" "$RUN/state"
mkdir -p "$RUN/server_src" "$RUN/state"
for e in "$SRC"/* "$SRC"/.[!.]*; do
    [ -e "$e" ] || continue; [ "$(basename "$e")" = state ] && continue
    cp -r "$e" "$RUN/server_src/"
done
find "$RUN/server_src" -name __pycache__ -type d -prune -exec rm -rf {} + 2>/dev/null || true
cp "$SETTINGS" "$RUN/settings.txt"
REL="${RUN#$ROOT/}"; [ "$REL" != "$RUN" ] || { echo "py_ref_prod: run dir must be inside $ROOT" >&2; exit 2; }
SREL="$(cd "$(dirname "$SCRIPT")" && pwd)/$(basename "$SCRIPT")"; SREL="${SREL#$ROOT/}"
args=(--tmpfs /)
for e in /*; do
    n=$(basename "$e")
    case "$n" in proc|dev|tmp|home|rpcs3) continue ;; esac
    if [ -L "$e" ]; then args+=(--symlink "$(readlink "$e")" "$e"); else args+=(--ro-bind "$e" "$e"); fi
done
args+=(--proc /proc --dev /dev --tmpfs /tmp --ro-bind /home /home --ro-bind "$ROOT" /rpcs3
       --bind "$RUN" "/rpcs3/$REL" --bind "$RUN/server_src" /rpcs3/destiny_re/server --bind "$RUN/state" /rpcs3/destiny_re/server/state
       --chdir /rpcs3/destiny_re/server --die-with-parent --unshare-net
       --setenv PYTHONDONTWRITEBYTECODE 1 --setenv PY_REF_SETTINGS "/rpcs3/$REL/settings.json" --setenv PY_REF_OUT "/rpcs3/$REL")
exec bwrap "${args[@]}" bash -c 'set -e
python3 /rpcs3/XeniaDestiny/server/make_rules.py --base rules.json --patch /rpcs3/XeniaDestiny/server/rules_patch_x360.json \
    --settings "/rpcs3/'"$REL"'/settings.txt" --out rules_x360.json >/dev/null
python3 -c "import json; r = json.load(open(\"rules_x360.json\")); \
json.dump([x for x in r[\"rules\"] if x[\"name\"] == \"bap-gateway\"][0][\"settings\"], open(\"$PY_REF_SETTINGS\", \"w\"), indent=0, sort_keys=True)"
exec python3 "/rpcs3/'"$SREL"'" "$@"' bash "$@"
