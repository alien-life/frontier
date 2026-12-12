#!/bin/bash
# pe_after_launch.sh <run>   (World agent, 2026-10-04; public event + H71 leftovers, README rule 10: one short session)
# Run after LAUNCH (the menus are driven by hand: cursor speeds differ between sessions, F724). Steps, all bounded:
#   1. landing in 7: reads every ~3 s for 100 s (carrier at +25 s, pe_start at +60 s: HUD objective 32/0, timer,
#      0 of 3, wave 1 = ED3C5B0A/1/17); screenshots every 2nd read; one `sensor_dump --beats` at +70 s;
#   2. `spawn 7 pe_wave2` (HUD counter 1 of 3, wave 2), `spawn 7 pe_seq_probe`, `spawn 7 ambush_b7`, reads for 25 s;
#   3. transfer 7 -> 6 -> 7 (walk_bubbles.sh), then reads every ~3 s for 75 s in 7 (re-entry dropship with its drop
#      beats, the event again at +60 s);
#   4. stop through the harness (README rule 11) and print the beats that fired.
set -u
HERE="$(dirname "$(readlink -f "$0")")"; RE="$(readlink -f "$HERE/../../..")"; cd "$RE" || exit 1
R="${1%/}"; J=$R/server/server.jsonl; A=$R/world_actions.txt; SOCK="$(harness/pine.sh --slot A --sockpath)"
T0=$(cat $R/state/t_emu_start); emu() { awk -v a="$T0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}'; }
log() { echo "[$(emu)] $*" | tee -a "$A"; }
alive() { [ -f "$R/result.json" ] && { log "run ended"; exit 1; }; }
mkdir -p $R/dumps
reads() {   # reads <tag>
    nice -n 19 timeout 30 python3 tools/sensor_dump.py --sock "$SOCK" --squads > $R/dumps/pe_$1_squads.json 2>/dev/null
    nice -n 19 timeout 30 python3 play/handover/world/tower_actors.py --sock "$SOCK" > $R/dumps/pe_$1_actors.json 2>/dev/null
    python3 - "$R" "$1" <<'PY' | tee -a "$A"
import json, sys
R, tag = sys.argv[1:3]
try:
    s = json.load(open(f"{R}/dumps/pe_{tag}_squads.json")); a = json.load(open(f"{R}/dumps/pe_{tag}_actors.json"))
except Exception as e:
    print(f"   {tag}: read failed {e}"); sys.exit()
q = {x["slot"]: x for x in s["squads"]}
sk = [(x["generation"], x["has_actor"], x.get("position")) for x in a["actors"] if x["slot"] == 371]
want = {369: "sq17", 373: "sq21", 391: "sq39", 567: "ev17", 578: "ev28", 589: "ev39"}
pick = {n: (q[sl]["generation"], q[sl]["alive"], sum(q[sl]["wanted_per_cell"])) for sl, n in want.items() if sl in q}
print(f"   {tag}: total {s['summary'].get('alive')} skiff {sk} {pick}")
PY
}
beats_read() { nice -n 19 timeout 40 python3 tools/sensor_dump.py --sock "$SOCK" --beats > $R/dumps/pe_beats_$1.json 2>/dev/null
    python3 - "$R/dumps/pe_beats_$1.json" <<'PY' | tee -a "$A"
import json, sys
try:
    b = json.load(open(sys.argv[1]))
except Exception as e:
    print("   beats read failed", e); sys.exit()
print("   objectives:", [o for o in b.get("objectives", []) if o.get("state") or o.get("current_for_local")][:6])
print("   hud_objectives:", str(b.get("hud_objectives"))[:600])
PY
}
spawn() { timeout 30 python3 server/sandbox_ctl.py --run "$PWD/$R" spawn 7 "$1" 2>&1 | grep -E '"ok"|error' | head -2 | tee -a "$A"; }
until grep -q '"beat":"sandbox:cosmo_patrols_1:7"' "$J" 2>/dev/null; do alive; sleep 2; done
log "arrival in 7"
for k in $(seq 0 32); do alive; reads "l$k"; [ $((k % 2)) -eq 0 ] && bash harness/ctl.sh --slot A shot "pe_l$k" >/dev/null 2>&1
    [ $k -eq 22 ] && beats_read l; sleep 1; done
log "pe_wave2 / probe / ambush"
spawn pe_wave2; sleep 3; bash harness/ctl.sh --slot A shot pe_w2 >/dev/null 2>&1; beats_read w2
spawn pe_seq_probe; sleep 4; bash harness/ctl.sh --slot A shot pe_probe >/dev/null 2>&1
spawn ambush_b7
for k in 0 1 2 3 4 5; do alive; reads "m$k"; sleep 2; done
log "transfers"
READ_AT=10 DWELL=25 bash play/handover/world/walk_bubbles.sh "$R" 6:25 7:12 | grep -E 'arrived|reads' | tee -a "$A"
for k in $(seq 0 30); do alive; reads "r$k"; [ $((k % 2)) -eq 0 ] && bash harness/ctl.sh --slot A shot "pe_r$k" >/dev/null 2>&1; sleep 1; done
beats_read r
bash harness/ctl.sh --slot A stop
python3 - "$J" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    e = json.loads(line)
    if e.get("note") == "ah_beat" and str(e.get("beat", "")).startswith(("sandbox:cosmo_patrols_1:", "form:")):
        print("beat", round(e["ts"] % 10000, 1), e["beat"], e.get("rows"), (e.get("fired_by") or {}).get("event"), e.get("problems"))
    if e.get("note") == "ah_send" and e.get("step") == "rows":
        print("late rows", e.get("ts"))
PY
