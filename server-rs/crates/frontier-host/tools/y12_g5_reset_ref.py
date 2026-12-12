#!/usr/bin/env python3
"""Y12 parity (AUDIT_A1 G5 row: chat_cmd_x360 /reset-instance in a raid phase). Two halves of the Python path:
 1. chat_cmd_x360.fire_reset in a raid phase (its seams faked): what it hands instance_beacon raid_restart (the origin link, the phase,
    by "reset:<requester>", the delay reset_raid_delay_s) and what it makes of the answer (ok, how, the fireteam line, the cooldown);
 2. instance_beacon_x360.raid_restart(origin, cfg, phase, by, delay 2.0) itself over the fakes of server/tests/test_moon_raid.py (as
    raid_ref.py) with the real moon_beacons.json raid section: the answer, the restart log, a second ask = the same wipe, the relaunch
    chains 2 s later, a later reset after the guard = restart n 2.
Writes tests/data/y12_g5_reset_ref.json; tests/y12_g5_reset_ref.rs replays half 2 through the Rust RaidFeature's Command "raid_reset"
(the form frontier-server social_facts.rs reset_instance sends) and checks half 1's hand-off against social_facts / chat_cmd.rs.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g5_reset_ref.py"""
import contextlib
import importlib.util
import json
import os
import sys
import threading
import types

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
TESTS = os.path.join(XD, "server", "tests")
HANDLERS = os.path.join(XD, "server", "handlers")
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g5_reset_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, TESTS)
sys.path.insert(0, os.path.join(ROOT, "destiny_re", "server"))

spec = importlib.util.spec_from_file_location("xdr_y12_tmr", os.path.join(TESTS, "test_moon_raid.py"))
TMR = importlib.util.module_from_spec(spec)
spec.loader.exec_module(TMR)

REC = {"chains": [], "host": [], "notices": [], "events": [], "logs": []}


class Hub:
    def show_for(self, engine, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default", cls=None):
        REC["notices"].append({"account": engine.__dict__.get("account_id"), "nid": nid, "title": title, "countdown": countdown_s})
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


# ---- half 1: chat_cmd fire_reset's hand-off ---------------------------------------------------------------------------------------------
def fire_reset_handoff():
    cc_spec = importlib.util.spec_from_file_location("xdr_y12_chat_cmd", os.path.join(HANDLERS, "chat_cmd_x360.py"))
    cc = importlib.util.module_from_spec(cc_spec)
    sys.modules["xdr_y12_chat_cmd"] = cc
    cc_spec.loader.exec_module(cc)
    out = {"calls": [], "lines": [], "results": []}
    ph = {"id": "phogoth", "row": 176, "scenario": "moon_portal_2"}

    class L:
        def __init__(self, n):
            self.name, self.left = n, False
            self.__dict__["xdr_beacon_hcfg"] = {"h": n}

    a, f = L("A"), L("F")

    class Beacon:
        answer = {"ok": True, "dup": False, "restart_in_s": 2.0, "phase": "phogoth", "by": None}

        def raid_restart(self, link, cfg, p, by, delay):
            out["calls"].append({"origin": link.name, "cfg": cfg, "phase": p["id"], "by": by, "delay_s": delay})
            return dict(self.answer, by=by)

        def _as(self, link):
            return contextlib.nullcontext()

    b = Beacon()
    st = types.SimpleNamespace(lock=threading.RLock(), cooldown={}, resets={}, clock=lambda: 500.0)
    cc._st = lambda: st
    cc._chat = lambda: types.SimpleNamespace(inst_tag=lambda i: "inst", _activity_index=lambda i: 176)
    cc._ctx = lambda: {}
    cc._ft_targets = lambda inst, by, ctx: ["0009F10000000021"]
    cc._check_reset = lambda *a, **k: (ph, "0009F10000000021")
    cc._beacon = lambda: b
    cc._raid_phase = lambda link: ph
    cc._cfg = lambda: {"reset_raid_delay_s": 2.0}
    cc._softlock = lambda *a, **k: None
    cc._channel_line = lambda targets, ch, text: out["lines"].append(text)
    cc._log = lambda *a, **k: None
    for links, rec_link, answer in (([a, f], f, True), ([a], f, True), ([a, f], a, False)):
        cc._live = (lambda ls: (lambda inst: list(ls)))(links)
        Beacon.answer = dict(Beacon.answer, ok=answer)
        st.cooldown.clear()
        rec = {"by": "0009F10000000002", "for": "0009F10000000023", "admin": True, "inst": object(), "link": rec_link,
               "leader": "0009F10000000021", "phase": "phogoth"}
        res = cc.fire_reset(rec)
        out["results"].append({"res": json.loads(json.dumps(res)), "cooldown": sorted(st.cooldown)})
    return out


# ---- half 2: raid_restart -----------------------------------------------------------------------------------------------------------------
def raid_restart_steps():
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
    inst = M.Inst()
    links = {}
    for who, acc, ch in (("A", 21, 22), ("F", 23, 24)):
        e = TMR.Link("0009F100000000%02X" % acc, "moon_portal_2", 8, account=acc, row=176, cid=ch, shared=inst)
        e.__dict__["account_id"] = acc
        links[who] = e
        inst.members.append(e)
    ph = mod._raid_phase_of(links["A"], {})
    steps = []

    def run(op, **kw):
        ans = None
        if op == "reset":
            ans = json.loads(json.dumps(mod.raid_restart(links[kw["origin"]], {}, ph, kw["by"], kw["delay_s"])))
        elif op == "advance":
            T["now"] = kw["to"]
            while True:
                due = sorted([x for x in sched.q if x[0] <= T["now"]], key=lambda x: (x[0], x[1]))
                if not due:
                    break
                sched.q.remove(due[0])
                due[0][2]()
        rec = take()
        rec["timers"] = sorted(round(x[0] - T["now"], 3) for x in sched.q)
        steps.append({"op": op, "args": kw, "answer": ans, "out": rec, "now": T["now"]})

    BY = "reset:0009F10000000002"
    run("reset", origin="F", by=BY, delay_s=2.0)         # fire_reset's origin = the requester's link (F), not the first member
    run("advance", to=1001.0)
    run("reset", origin="A", by="reset:0009F10000000021", delay_s=2.0)   # inside the wipe: the same restart
    run("advance", to=1002.0)
    run("advance", to=1004.0)
    run("advance", to=1030.0)
    run("reset", origin="A", by=BY, delay_s=2.0)         # after RESTART_GUARD_S: a new restart (n 2)
    run("advance", to=1032.0)
    return {"phase": ph["id"], "row": ph["row"], "steps": steps}


def main():
    doc = {"fire_reset": fire_reset_handoff(), "raid_restart": raid_restart_steps()}
    with open(OUT, "w") as fh:
        json.dump(doc, fh, indent=1, sort_keys=True)
    print("wrote", OUT, len(doc["raid_restart"]["steps"]), "steps")


if __name__ == "__main__":
    main()
