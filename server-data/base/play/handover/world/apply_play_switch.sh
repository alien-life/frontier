#!/bin/bash
# apply_play_switch.sh [--dry-run]   (World agent, 2026-10-04) - DO NOT RUN before the orchestrator's "go":
# the user's stable server must first be promoted from a tree with R147's entity-index grants and the claim / purge off
# (REQUESTS R156); on the older stable server this population brings "bird" sooner.
# Makes the H55-tested patrol population the play file:
#   play/handover/world/sandbox_patrol_play_candidate.json (sha256-16 34157d38f87ef86a) -> play/sandbox_patrol.json
#   = sandbox_patrol_staging.json f19bb078de71e06e + the previous play file's first-mission section (lights / gate devices),
#     strict_slots moved into cosmo_patrols_1 (checked: patrol part == staging, mission rows identical to the old file)
# keeps the previous play file as play/handover/world/sandbox_patrol_pre_h55.json (rollback: copy it back),
# appends the provenance to play/handover/SOURCE.txt and updates the comment in play/patrol_settings.txt and the
# "Enemies" note in play/README.md. Refuses if any input changed since this was prepared.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/../../.."
DRY=0; [ "${1:-}" = --dry-run ] && DRY=1
W=play/handover/world; CAND=$W/sandbox_patrol_play_candidate.json; PLAY=play/sandbox_patrol.json
h() { sha256sum "$1" | cut -c1-16; }
check() { local f=$1 want=$2; [ "$(h "$f")" = "$want" ] || { echo "refused: $f is $(h "$f"), expected $want (changed since prepared)"; exit 1; }; }
check $CAND 34157d38f87ef86a
check $W/sandbox_patrol_staging.json f19bb078de71e06e
check $PLAY 4ff3383068a383a4
check play/patrol_settings.txt 0b2b48b1c3300151
grep -q '^- \*\*Enemies:\*\* `play/sandbox_patrol.json` places the 19 ground squads of bubble 7' play/README.md \
    || { echo "refused: play/README.md's Enemies line changed"; exit 1; }
if [ $DRY = 1 ]; then echo "dry run: all inputs as prepared; nothing written"; exit 0; fi
cp $PLAY $W/sandbox_patrol_pre_h55.json
cp $CAND $PLAY.tmp && mv $PLAY.tmp $PLAY
python3 - <<'PY'
p = "play/patrol_settings.txt"
s = open(p).read()
old = ("# Units: play/sandbox_patrol.json places every squad of bubble 7 (one unit per cell) when the player\n"
       "# enters it and places a wiped squad again 60 s later; it keeps the first mission's lights / gate.\n")
new = ("# Units: play/sandbox_patrol.json populates all 13 patrol bubbles with a slot list (World agent, H55 / F658):\n"
       "# ground squads drawn at random per visit, taken back when you leave a bubble, Walkers in bubbles 2 and 12,\n"
       "# a Hive ambush in 19; it keeps the first mission's lights / gate. About 25 bubble changes per launch.\n")
assert old in s, "patrol_settings.txt comment not found"
open(p, "w").write(s.replace(old, new))
p = "play/README.md"
s = open(p).read()
old = "- **Enemies:** `play/sandbox_patrol.json` places the 19 ground squads of bubble 7"
new = ("- **Enemies (from 2026-10-04, World agent H55 / F658):** `play/sandbox_patrol.json` now populates all 13 patrol\n"
       "  bubbles that have a slot list: a random share of each bubble's ground squads per visit (the live start forms\n"
       "  where known), taken back when you leave the bubble; a Devil Walker 20 s after you enter bubble 2 and 45 s\n"
       "  after you enter the Divide (12); Hive Thralls 30 s into bubble 19, again every 3 minutes while you stay.\n"
       "  Limits: after about 25 bubble changes in one launch the game drops with \"bird\" (go to orbit and launch\n"
       "  again), and the landing zone (bubble 7) stays empty once you come back to it. The paragraph below describes\n"
       "  the earlier bubble-7-only file (kept as play/handover/world/sandbox_patrol_pre_h55.json).\n"
       "- **Enemies (until 2026-10-04):** `play/sandbox_patrol.json` placed the 19 ground squads of bubble 7")
assert s.count(old) == 1, "README Enemies line not found once"
open(p, "w").write(s.replace(old, new))
PY
{
  echo
  echo "# World agent $(date -u +%Y-%m-%dT%H:%MZ), orchestrator's go: play/sandbox_patrol.json (outside handover/) replaced by the"
  echo "# H55-tested patrol population (FINDINGS F658, REQUESTS R156; walk run runs/20261004T090721Z-play-Guardian_SlotB):"
  echo "$(h $PLAY)  ../sandbox_patrol.json  = world/sandbox_patrol_play_candidate.json: world/sandbox_patrol_staging.json f19bb078de71e06e"
  echo "                    (make_patrol_sandbox.py; slot lists scenarios/a40/sensors_b*.json) + the previous play file's"
  echo "                    act_cosmo_m0_highway section (tester-2, 2026-10-03), strict_slots moved into cosmo_patrols_1"
  echo "4ff3383068a383a4  world/sandbox_patrol_pre_h55.json  the previous play file (bubble 7 only), for rollback"
} >> play/handover/SOURCE.txt
echo "switched: $PLAY = $(h $PLAY); previous file kept as $W/sandbox_patrol_pre_h55.json; SOURCE.txt, patrol_settings.txt, README.md updated"
