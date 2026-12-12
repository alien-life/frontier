#!/bin/bash
# XeniaDestiny server overlay entry point. Runs inside the dre-X-srv container (root, in the run's
# network namespace), started by tools/run_xenia.sh --server:
#
#   /rpcs3/XeniaDestiny/server/run.sh --run-dir <run dir> [extra sre_server args]
#
# The cwd is /rpcs3/destiny_re/server = a per-run snapshot of destiny_re/server (never the live
# tree). The 360 rule table is derived there from the snapshot's rules.json (make_rules.py), then
# destiny_re's server runs unchanged on it. Nothing under destiny_re/ is edited.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SRV="$(pwd)"
export PYTHONDONTWRITEBYTECODE=1
# XDR_RULES_PREBUILT=1: the table is already there (the AWS install step builds it as root, so the server's user never writes its
# own code tree; research/release/SECURITY_AUDIT.md B5 / S3). The handlers resolve relative to the table's directory, so it stays here.
if [ "${XDR_RULES_PREBUILT:-0}" != 1 ] || [ ! -f "$SRV/rules_x360.json" ]; then
    python3 "$HERE/make_rules.py" --base "$SRV/rules.json" --patch "$HERE/rules_patch_x360.json" \
        --settings "${XDR_SRV_SETTINGS:-$HERE/settings_x360.txt}" --out "$SRV/rules_x360.json"
fi
exec python3 -u -m sre_server --rules "$SRV/rules_x360.json" "$@"
