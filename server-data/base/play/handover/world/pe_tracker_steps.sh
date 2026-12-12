#!/bin/bash
# pe_tracker_steps.sh <run>   (World agent, 2026-10-04): after LAUNCH with sandbox_pe_test.json; reads what makes the
# event objective current for the local player (pe_obj_read.py), and shows blocks B and C. Stops the run at the end.
set -u
HERE="$(dirname "$(readlink -f "$0")")"; RE="$(readlink -f "$HERE/../../..")"; cd "$RE" || exit 1
R="${1%/}"; J=$R/server/server.jsonl; A=$R/world_actions.txt; SOCK="$(harness/pine.sh --slot A --sockpath)"
mkdir -p $R/dumps
T0=$(cat $R/state/t_emu_start); emu() { awk -v a="$T0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}'; }
log() { echo "[$(emu)] $*" | tee -a "$A"; }
rd() { nice -n 19 timeout 40 python3 play/handover/world/pe_obj_read.py --sock "$SOCK" > $R/dumps/pet_$1.json 2>&1
       python3 - "$R/dumps/pet_$1.json" "$1" <<'PY' | tee -a "$A"
import json, sys
try:
    d = json.load(open(sys.argv[1]))
except Exception as e:
    print("  ", sys.argv[2], "read failed", open(sys.argv[1]).read()[-300:]); sys.exit()
for o in d["objectives"]:
    print("  ", sys.argv[2], o["ref"], "state", o["state"], "mask", o["mask"], "part", o["participants"], "cur", o["current_for_local"],
          "ack", o["acknowledged"], "timer", o["timer_flag"], o["done"], "/", o["total"], "d44", o["desc_44_per_player"],
          "d54", o["desc_54_countdown"], "d24", o["desc_24_raw"], o["desc_24_lookup"])
print("   players", d["players"])
PY
}
shot() { bash harness/ctl.sh --slot A shot "$1" | awk '{print "   shot", $1}' | tee -a "$A"; }
spawn() { log "spawn $1"; timeout 30 python3 server/sandbox_ctl.py --run "$PWD/$R" spawn 7 "$1" 2>&1 | grep -E '"ok"|error' | head -1; }
until grep -q '"beat":"sandbox:cosmo_patrols_1:7"' "$J" 2>/dev/null; do [ -f $R/result.json ] && exit 1; sleep 2; done
log "arrival in 7"; sleep 8; rd base
spawn pe_start; sleep 3; rd a1; shot pet_a1; sleep 2; shot pet_a1b
spawn pe_show; sleep 2; rd a3; shot pet_a3
for m in m1 m2 m7f; do spawn pe_a_$m; sleep 2; rd a_$m; spawn pe_a_s3; sleep 1; shot pet_a_$m; done
spawn pe_a_off; sleep 1
spawn pe_b_start; sleep 3; shot pet_b1; rd b1; sleep 1; shot pet_b1b; spawn pe_b_s3; sleep 2; shot pet_b3; spawn pe_b_off; sleep 1
spawn pe_c_start; sleep 3; shot pet_c1; rd c1; sleep 1; shot pet_c1b; spawn pe_c_s3; sleep 2; shot pet_c3; spawn pe_c_off
log "stop"; bash harness/ctl.sh --slot A stop
