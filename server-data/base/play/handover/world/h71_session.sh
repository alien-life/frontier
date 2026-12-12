#!/bin/bash
# h71_session.sh [--dry]   (World agent, 2026-10-04; H71, README rule 10: one scripted ~15 min emulator session)
# Prepared before the boot. Boots ONE patrol session on slot A with the H71 staging file and the two F714 server
# switches, drives the menus by a scripted --input schedule (timings from run 20261004T183411Z), then:
#   1. arrival in 7: reads every ~4 s for 75 s (arrival total <= 30, carrier_b7 at +25 s: skiff 2/19, squad 17 out);
#   2. walks into volume ED3C5B0A/58/235 (route of F711) until the trigger incident for ED3C5B0A/29/174 appears,
#      then reads for 30 s (ambush_b7: squads 21 / 39 out);
#   3. transfers 7 -> 6 -> 7 -> 6 -> 7 (walk_bubbles.sh, reads at +12 s and at the end of each dwell);
#   4. stops the run through the harness (README rule 11) and prints the server-log checks.
# Bound: --hours 0.3 (18 min of session). Every step logs to <run>/world_actions.txt and the scratch log.
set -u
HERE="$(dirname "$(readlink -f "$0")")"; RE="$(readlink -f "$HERE/../../..")"; cd "$RE" || exit 1
SCHED='75:shot,76:cross,105:shot,107:hold:ls_right:0.5,109:hold:ls_up:0.15,111:shot,112:cross,'\
'180:shot,181:hold:ls_left:1.0,183:hold:ls_down:0.45,185:hold:ls_right:0.45,187:hold:ls_up:0.3,189:shot,190:cross,'\
'201:shot,202:hold:ls_down:0.45,204:shot,205:cross,'\
'216:shot,217:hold:ls_up:0.6,219:hold:ls_right:0.08,221:hold:ls_down:0.36,223:hold:ls_up:0.14,225:shot,226:cross,'\
'237:shot,238:hold:ls_right:1.0,240:hold:ls_down:0.45,242:hold:ls_left:0.5,244:hold:ls_up:0.3,246:hold:ls_right:0.15,248:shot,249:cross,'\
'262:shot,275:shot'
CMD=(bash play/play.sh --slot A --name Guardian_SlotB --activity patrol --display virtual --pads keyboard --audio none
     --hours 0.3 --channel dev --lock-wait 5400 --input "$SCHED"
     --setting 'bap-gateway.ah_sandbox_file="play/handover/world/sandbox_patrol_staging.json"'
     --setting 'bap-gateway.ah_beat_rows_as_sent=true' --setting 'bap-gateway.ah_on_leave_held_only=true')
if [ "${1:-}" = "--dry" ]; then printf '%q ' "${CMD[@]}"; echo; exit 0; fi

SCR="${SCRATCH:-/tmp}"; LOGF="$SCR/h71_play.log"
"${CMD[@]}" > "$LOGF" 2>&1 &
PLAY_PID=$!
# the run directory: the newest play-Guardian_SlotB run created after this start
t0=$(date +%s); R=""
while true; do
    R=$(ls -dt runs/*-play-Guardian_SlotB 2>/dev/null | head -1)
    [ -n "$R" ] && [ "$(stat -c %Y "$R")" -ge "$t0" ] && [ -f "$R/state/t_emu_start" ] && break
    kill -0 $PLAY_PID 2>/dev/null || { echo "play.sh ended before the run started"; tail -5 "$LOGF"; exit 1; }
    sleep 3
done
echo "run $R"; J=$R/server/server.jsonl; A=$R/world_actions.txt; SOCK="$(harness/pine.sh --slot A --sockpath)"
T0=$(cat $R/state/t_emu_start); emu() { awk -v a="$T0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}'; }
log() { echo "[$(emu)] $*" | tee -a "$A"; }
alive() { [ -f "$R/result.json" ] && { log "run ended"; exit 1; }; }

# wait for the arrival beat in bubble 7 (scripted launch at emu ~249 s; give up at emu 420 s)
until grep -q '"beat":"sandbox:cosmo_patrols_1:7"' "$J" 2>/dev/null; do
    alive; e=$(emu); [ "${e%.*}" -gt 420 ] && { log "no arrival in 7 by emu 420 s: menus off script, stop"; bash harness/ctl.sh --slot A stop; exit 1; }
    sleep 2
done
log "arrival beat in 7"

reads() {   # reads <tag>: squads (with units), actors, position
    nice -n 19 timeout 30 python3 tools/sensor_dump.py --sock "$SOCK" --squads > $R/dumps/h71_$1_squads.json 2>/dev/null
    nice -n 19 timeout 30 python3 play/handover/world/tower_actors.py --sock "$SOCK" > $R/dumps/h71_$1_actors.json 2>/dev/null
    python3 - "$R" "$1" <<'PY' | tee -a "$A"
import json, sys
R, tag = sys.argv[1:3]
try:
    s = json.load(open(f"{R}/dumps/h71_{tag}_squads.json")); a = json.load(open(f"{R}/dumps/h71_{tag}_actors.json"))
except Exception as e:
    print(f"   {tag}: read failed {e}"); sys.exit()
q = {x["slot"]: x for x in s["squads"]}
sk = [(x["generation"], x["has_actor"], x.get("position")) for x in a["actors"] if x["slot"] == 371]
pl = a.get("player")
pick = {n: (q[sl]["generation"], q[sl]["alive"], q[sl]["wanted_per_cell"]) for sl, n in ((369, "sq17"), (370, "sq18"), (373, "sq21"), (391, "sq39")) if sl in q}
print(f"   {tag}: total alive {s['summary'].get('alive')} player {[round(v,1) for v in pl] if pl else None} skiff {sk} {pick}")
PY
}
mkdir -p $R/dumps
k=0; e_end=$(( $(date +%s) + 75 ))
while [ $(date +%s) -lt $e_end ]; do alive; reads "a$k"; [ $((k % 3)) -eq 0 ] && bash harness/ctl.sh --slot A shot "h71_a$k" >/dev/null 2>&1; k=$((k+1)); sleep 2; done

# walk into volume 235 (F711's route from the landing point); stop at the trigger incident
fired() { grep -q '"trigger": *"ED3C5B0A/29/174"' "$J"; }
step() { alive; fired && return 1; "$@" > /dev/null 2>&1; python3 tools/player_pos.py --sock "$SOCK" 2>/dev/null | python3 -c "import json,sys; print('   pos', [round(v,1) for v in json.load(sys.stdin)['position']])" | tee -a "$A"; return 0; }
log "walk to volume 235"
FACE="nice -n 19 timeout 90 python3 play/handover/world/face.py A -70.0 -700.0 --walk"
for s in "$FACE 10" "bash harness/ctl.sh --slot A press hold:ls_down:1.0" "bash harness/ctl.sh --slot A press hold:ls_right:2.0" \
         "$FACE 8" "$FACE 5" "$FACE 5" "$FACE 1.5" "$FACE 1.5" "bash harness/ctl.sh --slot A press hold:ls_down:0.7" \
         "bash harness/ctl.sh --slot A press hold:ls_right:1.5" "bash harness/ctl.sh --slot A press hold:ls_up:2.0" \
         "bash harness/ctl.sh --slot A press hold:ls_up:2.0" "$FACE 3" "$FACE 3"; do
    step $s || break
done
if fired; then log "trigger ED3C5B0A/29/174 fired"; else log "trigger not reached on the scripted route"; fi
for k in 0 1 2 3 4; do alive; reads "t$k"; [ $k -eq 1 ] && bash harness/ctl.sh --slot A shot h71_amb >/dev/null 2>&1; sleep 4; done

# transfers 7 -> 6 -> 7 -> 6 -> 7
log "transfers"
READ_AT=12 DWELL=40 bash play/handover/world/walk_bubbles.sh "$R" 6:35 7:45 6:35 7:45 | tail -40
bash harness/ctl.sh --slot A stop
wait $PLAY_PID
# server-log checks: late rows after bubble beats, arrival beats and the carrier / ambush beats
python3 - "$J" <<'PY'
import json, sys
late = beats = 0
for line in open(sys.argv[1]):
    e = json.loads(line)
    if e.get("note") == "ah_send" and e.get("step") == "rows":
        late += 1
        print("rows step:", e.get("ts"), str(e.get("basis") or e.get("why") or "")[:120])
    if e.get("note") == "ah_beat" and str(e.get("beat", "")).startswith("sandbox:cosmo_patrols_1:"):
        beats += 1
        print("beat", e.get("ts"), e["beat"], e.get("rows"), e.get("fired_by", {}).get("event"))
print("late rows sends:", late, "sandbox beats:", beats)
PY
