#!/usr/bin/env python3
"""Y12 (AUDIT_A1 G2, PORTED-UNTESTED row "instance_fireteam_x360 entry_rows {wall:126} + variant_areas [wall]"): reference run of the
REAL instance_fireteam_x360.py over tools/fleet_ref.py's fakes (imported, its main() is not run), with staging's setting
(settings_aws.txt l.1386: entry_rows {"wall": 126}, variant_areas ["wall"]) and the WALL-B cases fleet_ref.py does not cover:
  - `_entry_rows()`: ENTRY_ROWS with the setting over it (recorded as "entry_rows" per cfg);
  - enter "wall": the story mission's instance ("activity", 126) holds a stranger -> not busy (the variant key is ("activity", 126, "wall"));
    a stranger in the variant instance -> busy; a pending launch of a stranger into the variant -> busy; the setting absent -> no_area;
    entry_rows without variant_areas -> the story instance's stranger makes it busy;
  - leave: a member on row 126 without the variant -> not inside (not_inside), with it -> returned (wall gateway 4);
  - `_inside_area` per link (recorded as "inside").
Writes tests/data/y12_g2_fleet.json in fleet_ref.json's step format; tests/y12_g2_fleet.rs replays it with fleet_ref.rs's harness.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g2_fleet_ref.py"""
import importlib.util
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("y12_fleet_ref", os.path.join(HERE, "fleet_ref.py"))
fr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fr)
fm = fr.fm
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g2_fleet.json")

WALL = {"entry_rows": {"wall": 126}, "variant_areas": ["wall"]}


def rows_and_inside():
    """the module's own reads after a world(): _entry_rows() and _inside_area of every link"""
    fr.STEPS.append({"op": "probe", "entry_rows": fm._entry_rows(),
                     "inside": {n: fm._inside_area(e) for n, e in sorted(fr.LINKS.items())}})


def main():
    fr.STEPS.clear()
    fr.CLOCK.t = 100.0
    # 1. defaults (no setting): ENTRY_ROWS has no wall -> no_area
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], None)
    rows_and_inside()
    fr.enter("lead", "wall")
    # 2. staging's setting: a stranger in the STORY instance of row 126 does not make the Wall busy
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "m2": {"account": 2, "row": 40, "inst": ["activity", 40]},
              "story": {"account": 7, "row": 126, "inst": ["activity", 126]}}, [[2, 1]], None, cfg=dict(WALL))
    rows_and_inside()
    fr.enter("lead", "wall")
    fr.answer("lead", [1.0, 2.0, 3.0])
    fr.answer("m2", [2.0, 2.0, 3.0])
    fr.run_sched()
    # 3. a stranger in the Wall's own (variant) instance: busy
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]},
              "x": {"account": 7, "row": 126, "inst": ["activity", 126, "wall"], "variant": "wall"}}, [], None, cfg=dict(WALL))
    rows_and_inside()
    fr.enter("lead", "wall")
    # 4. a stranger's launch under way into the variant instance: busy
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], [[["activity", 126, "wall"], [9]]], cfg=dict(WALL))
    fr.enter("lead", "wall")
    # 5. a fireteam member's launch under way into the variant: not busy (the group's own)
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "m2": {"account": 2, "row": 40, "inst": ["activity", 40]}},
             [[2, 1]], [[["activity", 126, "wall"], [2]]], cfg=dict(WALL))
    fr.enter("lead", "wall")
    # 6. entry_rows without variant_areas: the story instance's stranger is in ("activity", 126) = the area's key -> busy
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]},
              "story": {"account": 7, "row": 126, "inst": ["activity", 126]}}, [], None, cfg={"entry_rows": {"wall": 126}})
    rows_and_inside()
    fr.enter("lead", "wall")
    # 7. leave: the leader and a member on row 126; only the variant link is inside the Wall
    fr.world({"lead": {"account": 1, "row": 126, "inst": ["activity", 126, "wall"], "variant": "wall"},
              "m2": {"account": 2, "row": 126, "inst": ["activity", 126]},
              "m3": {"account": 3, "row": 126, "inst": ["activity", 126, "wall"], "variant": "wall"}},
             [[2, 1], [3, 1]], None, cfg=dict(WALL))
    rows_and_inside()
    fr.leave("m2", False)                  # the story mission: not inside
    fr.leave("lead", True)                 # the leader: itself + m3 (m2 is in the story)
    # 8. without variant_areas, the story player counts as inside the Wall
    fr.world({"m2": {"account": 2, "row": 126, "inst": ["activity", 126]}}, [], None, cfg={"entry_rows": {"wall": 126}})
    rows_and_inside()
    fr.leave("m2", False)
    # 9. an entry_rows override of a known area (a stand-in row) and the leader already inside it
    fr.world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], None, cfg={"entry_rows": {"crota": 125}})
    rows_and_inside()
    fr.enter("lead", "crota")
    fr.world({"lead": {"account": 1, "row": 125, "inst": ["activity", 125]}}, [], None, cfg={"entry_rows": {"crota": 125}})
    rows_and_inside()
    fr.enter("lead", "crota")
    fr.leave("lead", True)
    with open(OUT, "w") as f:
        json.dump({"module": "instance_fireteam_x360.py", "entry_rows_default": fm.ENTRY_ROWS, "steps": fr.STEPS}, f, indent=0)
    print("y12_g2_fleet: %d steps -> %s" % (len(fr.STEPS), os.path.relpath(OUT)))


if __name__ == "__main__":
    main()
