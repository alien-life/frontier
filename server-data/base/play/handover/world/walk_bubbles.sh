#!/bin/bash
# walk_bubbles.sh <run-dir> <bubble> [<bubble> ...]   (World agent, 2026-10-04; for H55 and the re-entry checks)
# Slot A by default (SLOT=B for tester-2), a patrol session already in the world. For each bubble in turn: orders a
# transfer with server/sandbox_ctl.py (no clear before it: F637), waits for the client's arrival (ah_transfer state 0 in
# the server log), reads squads / units / position after READ_AT s (default 15) and again at the end of the bubble's DWELL
# (default 60 s), with a screenshot each time, and presses square now and then (respawns a dead player; reload otherwise).
# PINE reads run at nice 19. At the end: walk_report.py on the run. A bubble can be given as N:SECONDS for its own dwell.
cd "$(dirname "$(readlink -f "$0")")/../../.." || exit 1
R="${1%/}"; shift
SLOT="${SLOT:-A}"; READ_AT="${READ_AT:-15}"; DWELL="${DWELL:-60}"
SOCK="$(harness/pine.sh --slot "$SLOT" --sockpath)"; LOG=$R/world_actions.txt; J=$R/server/server.jsonl
T0=$(cat $R/state/t_emu_start); emu() { awk -v a="$T0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}'; }
arrivals() { grep -c '"note":"ah_transfer","state":0' "$J"; }
mkdir -p $R/dumps
reads() {   # reads <tag>
  nice -n 19 timeout 30 python3 tools/sensor_dump.py --sock "$SOCK" --squads > $R/dumps/squads_$1.json 2>/dev/null
  nice -n 19 timeout 30 python3 tools/player_pos.py --sock "$SOCK" --units > $R/dumps/units_$1.json 2>/dev/null
  nice -n 19 timeout 30 python3 tools/player_pos.py --sock "$SOCK" > $R/dumps/pos_$1.json 2>/dev/null
  local shot; shot=$(bash harness/ctl.sh --slot "$SLOT" shot "$1" 2>/dev/null | tail -1 | awk '{print $1}')
  local s; s=$(python3 -c "import json; print(json.load(open('$R/dumps/squads_$1.json')).get('summary'))" 2>/dev/null)
  echo "[$(emu)] reads $1: $s; shot ${shot##*/}" | tee -a $LOG
}
pause() { local e=$((SECONDS + $1)); while [ $SECONDS -lt $e ]; do [ -f $R/result.json ] && exit 1; sleep 1; done; }
n=0
for spec in "$@"; do
  B=${spec%%:*}; D=$DWELL; [ "$spec" != "$B" ] && D=${spec#*:}
  n=$((n + 1)); a0=$(arrivals)
  echo "[$(emu)] walk step $n: transfer $B (dwell $D s)" | tee -a $LOG
  timeout 30 python3 server/sandbox_ctl.py --run "$PWD/$R" transfer "$B" >> $LOG 2>&1
  for i in $(seq 90); do [ "$(arrivals)" -gt "$a0" ] && break; [ -f $R/result.json ] && exit 1; sleep 2; done
  if [ "$(arrivals)" -le "$a0" ]; then echo "[$(emu)] no arrival in bubble $B after 180 s: walk stopped" | tee -a $LOG; break; fi
  echo "[$(emu)] arrived in $B" | tee -a $LOG
  pause "$READ_AT"; reads "w${n}_b${B}_a"
  rest=$((D - READ_AT - 10)); while [ $rest -gt 0 ]; do s=$((rest > 25 ? 25 : rest)); pause $s; rest=$((rest - s))
    bash harness/ctl.sh --slot "$SLOT" press square > /dev/null 2>&1; done
  reads "w${n}_b${B}_z"
done
python3 play/handover/world/walk_report.py "$R" | tee $R/dumps/walk_report.txt
