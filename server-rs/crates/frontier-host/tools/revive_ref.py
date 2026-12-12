#!/usr/bin/env python3
"""Y9 reference run of instance_beacon_x360.py's RAID-DZ / RAID-WF stranded rules (`stranded_tick`, `_death_seen`, `_nobody_reset`) with
and without darkness_x360's `xdr_revive_only` mark on the link's engine, over beacon_ref.py's harness (the real module over
server/tests/test_instance_beacon.py's fakes, the Moon's world beacons, stranded_in_place on). Writes tests/data/revive_ref.json in
beacon_ref.json's shape; tests/beacon_ref.rs replays it through frontier_host::beacon::Beacons with `LinkView.revive_only` set as the
host's beacon feature sets it from darkness's REVIVE_ONLY bus event.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-host/tools/revive_ref.py"""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)
import beacon_ref as BR  # noqa: E402

OUT = os.path.join(HERE, "..", "tests", "data", "revive_ref.json")


def main():
    S = BR.B.SETTINGS
    W = dict(S, world_beacons_file=BR.WORLD, world_consoles=["*"], raid=True, hellmouth_jump=True, stranded_in_place=True)
    wb = {b["id"]: b for b in json.load(open(BR.WORLD))["beacons"]}
    R6 = "act_moon_m6_reactor@moon"
    m6 = wb["raid_m6_exit"]["pos"]
    body = [m6[0] + 30, m6[1], m6[2]]
    fall = [m6[0] + 30, m6[1], -1500.0]

    def downed(t0, mark):
        """a raider in the lens (bubble 8): body seen, a death, no body; a teammate's revive, the body, gone again; a fall out of the map"""
        s = []
        if mark:
            s.append({"op": "set", "link": "L1", "attrs": {"xdr_revive_only": "raid_sardok"}, "now": t0})
        s += [{"op": "tick", "link": "L1", "now": t0}, {"op": "answer", "pos": body}, {"op": "run"},
              {"op": "death", "link": "L1", "ints": [750], "names": ["player_death"], "now": t0 + 1.0},
              {"op": "answer", "ok": False, "now": t0 + 2.0}, {"op": "run"},
              {"op": "tick", "link": "L1", "now": t0 + 13.0},            # no body 11 s (stranded_s 10)
              {"op": "tick", "link": "L1", "now": t0 + 25.0},            # dead 24 s (stranded_dead_s 20)
              {"op": "death", "link": "L1", "ints": [214, 758, 726, 972, 1277, 535], "now": t0 + 40.0},   # a teammate's revive (run dz5)
              {"op": "answer", "pos": body, "now": t0 + 41.0}, {"op": "run"},
              {"op": "answer", "ok": False, "now": t0 + 42.0}, {"op": "run"},
              {"op": "tick", "link": "L1", "now": t0 + 55.0},
              {"op": "tick", "link": "L1", "now": t0 + 75.0},
              {"op": "answer", "pos": fall, "now": t0 + 76.0}, {"op": "run"},
              {"op": "tick", "link": "L1", "now": t0 + 120.0}]
        return s

    links = {"L1": {"player": "R1", "account": 41, "scenario": R6, "bubble": 8, "inst": "i5"}}
    sc = [("raid_revive_only", W, downed(8000.0, True), links, {}),
          ("raid_no_revive_only", W, downed(9000.0, False), links, {})]
    # a body that was there and vanished (no death incident): ordered after stranded_s without the mark, left alone with it
    for name, mark in (("raid_body_gone", False), ("raid_body_gone_revive_only", True)):
        t0 = 10000.0
        s = [{"op": "set", "link": "L1", "attrs": {"xdr_revive_only": "raid_sardok"}, "now": t0}] if mark else []
        s += [{"op": "tick", "link": "L1", "now": t0}, {"op": "answer", "pos": body}, {"op": "run"},
              {"op": "answer", "ok": False, "now": t0 + 1.0}, {"op": "run"},
              {"op": "tick", "link": "L1", "now": t0 + 6.0},
              {"op": "tick", "link": "L1", "now": t0 + 12.0}]
        sc.append((name, W, s, links, {}))
    out = [BR.run_measured(name, settings, steps, ls, meas) for name, settings, steps, ls, meas in sc]
    with open(OUT, "w") as f:
        json.dump({"about": "tools/revive_ref.py: instance_beacon_x360 stranded rules with / without xdr_revive_only",
                   "fixture": json.load(open(BR.B.FIXTURE_BEACONS)), "areas": BR.B.AREAS,
                   "inside": {k: sorted(v) for k, v in BR.B.INSIDE.items()}, "scenarios": out}, f, indent=1)
    print("revive_ref: %d scenarios, %d steps -> %s" % (len(out), sum(len(s["steps"]) for s in out), OUT))


if __name__ == "__main__":
    main()
