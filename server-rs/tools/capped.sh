#!/bin/bash
# Runs a command under a memory cap: in the user slice serverrs.slice (ALL server-rs work together: at most 14 GB, no swap)
# with its own limit CAP (default 4G). A runaway build, test or corpus job is killed (exit 137) instead of freezing the
# machine - 2026-10-28 the box froze twice (systemd watchdogs timing out, then a hard reset, no OOM kill logged) while five
# agents worked here. Every cargo / python / benchmark command of server-rs goes through this.
#   server-rs/tools/capped.sh cargo test -p frontier-ah
#   CAP=6G server-rs/tools/capped.sh cargo test -p frontier-codec --release -- --ignored
# Since 2026-10-28 (the user: "add a mem cap to the agents") this delegates to XeniaDestiny/tools/capped.sh: server-rs work runs in
# agents-serverrs.slice (still at most 14 GB) inside agents.slice, which caps ALL agent work together (default 16 GB).
set -euo pipefail
export CAP="${CAP:-4G}" CAP_GROUP=serverrs GROUP_MAX="${GROUP_MAX:-14G}"
exec "$(cd "$(dirname "$0")/../../tools" && pwd)/capped.sh" "$@"
