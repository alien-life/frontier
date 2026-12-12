#!/usr/bin/env python3
"""
make_tower_sandbox.py - the Tower's NPCs as a sandbox file (World agent, 2026-10-04).

    python3 play/handover/world/make_tower_sandbox.py [--variant 21|22] [--check] [--out FILE]

Writes play/handover/world/sandbox_tower.json: scenario city_tower_default1, bubble 3 (the hangar / courtyard slice,
start handle 24), with what the live V230 host put into that slice's first snapshot in all eight captured Tower links
(play/handover/world/v230_tower.json):
  * 22 ACTORS spawned (actor Auth 0x80800868: generation 1, spawn 1 - the client creates the character the sensor's
    description names, ah_ref.actor_body); one of capture indices 21 / 22 is the per-instance variant (--variant);
  * the 22 TYPE-40 rows (definition 0x80800556, {u32 hash, u32 hash, flag}), constant per slot except 63 / 64, which
    follow the 21 / 22 variant [I: the identity / role of each actor];
  * squads 24 / 25 (one unit each) on objectives 3/1 / 3/2 (tasks 2, n 2), the slice's two wandering characters;
  * objects 49 / 50 (object Auth {+0x0 1, +0x4 1}).
Capture indices are mapped to the 1.00 slot list (play/handover/scenarios/city_tower_default1/sensors_b3.json, the same
bundle 8CC31436) by aligning the two slot-type sequences (difflib); a capture slot with no 1.00 partner is left out.
--check runs the section through the server's own placement code (server/sre_server/sandbox.py) and the client's
codec for every row.
"""
import difflib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
RE = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))
SENSORS = os.path.join(RE, "play", "handover", "scenarios", "city_tower_default1", "sensors_b3.json")
FACTS = os.path.join(HERE, "v230_tower.json")
OUT = os.path.join(HERE, "sandbox_tower.json")
BUNDLE = "8CC31436"
SCENARIO = "city_tower_default1"


def mapping(v230_types, slots):
    n = {s["index"]: s["type"] for s in slots if s["bundle"] == BUNDLE}
    vi, ni = sorted(v230_types), sorted(n)
    sm = difflib.SequenceMatcher(a=[v230_types[i] for i in vi], b=[n[i] for i in ni], autojunk=False)
    m = {}
    for blk in sm.get_matching_blocks():
        for k in range(blk.size):
            m[vi[blk.a + k]] = ni[blk.b + k]
    return m


def build(variant):
    facts = json.load(open(FACTS))
    slots = json.load(open(SENSORS))["slots"]
    v230 = {int(k): t for k, t in facts["v230_types"].items()}
    m = mapping(v230, slots)
    unmapped = []

    def slot(t, i):
        if i not in m:
            unmapped.append("%d/%d" % (t, i))
            return None
        assert v230[i] == t
        return "%s/%d/%d" % (BUNDLE, t, m[i])
    actors = list(facts["actors_spawned_all_links"]) + [int(variant)]
    rows = []
    for i in sorted(actors):
        s = slot(2, i)
        if s:
            rows.append({"slot": s, "builder": "actor", "args": {"spawn": True, "generation": 1}})
    t40 = facts["type40_variant_%s" % variant]
    for k in sorted(t40, key=int):
        s = slot(40, int(k))
        if s:
            h, flag = t40[k]
            rows.append({"slot": s, "auth": "80800556",
                         "value": {"0x0": {"0x0": h, "0x4": 3583924631 if flag else 2166136261, "0x8": flag},
                                   "0xC": {"0x0": 0, "0x4": []}}})
    for k in ("49", "50"):
        s = slot(4, int(k))
        if s:
            rows.append({"slot": s, "value": {"0x0": 1, "0x4": 1, "0x8": {"0x0": 2166136261, "0x4": -1, "0x6": -1},
                                              "0x10": {"0x0": 0, "0x10": []}}})
    squads, objectives = [], []
    for sq, ob in ((24, 1), (25, 2)):
        s, o = slot(1, sq), slot(3, ob)
        if s and o:
            squads.append({"select": s, "objective": o, "units": [1], "generation": 1, "i54": 1, "task": 0})
            objectives.append({"slot": o, "tasks": [2, 2, 2], "n": 2})
    doc = {"_comment": [
        "World agent 2026-10-04 - TEST FILE for the Tower's NPCs (written by play/handover/world/make_tower_sandbox.py,",
        "variant %s): what the live V230 host placed in the Tower's bubble 3 (actors, type-40 rows, two wandering squads," % variant,
        "two objects), capture indices aligned to the 1.00 slot list by slot type. Not for play sessions until tested."],
        "default_units": [1],
        "scenarios": {SCENARIO: {"strict_slots": True, "bubbles": {"3": {
            "squads": squads, "objectives": objectives, "rows": rows, "delay": 1.0,
            "_what": "%d actors spawned, %d type-40 rows, %d squads, objects 2; capture slots without a 1.00 partner: %s"
                     % (sum(1 for r in rows if r.get("builder") == "actor"), sum(1 for r in rows if r.get("auth") == "80800556"),
                        len(squads), ", ".join(unmapped) or "none")}}}}}
    return doc


def check(doc, path):
    sys.path.insert(0, os.path.join(RE, "server"))
    sys.path.insert(0, os.path.join(RE, "tools"))
    from sre_server import sandbox, activityhost  # noqa: E402
    mod, host = activityhost.ref()
    cfg = {"ah_sandbox_file": path}
    loaded, problems = sandbox.load(cfg)
    slots = json.load(open(SENSORS))["slots"]
    rows, notes, placed = sandbox.placement_rows(host, mod, loaded, cfg, SCENARIO, 3, slots)
    print("load problems:", problems or "none")
    print("placement: %d rows (%d squads), notes: %s" % (len(rows), len(placed), notes or "none"))
    bad = 0
    facts = {"time": 100, "bubble": 3}
    for r in rows:                                    # every row through the engine's own resolver (ah_ref encoders)
        try:
            activityhost.Engine._resolve_row(None, r, slots, facts, mod, host)
        except Exception as exc:  # noqa: BLE001
            bad += 1
            print("  row %s does not build: %s" % (r.get("slot"), exc))
    print("rows that do not build:", bad)
    return not problems and not bad


def main():
    variant = sys.argv[sys.argv.index("--variant") + 1] if "--variant" in sys.argv else "22"
    out = os.path.abspath(sys.argv[sys.argv.index("--out") + 1]) if "--out" in sys.argv else OUT
    doc = build(variant)
    with open(out, "w") as f:
        f.write(json.dumps(doc, indent=1) + "\n")
    print(doc["scenarios"][SCENARIO]["bubbles"]["3"]["_what"])
    if "--check" in sys.argv:
        return 0 if check(doc, out) else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
