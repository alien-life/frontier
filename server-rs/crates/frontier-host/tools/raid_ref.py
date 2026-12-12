#!/usr/bin/env python3
"""Reference run of the raid layer of XeniaDestiny/server/handlers/instance_beacon_x360.py (X1, NOTES_X1 X1-19): the phase chain, the
princes' gate, the vanish look-again, the darkness restart and the return's arrival, driven over the fakes of server/tests/test_moon_raid.py
(engines, an instance, a recording hub, scheduler and xdr_events) with the real moon_beacons.json raid section and a fake clock.
Writes tests/data/raid_ref.json; tests/raid_ref.rs replays every step through frontier_host::raid::Raid and compares the outputs.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-host/tools/raid_ref.py"""
import importlib.util
import json
import os
import sys
import types

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
TESTS = os.path.join(XD, "server", "tests")
WORLD = os.path.join(XD, "server", "instances", "moon_beacons.json")
OUT = os.path.join(HERE, "..", "tests", "data", "raid_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, TESTS)

spec = importlib.util.spec_from_file_location("xdr_raid_ref_tmr", os.path.join(TESTS, "test_moon_raid.py"))
TMR = importlib.util.module_from_spec(spec)
spec.loader.exec_module(TMR)

REC = {"chains": [], "host": [], "notices": [], "events": [], "logs": []}


class Hub:
    def __init__(self):
        self.shown = []

    def show_for(self, engine, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default", cls=None):
        REC["notices"].append({"account": engine.__dict__.get("account_id"), "nid": nid, "title": title, "sub": sub, "countdown": countdown_s,
                               "ttl": ttl_s, "cls": cls, "cancel": False})
        return 1

    def cancel_for(self, engine, nid):
        REC["notices"].append({"account": engine.__dict__.get("account_id"), "nid": nid, "cancel": True})
        return 1

    def player_for_engine(self, engine):
        return engine.player


class Sched:
    def __init__(self):
        self.q, self.n = [], 0

    def __call__(self, delay, fn):
        self.n += 1
        self.q.append((T["now"] + float(delay), self.n, fn))


T = None


def queue(c):
    if c.get("cmd") == "chain":
        REC["chains"].append({"character": int(c["player"]), "row": int(c["args"][0]), "chain_s": float(c["args"][1]), "serial": c["serial"]})
    else:
        REC["host"].append({"cmd": c["cmd"], "args": c["args"], "character": c["character_id"], "serial": c["serial"]})


def log(note, **kw):
    kw.pop("reached", None)
    REC["logs"].append({"note": note[len("instance_beacon_"):] if note.startswith("instance_beacon_") else note,
                        "fields": json.loads(json.dumps(kw, default=list))})


def take():
    out = {k: list(v) for k, v in REC.items()}
    for v in REC.values():
        v.clear()
    return out


def main():
    global T
    mod, hub0, fleet, sched0, ns, E, queued = TMR.fresh()
    T = TMR.now()
    hub, sched = Hub(), Sched()
    ev = types.ModuleType("xdr_events")

    def emit(topic, **fields):
        REC["events"].append({"topic": topic, "fields": json.loads(json.dumps(fields))})
        return 1
    ev.emit = emit
    sys.modules["xdr_events"] = ev
    mod.STATE.update(hub=hub, schedule=sched, queue=queue, queue_host=queue, log=log, seq=0, launch_pending={})
    T["now"] = 1000.0
    mod.STATE["cfg"]["raid_netops"] = False
    M = TMR._mb()
    insts, links = {}, {}
    steps = []

    def step(s):
        out = None
        op = s["op"]
        if op == "instance":
            inst = M.Inst()
            insts[s["id"]] = inst
            for m in s["members"]:
                e = TMR.Link(m["player"], s["scenario"], 8, account=m["account"], row=m.get("row"), cid=m["character"], shared=inst)
                e.__dict__["account_id"] = m["account"]
                links[m["link"]] = e
                inst.members.append(e)
        elif op == "leave":
            e = links[s["link"]]
            e.left = True
            for inst in insts.values():
                if e in inst.members:
                    inst.members.remove(e)
        elif op == "placed":
            info = {"bubble": 8, "gen": s["gen"]}            # a new record object = a new placement (id(info))
            for e in insts[s["inst"]].members:
                e.placed = {s["slot"]: info}
        elif op == "alive":
            e = links[s["link"]]                             # Y9: this console's own squad row (activityhost engine.squads)
            sq = e.__dict__.setdefault("squads", {})
            sq[mod._slot_key(s["slot"])] = {"alive": s["alive"]}
        elif op == "tick":
            mod.raid_clones_tick(links[s["link"]], {}, now=T["now"])
        elif op == "claim":
            mod._note_raid_claim(links[s["link"]], s["slot"], {"slot": s["slot"]})
        elif op == "wiped":
            mod._raid_event(links[s["link"]], {}, "squad_wiped", {"slot": s["slot"]})
        elif op == "darkness":
            out = mod.raid_darkness_wipe(links[s["link"]], {}, "test", delay_s=s["delay_s"], notice=s.get("notice", ""))
            out = json.loads(json.dumps(out))
        elif op == "advance":
            T["now"] = s["to"]
            while True:
                due = sorted([x for x in sched.q if x[0] <= T["now"]], key=lambda x: (x[0], x[1]))
                if not due:
                    break
                x = due[0]
                sched.q.remove(x)
                x[2]()
        elif op == "arrival":
            e = TMR.Link("ARR", s["scenario"], 2, account=s["account"], row=s["row"], cid=s["character"])
            raw = {"ah_start_bubble": 48, "ah_start_zone": "2EA8FB98"}
            got = E._cfg(e, dict(raw))
            out = None if got == raw else {"start_bubble": got["ah_start_bubble"], "start_zone": got.get("ah_start_zone")}
        else:
            raise ValueError(op)
        rec = take()
        rec["timers"] = sorted(round(x[0] - T["now"], 3) for x in sched.q)
        rec["pending"] = sorted([{"character": int(k, 16), "row": v["row"], "phase": v.get("phase"), "serial": v["serial"],
                                  "start": None if not v.get("start") else [v["start"][0], v["start"][1]]}
                                 for k, v in (mod.STATE.get("launch_pending") or {}).items()], key=lambda d: d["character"])
        steps.append({"step": s, "out": rec, "answer": out, "now": T["now"]})

    SARDOK, PHOGOTH, CROTA = "879F48FA/1/26", "7AE7A451/1/4", "502EF696/1/35"
    DAKOOR, GAROK = "502EF696/1/42", "502EF696/1/49"
    A = {"link": 1, "player": "0009F10000000011", "account": 11, "character": 0x0200000000000411}
    B = {"link": 2, "player": "0009F10000000012", "account": 12, "character": 0x0200000000000412}
    C = {"link": 3, "player": "0009F10000000013", "account": 13, "character": 0x0200000000000413}
    script = [
        # Sardok: a despawn (no claim) -> not_slain + the vanish look-again, then a claimed kill -> slain once, countdown, chains into 176
        {"op": "instance", "id": "m6", "scenario": "act_moon_m6_reactor", "members": [dict(A, row=177), dict(B, row=177)]},
        {"op": "wiped", "link": 1, "slot": SARDOK},
        {"op": "advance", "to": 1010.0},
        {"op": "claim", "link": 2, "slot": SARDOK},
        {"op": "wiped", "link": 2, "slot": SARDOK},
        {"op": "wiped", "link": 1, "slot": SARDOK},
        {"op": "advance", "to": 1014.0},
        {"op": "advance", "to": 1015.5},
        {"op": "advance", "to": 1026.0},
        {"op": "advance", "to": 1030.0},
        # Phogoth with three: the darkness wipe -> one restart (a second ask is the same wipe), relaunch; then the kill; a leaver before the launch
        {"op": "instance", "id": "p2", "scenario": "moon_portal_2", "members": [dict(A, row=176), dict(B, row=176), dict(C, row=176)]},
        {"op": "darkness", "link": 2, "delay_s": 6.0, "notice": ""},
        {"op": "advance", "to": 1033.0},
        {"op": "darkness", "link": 1, "delay_s": 6.0, "notice": "wiped"},
        {"op": "advance", "to": 1036.0},
        {"op": "advance", "to": 1040.0},
        {"op": "advance", "to": 1060.0},
        {"op": "darkness", "link": 3, "delay_s": 4.0, "notice": "the darkness"},
        {"op": "advance", "to": 1065.0},
        {"op": "claim", "link": 3, "slot": PHOGOTH},
        {"op": "wiped", "link": 3, "slot": PHOGOTH},
        {"op": "darkness", "link": 1, "delay_s": 6.0},
        {"op": "advance", "to": 1069.0},
        {"op": "leave", "link": 3},
        {"op": "advance", "to": 1082.0},
        # the Sword of Crota: the princes' gate (one prince despawns first: the vanish counts its later claim), then Crota -> RAID COMPLETE
        {"op": "instance", "id": "m4", "scenario": "act_moon_m4_uppercitadel", "members": [dict(A, row=186), dict(B, row=186)]},
        {"op": "claim", "link": 1, "slot": DAKOOR},
        {"op": "wiped", "link": 1, "slot": DAKOOR},
        {"op": "advance", "to": 1100.0},
        {"op": "wiped", "link": 2, "slot": GAROK},
        {"op": "advance", "to": 1105.0},
        {"op": "claim", "link": 2, "slot": GAROK},
        {"op": "advance", "to": 1120.0},
        {"op": "advance", "to": 1130.0},
        {"op": "wiped", "link": 2, "slot": GAROK},
        {"op": "claim", "link": 1, "slot": "502EF696/2/36"},
        {"op": "wiped", "link": 1, "slot": CROTA},
        {"op": "darkness", "link": 2, "delay_s": 6.0},
        {"op": "advance", "to": 1134.0},
        {"op": "advance", "to": 1170.0},
        # the return's arrival: start bubble 2 zone 767553F6; a phase launch has none; nothing pending -> nothing
        {"op": "arrival", "scenario": "moon_patrols_1", "row": 41, "account": 11, "character": A["character"]},
        {"op": "arrival", "scenario": "moon_patrols_1", "row": 41, "account": 11, "character": A["character"]},
        # a vanish that is lost: no claim twice past vanish_max
        {"op": "instance", "id": "m6b", "scenario": "act_moon_m6_reactor", "members": [dict(C, row=177)]},
        {"op": "wiped", "link": 3, "slot": SARDOK},
        {"op": "advance", "to": 1190.0},
        {"op": "wiped", "link": 3, "slot": SARDOK},
        {"op": "advance", "to": 1210.0},
        {"op": "wiped", "link": 3, "slot": SARDOK},
        {"op": "advance", "to": 1230.0},
        # RAID3-M the clones (timer trigger, raid_netops off): armed at Phogoth's placement, spawned after_s later by the holder, saved by
        # a claimed wipe inside the window; a second instance misses the window -> the wipe = the restart (relaunch 6 s later), a new
        # placement after it arms attempt 2
        {"op": "instance", "id": "c1", "scenario": "moon_portal_2", "members": [dict(A, row=176), dict(B, row=176)]},
        {"op": "placed", "inst": "c1", "slot": PHOGOTH, "gen": 1},
        {"op": "tick", "link": 1},
        {"op": "tick", "link": 2},
        {"op": "advance", "to": 1290.0},
        {"op": "tick", "link": 1},
        {"op": "tick", "link": 2},
        {"op": "advance", "to": 1300.0},
        {"op": "claim", "link": 2, "slot": "7AE7A451/1/33"},
        {"op": "wiped", "link": 2, "slot": "7AE7A451/1/33"},
        {"op": "tick", "link": 1},
        {"op": "instance", "id": "c2", "scenario": "moon_portal_2", "members": [dict(A, row=176), dict(B, row=176)]},
        {"op": "placed", "inst": "c2", "slot": PHOGOTH, "gen": 2},
        {"op": "tick", "link": 1},
        {"op": "advance", "to": 1360.0},
        {"op": "tick", "link": 1},
        {"op": "advance", "to": 1450.0},
        {"op": "tick", "link": 2},
        {"op": "wiped", "link": 2, "slot": "7AE7A451/1/33"},
        {"op": "advance", "to": 1456.0},
        {"op": "tick", "link": 1},
        {"op": "placed", "inst": "c2", "slot": PHOGOTH, "gen": 3},
        {"op": "tick", "link": 1},
        {"op": "advance", "to": 1460.0},
        # outside a raid phase: darkness is refused
        {"op": "instance", "id": "patrol", "scenario": "moon_patrols_1", "members": [dict(A, row=41)]},
        {"op": "darkness", "link": 1, "delay_s": 6.0},
        # Y9 vanish "back": Sardok's squad 0 alive without a claim, then the origin console's row shows him again (a passing 0) -> no
        # replacement; a second 0 with only the OTHER console reporting him alive -> the origin's own read decides: replaced
        {"op": "instance", "id": "m6c", "scenario": "act_moon_m6_reactor", "members": [dict(A, row=177), dict(B, row=177)]},
        {"op": "wiped", "link": 1, "slot": SARDOK},
        {"op": "alive", "link": 1, "slot": SARDOK, "alive": 1},
        {"op": "advance", "to": 1480.0},
        {"op": "alive", "link": 1, "slot": SARDOK, "alive": 0},
        {"op": "alive", "link": 2, "slot": SARDOK, "alive": 2},
        {"op": "wiped", "link": 1, "slot": SARDOK},
        {"op": "advance", "to": 1500.0},
    ]
    for s in script:
        step(s)
    raw = json.load(open(WORLD, encoding="utf-8"))
    doc = {"world": {"raid": raw["raid"]}, "cfg": {k: mod.STATE["cfg"].get(k) for k in ("chain_s", "launch_stagger_s", "launch_lead_s",
                                                                                        "launch_ttl_s", "vanish_s", "vanish_max")},
           "players": {str(m["link"]): m["player"] for m in (A, B, C)}, "steps": steps}
    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, sort_keys=True)
    print("raid_ref: %d steps -> %s" % (len(steps), os.path.relpath(OUT)))


if __name__ == "__main__":
    main()
