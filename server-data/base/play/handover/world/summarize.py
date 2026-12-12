#!/usr/bin/env python3
"""summarize.py RUN_DIR -> play/handover/world/patrol_bubbles.json (World agent, 2026-10-04).
Per patrol bubble with a slot list: the bubble's own bundles, slot counts by type, and the squads the collection run
placed (unit kind, cells, position) from <run>/dumps/squads_b<N>.json."""
import collections, glob, json, os, re, sys
RE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..")
run = sys.argv[1]
out = {}
for f in sorted(glob.glob(os.path.join(RE, "play/handover/world/scenarios/a40/sensors_b*.json")), key=lambda p: int(re.findall(r"b(\d+)", p)[-1])):
    b = int(re.findall(r"b(\d+)", f)[-1])
    sl = json.load(open(f))
    seen, own = set(), []
    for s in sl["slots"]:                     # a dump can list one sensor under several registry slots: keep the first
        k = (s["bundle"], s["type"], s["index"])
        if s.get("bubble") == b and k not in seen:
            seen.add(k)
            own.append(s)
    types = collections.Counter(s["type"] for s in own)
    bundles = collections.Counter(s["bundle"] for s in own)
    by_slot = {s["slot"]: s for s in sl["slots"]}
    sq = {}
    p = os.path.join(run, "dumps", "squads_b%d.json" % b)
    if os.path.exists(p):
        try:
            d = json.load(open(p))
        except Exception:
            d = {}
        for s in d.get("squads") or []:
            m = by_slot.get(s["slot"], {})
            ul = s.get("unit_list") or []
            sq["%s/1/%s" % (m.get("bundle"), m.get("index"))] = {"cells": len(s.get("wanted_per_cell") or []),
                "kind": (ul[0].get("kind", "?").split("+")[0] if ul else None), "pos": (ul[0].get("position") if ul else None)}
    out[str(b)] = {"bundles": dict(bundles), "slot_types": {str(k): v for k, v in sorted(types.items())},
                   "squads": len([s for s in own if s["type"] == 1]), "actors": types.get(2, 0), "ai_objectives": types.get(3, 0),
                   "triggers_29": types.get(29, 0), "player_objectives_32": types.get(32, 0), "squad_reads": sq,
                   "kinds": dict(collections.Counter(v["kind"] for v in sq.values() if v["kind"]))}
json.dump(out, open(os.path.join(RE, "play/handover/world/patrol_bubbles.json"), "w"), indent=1)
for b, v in out.items():
    print("b%-2s squads %3d actors %2d aiobj %2d trig %2d pobj %2d | bundles %s | kinds %s" % (b, v["squads"], v["actors"], v["ai_objectives"], v["triggers_29"], v["player_objectives_32"], v["bundles"], v["kinds"]))
