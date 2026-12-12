#!/usr/bin/env python3
"""Reference run of crucible_notice_x360.py and mission_notice_x360.py (X4, NOTES_X4 X4-5): grants (as the WorldServer's loot_roll line
records them: granted / not_granted, plus the catalog facts) fed to each layer's _collect over a fake hub, a fake clock and a captured
settle timer; the notices shown and the log lines. Writes tests/data/notices_ref.json; tests/notices_ref.rs replays it.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-social/tools/notices_ref.py"""
import importlib.util
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
HANDLERS = os.path.join(XD, "server", "handlers")
sys.dont_write_bytecode = True


def load(name, fname):
    spec = importlib.util.spec_from_file_location(name, os.path.join(HANDLERS, fname))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


cn = load("crucible_notice_ref", "crucible_notice_x360.py")
mn = load("mission_notice_ref", "mission_notice_x360.py")
P = "0009000000A10001"
ITEMS = {"1001": {"name": "Exodus Helm", "tier": "Legendary", "instanced": True},
         "1002": {"name": "Decoherent Engram (heavy, second set)", "tier": "Rare", "instanced": True},
         "1003": {"name": "Vanquisher VIII", "tier": "legendary ", "instanced": True},
         "1004": {"name": "Spinmetal", "tier": "Common", "instanced": False},
         "1005": {"name": "Thorn", "tier": "Exotic", "instanced": True},
         "1006": {"name": "Plain Engram", "tier": None, "instanced": True},
         "900": {"name": "x", "instanced": False}}


def grant(table, beat, granted, not_granted=None, char=0x9000):
    return {"xuid": P, "character_id": char, "table": table, "beat": beat, "granted": granted, "not_granted": not_granted or [], "items": ITEMS}


XP = lambda n, p=109: {"what": "xp", "progression": p, "amount": n}  # noqa: E731
CUR = lambda i, q: {"what": "currency", "index": i, "quantity": q}  # noqa: E731
DROP = lambda i, **k: dict({"what": "drop", "index": i, "quantity": 1}, **k)  # noqa: E731
LOST = lambda i=None, engram=None: {"what": "drop", "entry": {"index": i, "engram": engram}}  # noqa: E731

BEATS = {"lr_end_post": {"end": True, "kind": "strike", "name": "THE DEVILS' LAIR", "scenario": "cosmo_portal_lair"},
         "d_end_post": {"end": True, "kind": "mission", "name": "A Stranger's Call", "scenario": "earth_m1"},
         "lr_sepiks_loot": {"end": False, "kind": "strike", "name": "THE DEVILS' LAIR", "scenario": "cosmo_portal_lair"}}

STEPS = [
    {"layer": "crucible", "op": "grant", "g": grant("pvp_end", "xdr_match_end", [CUR(901, 8), XP(120, 120), CUR(899, 105), XP(1200), DROP(1001)])},
    {"layer": "crucible", "op": "grant", "g": grant("pvp_bonus", "xdr_match_end_bonus", [CUR(901, 2), DROP(1006), {"what": "other"}, DROP(1004, quantity=3)])},
    {"layer": "crucible", "op": "flush"},
    {"layer": "crucible", "op": "grant", "g": grant("pvp_end", "not_a_match_beat", [CUR(901, 8)])},
    {"layer": "crucible", "op": "flush"},
    {"layer": "crucible", "op": "grant", "g": grant("pvp_end", "xdr_match_end", [])},
    {"layer": "crucible", "op": "flush"},
    {"layer": "crucible", "op": "grant", "g": grant("pvp_end", "xdr_match_end", [DROP(1001), DROP(1005), DROP(1003), DROP(1006), DROP(1002), CUR(901, 1), XP(5)])},
    {"layer": "crucible", "op": "flush"},
    {"layer": "mission", "op": "grant", "g": grant("econ_strike", "econ_income:d1.strike_done", [CUR(900, 8), XP(100, 119)])},
    {"layer": "mission", "op": "advance", "s": 2},
    {"layer": "mission", "op": "grant", "g": grant("m5_strike_lair", "lr_end_post", [DROP(1003, overflow="vault"), CUR(899, 292), XP(2000)], [LOST(1002), LOST(None, "legendary")])},
    {"layer": "mission", "op": "grant", "g": grant("econ_more", "econ_income:d2.more", [CUR(899, 8)])},
    {"layer": "mission", "op": "flush"},
    {"layer": "mission", "op": "grant", "g": grant("econ_old", "econ_income:d1.old", [CUR(900, 1)])},
    {"layer": "mission", "op": "advance", "s": 9},
    {"layer": "mission", "op": "grant", "g": grant("m4_d", "d_end_post", [DROP(1005, overflow="postmaster:lost"), XP(10, 120)])},
    {"layer": "mission", "op": "flush"},
    {"layer": "mission", "op": "grant", "g": grant("boss", "lr_sepiks_loot", [DROP(1003, overflow="vault"), DROP(1001)], [LOST(1002)])},
    {"layer": "mission", "op": "grant", "g": grant("boss", "lr_sepiks_loot", [DROP(1001)], [LOST(None, None)])},
    {"layer": "mission", "op": "grant", "g": grant("boss", "lr_sepiks_loot", [DROP(1001)])},
    {"layer": "mission", "op": "grant", "g": grant("pe", "econ_income:d3.public_event_shack", [CUR(900, 10), XP(50, 119), XP(1500)])},
    {"layer": "mission", "op": "grant", "g": grant("pe2", "econ_income:d3.other", [DROP(1004, quantity=2)])},
    {"layer": "mission", "op": "flush"},
    {"layer": "mission", "op": "grant", "g": grant("unknown", "some_other_beat", [DROP(1001)])},
    {"layer": "mission", "op": "flush"},
    {"layer": "fit", "parts": ["A" * 40, "B" * 40, "C" * 30, "D"], "max": 100},
    {"layer": "fit", "parts": ["X" * 120, "Y"], "max": 100},
    {"layer": "short", "name": "Decoherent Engram (Heavy, Second Set)"},
    {"layer": "short", "name": "  odd   SECOND set  name "},
]


class Hub:
    def __init__(self):
        self.out = []

    def show(self, p, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default"):
        self.out.append([p, {"type": "show", "id": nid, "title": title, "sub": sub, "ttl_s": ttl_s}])
        return 1


class Catalog:
    def item(self, i):
        return dict(ITEMS.get(str(i), {}))


class NoTimer:
    def __init__(self, *a, **k):
        self.daemon = True

    def start(self):
        pass

    def cancel(self):
        pass


def main():
    hub = Hub()
    clock = {"t": 100.0}
    logs = []
    for mod in (cn, mn):
        st = mod._st()
        st.active = True
        st.hub_mod = type("M", (), {"get": staticmethod(lambda: hub)})
        st.log = lambda feature, **f: logs.append([feature, json.loads(json.dumps(f, default=str))])
        mod.threading.Timer = NoTimer
    mn._st().beats = BEATS
    mn.time.monotonic = lambda: clock["t"]
    cat = Catalog()
    outputs = []
    for s in STEPS:
        hub.out, logs[:] = [], []
        out = None
        mod = cn if s["layer"] == "crucible" else mn
        if s["op"] if "op" in s else None:
            pass
        if s["layer"] in ("crucible", "mission"):
            if s["op"] == "grant":
                g = s["g"]
                if (s["layer"] == "crucible" and g["beat"] in cn.MATCH_BEATS) or (s["layer"] == "mission" and (g["beat"].startswith(mn.INCOME_PREFIX) or g["beat"] in BEATS)):
                    if s["layer"] == "crucible":
                        cn._collect(P, {"id": g["character_id"]}, cat, g["table"], g["beat"], g["granted"])
                    else:
                        mn._collect(P, {"id": g["character_id"]}, cat, g["table"], g["beat"], g["granted"], g["not_granted"])
            elif s["op"] == "flush":
                out = {"reached": mod._flush(P)}
            elif s["op"] == "advance":
                clock["t"] += s["s"]
            out = dict(out or {}, sent=hub.out, logs=logs)
        elif s["layer"] == "fit":
            out = {"fit": cn.fit(s["parts"], s["max"]), "fit_m": mn.fit(s["parts"], s["max"])}
        elif s["layer"] == "short":
            out = {"short": mn.short_name(s["name"])}
        outputs.append(json.loads(json.dumps(out)))
    path = os.path.join(HERE, "..", "tests", "data", "notices_ref.json")
    with open(path, "w", encoding="utf-8") as f:
        json.dump({"about": "crucible_notice / mission_notice reference (frontier-social tools/notices_ref.py)", "player": P, "beats": BEATS,
                   "steps": STEPS, "outputs": outputs}, f, indent=1, sort_keys=True)
    print("notices_ref: %d steps -> %s" % (len(outputs), os.path.relpath(path)))


if __name__ == "__main__":
    main()
