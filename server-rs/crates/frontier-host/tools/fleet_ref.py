#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/instance_fireteam_x360.py (X1e, NOTES_X1 X1-35): the fleet's enter / leave (refusals, PF2-5
own copy, the entry point reads, staggered chains, a member skipped at its turn, max_m, the leader's leave with each member's return, a
member's leave alone), BEACON_FT-9's private chain end (the real `_install_private_end` wrappers over a fake Engine class) and ENTER-1
(the real `_watch_launch` / `_launch_check` / `relaunch` / `_install_lifetime_hold`: taken, relaunch -> taken, relaunch -> lost, the
transfer wait, the hold's time-of-day and snapshot, the live-test drop). The module runs over fakes of what it reads (activityhost's
INSTANCES / Engine, worldserver.FIRETEAM_LEADERS, the instance layer, the notice hub, the queues, the clock); every step's outputs are
recorded into tests/data/fleet_ref.json, and tests/fleet_ref.rs replays the steps through frontier_host::beacon::{fleet, enter1}.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/fleet_ref.py"""
import importlib.util
import json
import os
import sys
import threading
import types

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
MOD = os.path.join(XD, "server", "handlers", "instance_fireteam_x360.py")
OUT = os.path.join(HERE, "..", "tests", "data", "fleet_ref.json")
sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location("xdr_fleet_ref_fm", MOD)
fm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fm)

T0 = 1_800_000_000.0


class Clock:
    t = 100.0


CLOCK = Clock()
fm.time = types.SimpleNamespace(time=lambda: T0 + CLOCK.t, monotonic=lambda: CLOCK.t)

REC = {}


def rec(k, v):
    REC.setdefault(k, []).append(json.loads(json.dumps(v, default=list)))


# ---- the world --------------------------------------------------------------------------------------------------------------------------
class Inst:
    def __init__(self, key):
        self.key = key
        self.members, self.pending = [], []
        self.lock = threading.RLock()

    def live(self):
        return [m for m in self.members if not m.left]


class Engine:
    """activityhost.Engine as the module reads it; _command / _run_beat / _time_of_day_change / _snapshot record what ran"""

    @staticmethod
    def _shared(raw):
        return raw.get("ah_shared_instance")

    def __init__(self, name, account, row, bubble=7):
        self.name = name
        self.__dict__["account_id"] = account
        self.character = {"id": account * 10 + 1}
        self.player = "0009F100%08X" % account
        self.manager = {"activity_index": row}
        self.bubble = bubble
        self.left = False
        self.instance = None
        self.transferring = False
        self.dead = False
        self.raw_cfg = {}
        self.activity_record = {"chained": None}
        self.transfer = None
        self.pending_order = None
        self.client_data = {}
        self.outbox = []
        self.conn_store = {}
        self.snapshot_bubble = 7

    # what _private_send's fire calls
    def _time(self, cfg):
        return 1234

    def _facts(self, cfg, bubble, when):
        return {}

    def _resolve_row(self, entry, slots, facts, mod, host):
        return {"ref": 1, "payload": entry}

    def _command(self, cfg, log, command):
        if command.get("cmd") == "chain_end":
            args = command.get("args") or []
            self._run_beat("lifetime:chain_end", [{"builder": "lifetime", "args": {"state": 8}}], "command",
                           delay=float(args[0]) if args else 2.0)

    def _run_beat(self, name, rows, why, note=None, delay=0.0, see=None, extra=None):
        rec("beats", [self.name, name, delay])

    def _time_of_day_change(self, cfg, log, mod, host):
        rec("tod", [self.name, "sent"])

    def _snapshot(self, bubble, cfg, log, mod, host, real=True):
        rec("snap", [self.name, cfg.get("ah_lifetime_state"), cfg.get("ah_spawn_state")])


AH = types.SimpleNamespace(INSTANCES={}, _INSTANCE_LOCK=threading.RLock(), Engine=Engine,
                           ref=lambda: (None, types.SimpleNamespace(sensor_auth_update=lambda epoch, when, rows=None: b"x")),
                           sensors_for=lambda cfg: ([], None))
WS = types.SimpleNamespace(FIRETEAM_LEADERS={})
fm._ah = lambda: AH
fm._ws = lambda: WS


class Hub:
    def __init__(self):
        self.cbs = []

    def get(self):
        return True

    def request_for_player(self, player, kind, payload=None, callback=None, timeout_s=8.0):
        rec("requests", [player, kind, timeout_s])
        self.cbs.append((player, callback))
        return 1

    def show_for(self, engine, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default"):
        rec("notices", [engine.player, nid, title, sub, ttl_s])
        return 1


HUB = Hub()
SCHED = []          # the instance layer's _later (the fleet's stagger)
LATER = []          # ENTER-1's timers (STATE["later"])
TIMERS = []         # _private_send's threading.Timer


class Ix:
    def __init__(self):
        self.STATE = {"clock": lambda: CLOCK.t, "areas": {"crota": {"gateway": 9}, "array": {"gateway": 9}, "wall": {"gateway": 4}},
                      "last_gw": {}, "gw": {}, "cfg": {}}

    def _nh(self):
        return HUB

    def _player(self, e):
        return e.player

    def _transferring(self, e):
        return e.transferring

    def _ctx(self, e):
        return e

    def _dead(self, ctx, now):
        return ctx.dead

    def _later(self, delay, fn):
        rec("sched", round(float(delay), 4))
        SCHED.append(fn)

    def _return_now(self, engine, cfg, log, st, area, now, kind):
        g = self.STATE["last_gw"].get(engine.player, [None])[0]
        entry = (self.STATE["gw"].get(engine.player, {}).get(g) or {}).get("entry")
        rec("returns", [engine.__dict__["account_id"], area, g, entry, kind])


class FakeTimer:
    def __init__(self, delay, fn):
        self.delay, self.fn, self.daemon = delay, fn, False

    def start(self):
        rec("private_timers", round(float(self.delay), 4))
        TIMERS.append(self.fn)


fm.threading = types.SimpleNamespace(Timer=FakeTimer, RLock=threading.RLock, Event=threading.Event)
fm.STATE.update(ix=Ix(), queue=lambda c: rec("chains", [c["player"], c["args"], c["serial"], c["from_beat"]]),
                log=lambda event, **kw: rec("logs", dict(kw, _event=event)),
                later=lambda d, fn: (rec("later", round(float(d), 4)), LATER.append(fn)) and None)

STEPS = []
LINKS = {}


def world(links, leaders, insts, cfg=None):
    """the roster: links name -> (account, row, bubble, instance key, extras); leaders [(member, leader)]; insts key -> [pending names]"""
    AH.INSTANCES.clear()
    LINKS.clear()
    WS.FIRETEAM_LEADERS.clear()
    for m, l in leaders:
        WS.FIRETEAM_LEADERS[m] = l
    for name, d in links.items():
        e = Engine(name, d["account"], d["row"], d.get("bubble", 7))
        for k in ("transferring", "dead", "left", "raw_cfg"):
            if k in d:
                setattr(e, k, d[k])
        if d.get("chained") is not None:
            e.activity_record["chained"] = d["chained"]
        if d.get("variant"):
            e.__dict__["xdr_area_variant"] = d["variant"]
        key = tuple(d["inst"])
        inst = AH.INSTANCES.setdefault(key, Inst(key))
        inst.members.append(e)
        e.instance = inst
        LINKS[name] = e
    for key, pend in (insts or []):
        inst = AH.INSTANCES.setdefault(tuple(key), Inst(tuple(key)))
        inst.pending += [types.SimpleNamespace(account_id=a) for a in pend]
    fm.STATE["cfg"] = dict({"stagger_s": 1.0, "where_timeout_s": 3.0, "chain_s": 3.0, "refusal_s": 4.0, "session_fireteam": False},
                           **(cfg or {}))
    fm.STATE["groups"] = {}
    fm.STATE["ix"].STATE.update(last_gw={}, gw={})
    HUB.cbs.clear()
    SCHED.clear()
    LATER.clear()
    TIMERS.clear()
    STEPS.append({"op": "world", "links": links, "leaders": leaders, "insts": insts or [], "cfg": fm.STATE["cfg"], "t": CLOCK.t})


def step(op, fn, **args):
    REC.clear()
    res = fn()
    out = {k: v for k, v in REC.items()}
    STEPS.append(dict(op=op, args=args, res=json.loads(json.dumps(res, default=list)), out=out, t=CLOCK.t))
    return res


def strip(r):
    if isinstance(r, dict):
        r = {k: v for k, v in r.items() if k not in ("group", "text")}
        r["present"] = [p["account_id"] for p in r.get("present") or []]
    return r


def enter(name, area):
    return step("enter", lambda: strip(fm.enter(LINKS[name], area)), link=name, area=area)


def leave(name, as_leader):
    return step("leave", lambda: strip(fm.leave(LINKS[name], as_leader=as_leader)), link=name, as_leader=as_leader)


def answer(name, point):
    def go():
        for i, (p, cb) in enumerate(HUB.cbs):
            if p == LINKS[name].player:
                HUB.cbs.pop(i)
                cb({"ok": True, "x": point[0], "y": point[1], "z": point[2]} if point else {"ok": False, "why": "no answer (timeout)"})
                return True
        return False
    return step("answer", go, link=name, point=point)


def run_sched():
    def go():
        n = 0
        while SCHED:
            SCHED.pop(0)()
            n += 1
        return n
    return step("run_sched", go)


def chain_end(name, parent, seconds="3", activity=None):
    cmd = {"serial": parent + "/end", "cmd": "chain_end", "args": [seconds], "player": str(LINKS[name].character["id"]), "parent": parent}
    if activity is not None:
        cmd["activity"] = activity
    return step("chain_end", lambda: LINKS[name]._command(dict(fm.STATE["cfg"]), None, cmd), link=name, parent=parent, seconds=seconds,
                activity=activity)


def fire_private():
    def go():
        n = 0
        while TIMERS:
            TIMERS.pop(0)()
            n += 1
        return n
    return step("fire_private", go)


def run_later():
    return step("run_later", lambda: LATER.pop(0)() if LATER else None)


def tod(name):
    return step("tod", lambda: LINKS[name]._time_of_day_change({}, None, None, None), link=name)


def snap(name):
    return step("snap", lambda: LINKS[name]._snapshot(7, {"ah_lifetime_state": 3, "ah_spawn_state": 3}, None, None, None), link=name)


def clock(dt):
    CLOCK.t += dt
    STEPS.append({"op": "clock", "dt": dt, "t": CLOCK.t})


def mutate(name, **kw):
    """a live change of one link (left, transferring, row, instance)"""
    e = LINKS[name]
    for k, v in kw.items():
        if k == "inst":
            if e.instance is not None:
                e.instance.members.remove(e)
            inst = AH.INSTANCES.setdefault(tuple(v), Inst(tuple(v)))
            inst.members.append(e)
            e.instance = inst
        elif k == "row":
            e.manager = {"activity_index": v}
        elif k == "client_busy":
            e.client_data = {0xB8: {0xA0: {0: 0x00030007}, 0x142: 2}} if v else {}
        else:
            setattr(e, k, v)
    STEPS.append(json.loads(json.dumps({"op": "mutate", "link": name, "kw": kw})))


def main():
    # ---- A. refusals -------------------------------------------------------------------------------------------------------------------
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "mem": {"account": 2, "row": 40, "inst": ["activity", 40]},
           "solo": {"account": 5, "row": 40, "inst": ["activity", 40], "bubble": None}},
          [[2, 1]], None)
    enter("lead", "nowhere")
    enter("mem", "crota")
    enter("solo", "crota")                                   # its own leader, but loading (no bubble)
    world({"mem": {"account": 2, "row": 40, "inst": ["activity", 40]}}, [[2, 1]], None)
    enter("mem", "crota")                                    # the leader is not connected
    world({"lead": {"account": 1, "row": 346, "inst": ["activity", 346]}}, [], None)
    enter("lead", "array")                                   # already inside
    leave("lead", True)                                      # not inside an area of an entry row? (346 = crota: inside) -> returns
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "x": {"account": 7, "row": 346, "inst": ["activity", 346]}},
          [], None)
    enter("lead", "crota")                                   # busy: a stranger is in the area's instance
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40],
                    "raw_cfg": {"xdr_beacon_own_copy": True, "ah_shared_instance": "activity", "ah_stranger_share_rows": ["pvp"]}},
           "x": {"account": 7, "row": 346, "inst": ["activity", 346]}}, [], None)
    enter("lead", "crota")                                   # PF2-5 own copy
    run_sched()
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], [[["activity", 346], [9]]])
    enter("lead", "crota")                                   # busy by a pending launch of another account
    # ---- B. the leader takes the fireteam in -----------------------------------------------------------------------------------------
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "m2": {"account": 2, "row": 40, "inst": ["activity", 40]},
           "m3": {"account": 3, "row": 40, "inst": ["activity", 40], "bubble": 5},
           "m4": {"account": 4, "row": 40, "inst": ["activity", 40], "transferring": True},
           "str": {"account": 8, "row": 40, "inst": ["activity", 40]}},
          [[2, 1], [3, 1], [4, 1], [6, 1]], None, cfg={"max_m": 50.0})
    enter("lead", "crota")
    answer("lead", [1.0, 2.0, 3.0])
    answer("m2", None)
    answer("m3", [100.0, 2.0, 3.0])                          # too far (max_m 50)
    mutate("m2", transferring=True)                          # changed by its turn
    run_sched()
    mutate("m2", transferring=False)
    # inside: the leader's exit takes every member inside back; the stranger stays
    mutate("lead", row=346, inst=["activity", 346])
    mutate("m2", row=346, inst=["activity", 346])
    leave("m2", True)                                        # not the leader
    leave("lead", True)
    mutate("m3", row=346, inst=["activity", 346])
    leave("m3", False)                                       # alone
    leave("m4", False)                                       # not inside
    # the Wall's variant area: inside only with the variant
    world({"lead": {"account": 1, "row": 126, "inst": ["activity", 126]}}, [], None, cfg={"entry_rows": {"wall": 126}, "variant_areas": ["wall"]})
    leave("lead", True)
    mutate("lead", variant="wall")
    world({"lead": {"account": 1, "row": 126, "inst": ["activity", 126], "variant": "wall"}}, [], None,
          cfg={"entry_rows": {"wall": 126}, "variant_areas": ["wall"]})
    leave("lead", True)
    # a member with a lost launch's chain mark: the rechain
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40], "chained": 346}}, [], None)
    enter("lead", "crota")
    answer("lead", [0.0, 0.0, 0.0])
    run_sched()
    # ---- C. BEACON_FT-9 ------------------------------------------------------------------------------------------------------------------
    fm._install_private_end()
    fm._install_lifetime_hold()
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "m2": {"account": 2, "row": 40, "inst": ["activity", 40]},
           "str": {"account": 8, "row": 40, "inst": ["activity", 40]}}, [[2, 1]], None,
          cfg={"relaunch_after_s": 0, "lifetime_hold_s": 0})
    chain_end("lead", "pt5d:enter:346:9", "0.05")            # a stranger shares: private
    fire_private()
    chain_end("m2", "beacon:enter:raid:186:4", "3")          # the raid layer's chain: private too
    mutate("m2", left=True)
    fire_private()                                           # the link left first
    mutate("m2", left=False)
    chain_end("lead", "mm_regroup:0:1", "5")                 # another module's chain: shared
    chain_end("lead", "pt3c:leave_alone:5", "3")             # instance_x360's chain back: shared
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "m2": {"account": 2, "row": 40, "inst": ["activity", 40]}},
          [[2, 1]], None, cfg={"relaunch_after_s": 0, "lifetime_hold_s": 0})
    chain_end("lead", "pt5d:enter:346:10", "3")              # only the fireteam: shared
    chain_end("lead", "enter1:retry:346:11", "3")            # a relaunch: its own always
    chain_end("lead", "st8:rescue:40:12", "3")               # ST-8's rescue: its own always
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "str": {"account": 8, "row": 40, "inst": ["activity", 40]}},
          [], None, cfg={"private_chain_end": False, "relaunch_after_s": 0, "lifetime_hold_s": 0})
    chain_end("lead", "pt5d:enter:346:13", "3")              # setting off: shared
    # ---- D. ENTER-1 ------------------------------------------------------------------------------------------------------------------------
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], None)
    chain_end("lead", "pt5d:enter:346:20", "3", activity=346)   # watched: hold 3..43, check at 3 + 8
    tod("lead")                                              # before the Lifetime 8: sent
    clock(3.5)
    tod("lead")                                              # held (logged once)
    tod("lead")
    snap("lead")                                             # state 8
    mutate("lead", left=True)                                # took the launch
    clock(8.0)
    run_later()                                              # taken
    tod("lead")
    # relaunch -> taken (relaunch_ok)
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40], "chained": 346}}, [], None)
    chain_end("lead", "pt5d:enter:346:21", "3", activity=346)
    clock(11.0)
    run_later()                                              # relaunched (record reset, chain enter1:retry:)
    chain_end("lead", "enter1:retry:346:%d" % fm.STATE["seq"], "3", activity=346)   # its chain_end: private + watched (tries kept)
    fire_private()
    mutate("lead", left=True)
    clock(11.0)
    run_later()                                              # taken after a relaunch: relaunch_ok
    # relaunch -> lost
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], None)
    chain_end("lead", "beacon:enter:331:30", "2")            # no activity: the row from the serial
    clock(10.0)
    run_later()
    chain_end("lead", "enter1:retry:331:%d" % fm.STATE["seq"], "2")
    fire_private()
    clock(10.0)
    mutate("lead", activity_record={"chained": 331})
    run_later()                                              # gave up: launch_lost (record reset)
    # the transfer wait (relaunch_settle_s), then a newer watch makes the old timer stale
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}}, [], None)
    chain_end("lead", "pt5d:enter:145:40", "3", activity=145)
    mutate("lead", client_busy=True)
    clock(11.0)
    run_later()                                              # waiting (logged once)
    clock(2.0)
    run_later()                                              # waiting again (no log)
    chain_end("lead", "pt5d:enter:145:41", "3", activity=145)  # a newer chain_end re-arms
    clock(2.0)
    run_later()                                              # stale
    clock(40.0)
    run_later()                                              # the new watch: settle over -> relaunch
    # the live-test drop
    world({"lead": {"account": 1, "row": 40, "inst": ["activity", 40]}, "str": {"account": 8, "row": 40, "inst": ["activity", 40]}}, [],
          None, cfg={"test_drop_lifetime8": 1})
    chain_end("lead", "pt5d:enter:346:50", "3", activity=346)   # dropped (no private send)
    chain_end("lead", "pt5d:enter:346:51", "3", activity=346)   # the next one runs
    with open(OUT, "w") as f:
        json.dump({"module": "instance_fireteam_x360.py", "steps": STEPS}, f, indent=0)
    n = sum(sum(len(v) if isinstance(v, list) else 1 for v in s.get("out", {}).values()) for s in STEPS)
    print("fleet_ref: %d steps, %d outputs -> %s" % (len(STEPS), n, os.path.relpath(OUT)))


if __name__ == "__main__":
    main()
