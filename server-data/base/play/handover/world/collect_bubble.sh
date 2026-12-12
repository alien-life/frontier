#!/bin/bash
# collect_bubble.sh <run-dir> <bubble> [no-transfer]   (World agent, 2026-10-04; after tester-1's h48_poll.sh)
# Slot A, Patrol Cosmodrome (cosmo_patrols_1). Orders a transfer to <bubble> with server/sandbox_ctl.py, polls the
# read-only tools/sensor_dump.py until slots of that bubble are registered (the client holds without a snapshot),
# hands the dump over as play/handover/world/scenarios/a40/ (run with ah_scenarios_dir="play/handover/world/scenarios")sensors_b<bubble>.json (atomically; the server then sends the
# snapshot), waits, then saves the squads / units / census reads and a screenshot into <run>/dumps/.
cd "$(dirname "$(readlink -f "$0")")/../../.." || exit 1
R="$1"; B="$2"; SOCK="$(harness/pine.sh --slot A --sockpath)"; D=${SCEN_DIR:-play/handover/world/scenarios/a40}; NAME=${SCEN_NAME:-cosmo_patrols_1}
T0=$(cat $R/state/t_emu_start); emu() { awk -v a="$T0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}'; }
mkdir -p $R/dumps; LOG=$R/world_actions.txt
if [ "${3:-}" != no-transfer ]; then
  echo "[$(emu)] transfer $B" >> $LOG
  timeout 30 python3 server/sandbox_ctl.py --run $R transfer $B >> $LOG 2>&1
fi
if [ ! -f $D/sensors_b$B.json ]; then
  for i in $(seq ${POLLS:-90}); do
    f=$R/dumps/poll_b${B}_$i.json
    nice -n 19 timeout 20 python3 tools/sensor_dump.py --sock "$SOCK" > $f 2>/dev/null
    n=$(python3 -c "
import json; d=json.load(open('$f')); s=d.get('slots') or []
print(sum(1 for x in s if x.get('bubble')==$B and x.get('record')), len(s), (d.get('scenario') or {}).get('name'))" 2>/dev/null)
    set -- $n
    echo "poll $i at $(emu): bubble-$B slots with record / all / scenario = $n" >> $R/dumps/poll_b$B.txt
    if [ -n "${1:-}" ] && [ "${1:-0}" -gt 0 ] 2>/dev/null && [ "${3:-}" = "$NAME" ]; then
      sleep 2; f2=$R/dumps/sensors_patrol_b$B.json; nice -n 19 timeout 20 python3 tools/sensor_dump.py --sock "$SOCK" > $f2 2>/dev/null
      cp $f2 $D/sensors_b$B.json.tmp && mv $D/sensors_b$B.json.tmp $D/sensors_b$B.json
      echo "[$(emu)] poll $i: $1 bubble-$B slots registered ($2 slots) -> $D/sensors_b$B.json" | tee -a $LOG
      break
    fi
    [ -f $R/result.json ] && exit 1
    sleep 2
  done
  [ -f $D/sensors_b$B.json ] || { echo "[$(emu)] bubble $B: no slots after ${POLLS:-90} polls" | tee -a $LOG; exit 2; }
fi
sleep 15
nice -n 19 timeout 30 python3 tools/sensor_dump.py --sock "$SOCK" --census > $R/dumps/census_b$B.json 2>/dev/null
nice -n 19 timeout 30 python3 tools/sensor_dump.py --sock "$SOCK" --squads > $R/dumps/squads_b$B.json 2>/dev/null
nice -n 19 timeout 30 python3 tools/player_pos.py --sock "$SOCK" --units > $R/dumps/units_b$B.json 2>/dev/null
nice -n 19 timeout 30 python3 tools/player_pos.py --sock "$SOCK" > $R/dumps/pos_b$B.json 2>/dev/null
shot=$(bash harness/ctl.sh --slot A shot b$B 2>/dev/null | tail -1)
echo "[$(emu)] bubble $B reads: census/squads/units/pos saved; shot $shot" | tee -a $LOG
# clear what the collection sandbox placed here: placements kept from earlier bubbles accumulate in every later snapshot,
# and in run 20261004T025424Z the client abandoned the activity twice (kinds 32 / 25 / 14, error "bird") with ~130-210 squads held
[ "${NO_CLEAR:-}" ] || timeout 30 python3 server/sandbox_ctl.py --run $R clear $B >> $LOG 2>&1
