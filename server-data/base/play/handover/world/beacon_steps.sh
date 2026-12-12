#!/bin/bash
# beacon_steps.sh <run>   (World agent, 2026-10-04): after LAUNCH with sandbox_beacon_test.json. Bounded steps:
#   1. +3 s: object nodes before; spawn beacons_on (2C634236/4/2-11); object nodes after (new nodes = beacons); 4 shots
#      turning the camera;
#   2. the play file's event: shots +60..+70 s, pe_obj_read at +64 s (is the tracker shown now?);
#   3. the 45 player objectives of 2C634236 one by one at state 3 (mask -1), a shot each (their HUD titles);
#   4. targets_on (2C634236/4/67-97) with an object diff; stop through the harness.
set -u
HERE="$(dirname "$(readlink -f "$0")")"; RE="$(readlink -f "$HERE/../../..")"; cd "$RE" || exit 1
R="${1%/}"; J=$R/server/server.jsonl; A=$R/world_actions.txt; SOCK="$(harness/pine.sh --slot A --sockpath)"
mkdir -p $R/dumps
T0=$(cat $R/state/t_emu_start); emu() { awk -v a="$T0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}'; }
log() { echo "[$(emu)] $*" | tee -a "$A"; }
shot() { bash harness/ctl.sh --slot A shot "$1" | awk '{print "   shot", $1}' | tee -a "$A"; }
spawn() { timeout 30 python3 server/sandbox_ctl.py --run "$PWD/$R" spawn 7 "$1" 2>&1 | grep -qE '"ok": true' || log "spawn $1 failed"; }
objs() { nice -n 19 timeout 40 python3 tools/player_pos.py --sock "$SOCK" --objects > $R/dumps/bc_objs_$1.json 2>/dev/null; }
until grep -q '"beat":"sandbox:cosmo_patrols_1:7"' "$J" 2>/dev/null; do [ -f $R/result.json ] && exit 1; sleep 2; done
ARR=$SECONDS; log "arrival in 7"; sleep 3
objs before; log "beacons_on"; spawn beacons_on; sleep 4; objs after
python3 - "$R" <<'PY' | tee -a "$A"
import json, sys, math
R = sys.argv[1]
b = json.load(open(f"{R}/dumps/bc_objs_before.json")); a = json.load(open(f"{R}/dumps/bc_objs_after.json"))
old = {o["id"] for o in b.get("objects", [])}
new = [o for o in a.get("objects", []) if o["id"] not in old]
print("   new nodes:", len(new))
for o in new[:30]:
    print("     ", o.get("index"), o.get("kind"), o.get("object"), [round(v, 1) for v in (o.get("position") or [])])
PY
python3 tools/player_pos.py --sock "$SOCK" | python3 -c "import json,sys; print('   player', [round(v,1) for v in json.load(sys.stdin)['position']])" | tee -a "$A"
for k in 1 2 3 4; do shot "bc_look$k"; bash harness/ctl.sh --slot A press hold:rs_right:0.6 >/dev/null 2>&1; sleep 0.5; done
while [ $((SECONDS - ARR)) -lt 60 ]; do sleep 1; done
log "event check"
for k in 1 2 3; do shot "bc_ev$k"; sleep 2; done
nice -n 19 timeout 40 python3 play/handover/world/pe_obj_read.py --sock "$SOCK" > $R/dumps/bc_pe.json 2>&1
python3 -c "
import json; d=json.load(open('$R/dumps/bc_pe.json'))
for o in d['objectives']: print('  ', o['ref'], 'state', o['state'], 'mask', o['mask'], 'cur', o['current_for_local'], 'done', o['done'], '/', o['total'])" | tee -a "$A"
for k in 4 5 6; do shot "bc_ev$k"; sleep 2; done
spawn pe_end; sleep 1
log "objective probes"
for n in 0 12 13 14 16 18 20 23 34 39 44 53 55 $(seq 57 66) $(seq 68 2 110); do
    spawn po_$n; sleep 2.2; shot "bc_po$n"; spawn po_${n}_off; sleep 0.3
done
log "targets_on"; objs t_before; spawn targets_on; sleep 4; objs t_after; shot bc_targets
python3 - "$R" <<'PY' | tee -a "$A"
import json, sys
R = sys.argv[1]
b = json.load(open(f"{R}/dumps/bc_objs_t_before.json")); a = json.load(open(f"{R}/dumps/bc_objs_t_after.json"))
old = {o["id"] for o in b.get("objects", [])}
new = [o for o in a.get("objects", []) if o["id"] not in old]
print("   new nodes (targets):", len(new), [[round(v, 1) for v in (o.get("position") or [])] for o in new[:20]])
PY
log "stop"; bash harness/ctl.sh --slot A stop
