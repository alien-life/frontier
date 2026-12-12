#!/usr/bin/env python3
"""kinds.py <run>/dumps/squads_b<N>.json play/handover/world/scenarios/a40/sensors_b<N>.json [units_b<N>.json]
World agent, 2026-10-04: per placed squad slot of a bubble -> bundle/type/index, cells wanted, unit kind(s), body, position."""
import json, sys, collections
sq = json.load(open(sys.argv[1]))
sl = json.load(open(sys.argv[2]))
units = json.load(open(sys.argv[3])) if len(sys.argv) > 3 else None
by_slot = {s["slot"]: s for s in sl.get("slots") or []}
body = {}
if units:
    for u in units.get("units") or []:
        body[u.get("object")] = u.get("kind")
rows = []
for s in sq.get("squads") or []:
    m = by_slot.get(s["slot"], {})
    kinds = collections.Counter(u.get("kind", "?").split("+")[0] for u in s.get("unit_list") or [])
    pos = [u.get("position") for u in s.get("unit_list") or []][:1]
    rows.append({"slot": "%s/1/%s" % (m.get("bundle"), m.get("index")), "wanted": s.get("wanted_per_cell"), "alive": s.get("alive"),
                 "kinds": dict(kinds), "pos": pos[0] if pos else None})
for r in sorted(rows, key=lambda r: r["slot"]):
    print(json.dumps(r))
print("kinds:", dict(collections.Counter(k for r in rows for k in r["kinds"])))
