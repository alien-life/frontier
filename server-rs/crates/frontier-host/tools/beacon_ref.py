#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/instance_beacon_x360.py's BEACONS (X1d, NOTES_X1 X1-28): the patrol entries, the area
exits, the prompt protocol (prompt_done, the fresh where, duplicates / stale / disabled / out of range), the walk-off quiet, the
owner link, the auto leave, and the Moon's world beacons (the light trigger's transfer + arrival watch, the exit launch, the Hellmouth
death trigger's launch, the stranded rescue), driven over the fakes of server/tests/test_instance_beacon.py (engines, hub, scheduler,
instance layer) with recording fleet / queue / log and a fake clock. Writes tests/data/beacon_ref.json; tests/beacon_ref.rs replays
every step through frontier_host::beacon::Beacons and compares the outputs.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-host/tools/beacon_ref.py"""
import importlib.util
import json
import os
import sys
import threading

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
TESTS = os.path.join(XD, "server", "tests")
WORLD = os.path.join(XD, "server", "instances", "moon_beacons.json")
OUT = os.path.join(HERE, "..", "tests", "data", "beacon_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, TESTS)

spec = importlib.util.spec_from_file_location("xdr_beacon_ref_tib", os.path.join(TESTS, "test_instance_beacon.py"))
B = importlib.util.module_from_spec(spec)
spec.loader.exec_module(B)

REC = {"sends": [], "notices": [], "requests": [], "fleet": [], "chains": [], "orders": [], "returns": [], "placed": [], "launches": [],
       "sched": [], "logs": []}


def jsonable(v):
    return json.loads(json.dumps(v, default=lambda o: sorted(o) if isinstance(o, (set, frozenset)) else list(o)))


class Hub(B.FakeHub):
    def send_for_engine(self, engine, msg):
        REC["sends"].append([engine.player, jsonable(msg)])
        return 1

    def show_for(self, engine, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default"):
        REC["notices"].append([engine.player, nid, title, sub, ttl_s])
        return 1

    def request_for_player(self, player, kind, payload=None, callback=None, timeout_s=8.0):
        n = super().request_for_player(player, kind, payload, callback, timeout_s)
        if n:
            REC["requests"].append([player, kind])
        return n


class Fleet:
    def __init__(self):
        self.members = set()          # players who are NOT leaders
        self.enter_ok = True
        self.teams = {}               # account -> [links]

    def is_leader(self, engine):
        return engine.player not in self.members

    def fireteam_of(self, link):
        return {"leader": None, "members": self.teams.get(link.__dict__.get("account_id"), [link])}

    def enter(self, engine, area, leader_link=None):
        REC["fleet"].append(["enter", engine.player, area])
        if not self.enter_ok:
            return {"ok": False, "why": "busy"}
        return {"ok": True, "present": [{"character_id": engine.character["id"], "account_id": engine.__dict__["account_id"]}], "skipped": []}

    def leave(self, engine, as_leader=False):
        REC["fleet"].append(["leave", engine.player, bool(as_leader)])
        return {"ok": True, "as_leader": as_leader, "returned": [{"account_id": engine.__dict__["account_id"]}]}


class Sched:
    def __init__(self):
        self.q = []

    def __call__(self, delay, fn):
        REC["sched"].append(round(float(delay), 4))
        self.q.append(fn)

    def run(self):
        q, self.q = self.q, []
        for fn in q:
            fn()


class Inst:
    def __init__(self):
        self.lock = threading.RLock()
        self.members = []

    def live(self):
        return [m for m in self.members if not m.left]


class Eng(B.FakeEngine):
    def __init__(self, player, account, scenario, bubble, level=20, caps=("markers", "prompt"), inst=None):
        super().__init__(player, scenario=scenario, bubble=bubble, level=level, caps=caps, account=account, shared=True)
        self.instance = inst if inst is not None else object()
        self.member_index = account

    def _order_transfer(self, cfg, log, spec, why, default_members="all"):
        REC["orders"].append([self.player, jsonable(dict(spec, why=why))])
        return [self.member_index]


def take():
    out = {k: list(v) for k, v in REC.items()}
    for v in REC.values():
        v.clear()
    return out


def run(name, settings, steps_in, links_in):
    """one scenario: a fresh module, the links, the steps; -> its record"""
    mod, hub0, fleet0, sched0, ns, Engine = B.fresh_module(settings)
    hub, fleet, sched = Hub(), Fleet(), Sched()
    mod.STATE.update(hub=hub, fleet=fleet, schedule=sched, seq=0, launch_pending={}, walk_off={}, walk_off_hold={}, quiet_until={},
                     links={}, all_links={}, born=0, approach_seq=0, death_reads={},
                     queue=lambda c: REC["chains"].append([int(c["player"]), int(c["args"][0]), float(c["args"][1]), c["serial"]]),
                     log=lambda note, **kw: REC["logs"].append([note[len("instance_beacon_"):], jsonable(kw)]))
    hub.subscribe("prompt_done", mod._on_prompt_done, key="instance_beacon_x360.prompt_done")
    ns["RETURNS"] = REC["returns"]
    exec("def place_player(engine, target_xyz, why, bubble=None, done=None, need_spawn=False):\n"
         "    PLACED.append([engine.player, list(target_xyz), why, bubble])\n"
         "    if done: done({'ok': False, 'dist_xy': None})\n    return {}\n", ns)
    ns["PLACED"] = REC["placed"]
    take()
    insts, links = {}, {}
    for lid, l in links_in.items():
        inst = None
        if l.get("inst") is not None:
            inst = insts.setdefault(l["inst"], Inst())
        e = Eng(l["player"], l["account"], l["scenario"], l["bubble"], level=l.get("level", 20), caps=tuple(l.get("caps", ["markers", "prompt"])),
                inst=inst)
        if inst is not None:
            inst.members.append(e)
        links[lid] = e
    for lid, l in links_in.items():
        if l.get("member"):
            fleet.members.add(l["player"])
        if l.get("team"):
            fleet.teams[l["account"]] = [links[x] for x in l["team"]]
    steps = []
    last_prompt = {}
    for s in steps_in:
        s = dict(s)
        op = s["op"]
        if "now" in s:
            B.T["now"] = float(s["now"])
        if op == "tick":
            mod.tick(links[s["link"]], {}, now=B.T["now"])
        elif op == "answer" and not hub.pending():
            s["none_pending"] = True
        elif op == "answer":
            if s.get("ok", True):
                hub.answer_where(*s["pos"])
            else:
                hub.answer_where(0, 0, 0, ok=False)
        elif op == "run":
            sched.run()
        elif op == "done":
            if s.get("id") == "$last":
                s["id"] = last_prompt.get(links[s["link"]].player)
            hub.dispatch(links[s["link"]].player, {"event": "prompt_done", "id": s["id"]})
        elif op == "set":
            e = links[s["link"]]
            for k, v in s["attrs"].items():
                if k == "bubble":
                    e.bubble = e.refresh_bubble = e.__dict__["snapshot_bubble"] = v
                elif k == "transferring":
                    e.transfer = object() if v else None
                elif k == "member":
                    (fleet.members.add if v else fleet.members.discard)(e.player)
                elif k == "caps":
                    e.caps = tuple(v)
                else:
                    setattr(e, k, v)
        elif op == "death":
            mod._death_seen(links[s["link"]], "incident", {"names": s.get("names") or [], "ints": s["ints"]})
        elif op == "auto_leave":
            mod.auto_leave(links[s["link"]], s["area"])
        elif op == "enter_ok":
            fleet.enter_ok = bool(s["ok"])
        out = take()
        for p, m in out["sends"]:
            if m.get("type") == "prompt":
                last_prompt[p] = m["id"]
        out["launches"] = sorted([[k, v["row"], v.get("phase"), v["serial"]] for k, v in (mod.STATE.get("launch_pending") or {}).items()])
        steps.append({"step": s, "out": out})
    return {"name": name, "settings": settings["xdr_instance_beacon"], "links": links_in, "steps": steps}


def main():
    S = B.SETTINGS
    DOME = list(B.DOME_C)
    away = [DOME[0] + 6.0, DOME[1], DOME[2]]
    near = [DOME[0] + 1.0, DOME[1] + 1.0, DOME[2]]
    measured = {"dome_c": B.DOME_C}
    sc = []
    # ---- A: the patrol entry --------------------------------------------------------------------------------------------------------
    P = "cosmo_patrols_1@cosmo"
    links = {"L1": {"player": "P1", "account": 1, "scenario": P, "bubble": 9, "level": 10},
             "L2": {"player": "P2", "account": 2, "scenario": P, "bubble": 9, "level": 3},
             "L3": {"player": "P3", "account": 3, "scenario": P, "bubble": 9, "level": 10, "member": True}}
    steps = [{"op": "tick", "link": "L1", "now": 1000.0},
             {"op": "answer", "pos": away}, {"op": "run"},
             {"op": "answer", "pos": near}, {"op": "run"},
             {"op": "done", "link": "L1", "id": "nonsense"},
             {"op": "done", "link": "L1", "id": "$last"},
             {"op": "answer", "pos": away, "now": 1001.0},                 # the fresh read: out of range
             {"op": "answer", "pos": near}, {"op": "run"},                 # the poll again: prompt (same approach id)
             {"op": "done", "link": "L1", "id": "$last"},
             {"op": "answer", "pos": near, "now": 1002.0},                 # fresh read in range: enter
             {"op": "done", "link": "L1", "id": "$last"},                  # duplicate
             {"op": "tick", "link": "L1", "now": 1003.0},
             {"op": "answer", "pos": near}, {"op": "run"},                 # suppressed (just used): no prompt
             {"op": "answer", "pos": away}, {"op": "run"},
             {"op": "answer", "pos": near, "now": 1004.0}, {"op": "run"},  # a new approach
             {"op": "done", "link": "L1", "id": "$last"},
             {"op": "answer", "pos": near, "now": 1010.0},                 # already_entering (lock 60 s)
             {"op": "answer", "pos": near, "now": 1030.0}, {"op": "run"},
             {"op": "done", "link": "L1", "id": "$last"},
             {"op": "answer", "pos": near, "now": 1030.5},                 # ENTER-1: launch_lost (no launch_taken: link alive... fleet lacks it)
             {"op": "tick", "link": "L2", "now": 1031.0},                  # low level
             {"op": "answer", "pos": near}, {"op": "run"},
             {"op": "done", "link": "L2", "id": "$last"},                  # disabled
             {"op": "tick", "link": "L3", "now": 1032.0},                  # a member: ONLY THE FIRETEAM LEADER
             {"op": "answer", "pos": near}, {"op": "run"},
             {"op": "answer", "ok": False}, {"op": "run"},
             {"op": "tick", "link": "L1", "now": 1033.0},                  # marker re-send after marker_s
             {"op": "set", "link": "L1", "attrs": {"transferring": True}},
             {"op": "tick", "link": "L1", "now": 1034.0},                  # transferring: no scope, markers cleared
             ]
    sc.append(("patrol_entry", dict(S), steps, links, measured))
    # ---- B: the area exit -------------------------------------------------------------------------------------------------------------
    DX = [-590.0, -270.0, 62.0]
    nx = [DX[0] + 0.5, DX[1], DX[2]]
    A = "act_cosmo_m2_dome_c@cosmo"
    links = {"L1": {"player": "P1", "account": 1, "scenario": A, "bubble": 9},
             "L2": {"player": "P2", "account": 2, "scenario": A, "bubble": 9, "member": True}}
    steps = [{"op": "tick", "link": "L1", "now": 2000.0}, {"op": "answer", "pos": nx}, {"op": "run"},
             {"op": "done", "link": "L1", "id": "$last"}, {"op": "answer", "ok": False},           # NO POSITION
             {"op": "answer", "pos": [0, 0, 0]}, {"op": "run"}, {"op": "answer", "pos": nx}, {"op": "run"},
             {"op": "done", "link": "L1", "id": "$last"}, {"op": "answer", "pos": nx},              # leave as leader
             {"op": "tick", "link": "L2", "now": 2001.0}, {"op": "answer", "pos": nx}, {"op": "run"},
             {"op": "auto_leave", "link": "L2", "area": "dome_c"},
             {"op": "auto_leave", "link": "L1", "area": "dome_c", "now": 2100.0},
             {"op": "set", "link": "L1", "attrs": {"bubble": 3}}, {"op": "tick", "link": "L1", "now": 2103.0},
             {"op": "set", "link": "L1", "attrs": {"left": True}}, {"op": "answer", "pos": nx}, {"op": "run"}]
    sc.append(("area_exit", dict(S), steps, links, {"dome_c": B.DOME_C, "exit:dome_c": DX}))
    # ---- C: two links of one console: the newest owns the prompts ---------------------------------------------------------------------
    links = {"L1": {"player": "P1", "account": 1, "scenario": P, "bubble": 9, "level": 10},
             "L4": {"player": "P1", "account": 1, "scenario": P, "bubble": 9, "level": 10}}
    steps = [{"op": "tick", "link": "L1", "now": 3000.0}, {"op": "tick", "link": "L4"}, {"op": "answer", "pos": near}, {"op": "run"},
             {"op": "tick", "link": "L1", "now": 3003.0}, {"op": "answer", "pos": near}, {"op": "run"},
             {"op": "set", "link": "L4", "attrs": {"left": True}}, {"op": "tick", "link": "L1", "now": 3004.0},
             {"op": "answer", "pos": near}, {"op": "run"}]
    sc.append(("owner_link", dict(S), steps, links, measured))
    # ---- D: the Moon (moon_beacons.json, raid + hellmouth_jump + stranded_in_place, world_consoles "*") -------------------------------
    W = dict(S, world_beacons_file=WORLD, world_consoles=["*"], raid=True, hellmouth_jump=True, stranded_in_place=True)
    wb = {b["id"]: b for b in json.load(open(WORLD))["beacons"]}
    R6 = "act_moon_m6_reactor@moon"
    light = wb["raid_light"]["trigger"]
    lx = [((light.get("x") or [0, 0])[0] + (light.get("x") or [0, 2])[1]) / 2.0 if light.get("x") else 0.0,
          ((light.get("y") or [0, 0])[0] + (light.get("y") or [0, 2])[1]) / 2.0 if light.get("y") else 0.0,
          ((light.get("z") or [0, 0])[0] + (light.get("z") or [0, 2])[1]) / 2.0 if light.get("z") else 0.0]
    if not light.get("y"):
        lx[1] = wb["raid_light"]["pos"][1]
    if not light.get("x"):
        lx[0] = wb["raid_light"]["pos"][0]
    if not light.get("z"):
        lx[2] = wb["raid_light"]["pos"][2]
    m6 = wb["raid_m6_exit"]["pos"]
    links = {"L1": {"player": "M1", "account": 11, "scenario": R6, "bubble": 7, "inst": "i1", "team": ["L1", "L2"]},
             "L2": {"player": "M2", "account": 12, "scenario": R6, "bubble": 7, "inst": "i1", "member": True}}
    steps = [{"op": "tick", "link": "L1", "now": 5000.0}, {"op": "answer", "pos": [lx[0] + 200, lx[1] - 200, lx[2]]}, {"op": "run"},
             {"op": "answer", "pos": lx, "now": 5000.5}, {"op": "run"},                            # the light: the fireteam's transfer
             {"op": "set", "link": "L1", "attrs": {"bubble": 8}}, {"op": "set", "link": "L2", "attrs": {"bubble": 8}},
             {"op": "tick", "link": "L1", "now": 5005.0}, {"op": "tick", "link": "L1", "now": 5009.0},
             {"op": "tick", "link": "L1", "now": 5009.5}, {"op": "answer", "pos": m6}, {"op": "tick", "link": "L1", "now": 5010.0},
             {"op": "answer", "pos": m6}, {"op": "run"},
             {"op": "answer", "pos": [m6[0] + 20, m6[1], m6[2]], "now": 5012.0}, {"op": "run"},
             {"op": "answer", "pos": m6, "now": 5021.0}, {"op": "run"},                             # quiet_s over: the exit prompt
             {"op": "done", "link": "L1", "id": "$last"}, {"op": "answer", "pos": m6},             # launch return
             {"op": "tick", "link": "L2", "now": 5022.0}]
    sc.append(("moon_light_exit", W, steps, links, {}))
    hj = wb["hellmouth_jump"]
    c = hj["trigger"]["death"]["center"] if hj["trigger"].get("death") else hj["trigger"]["center"]
    dz = hj["trigger"]["death"]["z"] if hj["trigger"].get("death") else hj["trigger"]["z"]
    M = "moon_patrols_1@moon"
    links = {"L1": {"player": "H1", "account": 21, "scenario": M, "bubble": 2, "inst": "i2", "team": ["L1", "L2"]},
             "L2": {"player": "H2", "account": 22, "scenario": M, "bubble": 2, "inst": "i2", "member": True}}
    rim = [c[0] + 1.0, c[1], dz[1] + 30.0]
    pit = [c[0] + 1.0, c[1], (dz[0] + dz[1]) / 2.0]
    steps = [{"op": "tick", "link": "L1", "now": 6000.0}, {"op": "answer", "pos": [c[0] + 400, c[1], dz[1] + 30]}, {"op": "run"},
             {"op": "death", "link": "L1", "ints": [750, 649], "names": ["player_death"], "now": 6001.0},     # a kill: not by the map
             {"op": "answer", "pos": rim, "now": 6002.0}, {"op": "run"},
             {"op": "answer", "pos": pit, "now": 6003.0}, {"op": "run"},
             {"op": "death", "link": "L1", "ints": [270, 510, 750, 1187, 976], "names": ["player_death"], "now": 6003.5},
             {"op": "run", "now": 6004.5}]
    sc.append(("hellmouth_death", W, steps, links, {}))
    links = {"L1": {"player": "S1", "account": 31, "scenario": R6, "bubble": 8, "inst": "i3"}}
    steps = [{"op": "tick", "link": "L1", "now": 7000.0}, {"op": "answer", "pos": [m6[0] + 30, m6[1], m6[2]]}, {"op": "run"},
             {"op": "answer", "ok": False, "now": 7001.0}, {"op": "run"},
             {"op": "answer", "pos": [m6[0] + 30, m6[1], -1500.0], "now": 7002.0}, {"op": "run"},
             {"op": "tick", "link": "L1", "now": 7013.0}, {"op": "tick", "link": "L1", "now": 7020.0}]
    sc.append(("moon_stranded", W, steps, links, {}))
    out = []
    for name, settings, steps, links, meas in sc:
        rec = run_measured(name, settings, steps, links, meas)
        out.append(rec)
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w") as f:
        json.dump({"about": "tools/beacon_ref.py: the real instance_beacon_x360 over test_instance_beacon's fakes", "fixture": json.load(open(B.FIXTURE_BEACONS)),
                   "areas": B.AREAS, "inside": {k: sorted(v) for k, v in B.INSIDE.items()}, "scenarios": out}, f, indent=1)
    n = sum(len(s["steps"]) for s in out)
    print("beacon_ref: %d scenarios, %d steps -> %s" % (len(out), n, OUT))


def run_measured(name, settings, steps, links, meas):
    orig = B.fresh_module

    def fresh(settings_arg=None, measured=None):
        m = orig(settings_arg)
        mod = m[0]
        for k, pos in meas.items():
            kind, area = ("exit", k[5:]) if k.startswith("exit:") else ("entry", k)
            mod.STATE["beacons"][kind][area]["pos"] = tuple(pos)
        return m
    B.fresh_module = fresh
    try:
        rec = run(name, {"xdr_instance_beacon": settings}, steps, links)
    finally:
        B.fresh_module = orig
    rec["measured"] = meas
    return rec


if __name__ == "__main__":
    main()
