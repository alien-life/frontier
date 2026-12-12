#!/usr/bin/env python3
"""Y12 (AUDIT_A1 G2, PORTED-UNTESTED row "fireteam_x360 PF2-10 colocated_reserve (wait 3 s)", staging l.919): reference run of the REAL
fireteam_x360.py `make_guard` (its guard), `note_colocated_claim`, `co_located`, `_colocated_leave` (activityhost.LEAVE_LISTENERS) and
`reserve_joiner` over fakes of activityhost (INSTANCES with live members, reserved, the member index), gamestate.STORE (the accounts by
XUID), worldserver.FIRETEAM_LEADERS and threading.Timer (recorded, fired by hand). Each case: the guard's answer for (joiner, leader),
the joiner's leave from the leader's instance with `why`, then the timer (if one was started) fires; recorded: the guard's result, the
colocated_reserve / join_* log lines (what, step, why), the timer's delay and reserve_joiner's result.
Writes tests/data/y12_g2_colocated.json; tests/y12_g2_colocated.rs builds the same cases on a real HostService registry + FireteamLayer.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-server/tools/y12_g2_colocated_ref.py"""
import importlib.util
import json
import os
import sys
import threading
import types

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g2_colocated.json")
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("y12_fireteam_x360", os.path.join(XD, "server", "handlers", "fireteam_x360.py"))
ft = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ft)

LEADER, JOINER, OTHER = "0009000000A00001", "0009000000A00002", "0009000000A00003"
ACC = {LEADER: 11, JOINER: 12, OTHER: 13}


class Acc:
    def __init__(self, xuid):
        self.account_id = ACC[xuid]
        self.characters = [{"id": ACC[xuid] * 10 + 1}]


class Eng:
    MAX_ENTRIES = 16

    def __init__(self, xuid, index):
        self.account_id = ACC[xuid]
        self.character = {"id": ACC[xuid] * 10 + 1}
        self.machine = bytes([0x5C, 0, 0, 0, 0, 0, 0, ACC[xuid]])
        self.join = {"identity": bytes(0x28), "machine": self.machine}
        self.member_index = index
        self.outbox = []
        self.conn_store = {}
        self.raw_cfg = {}

    def _cfg(self, raw):
        return dict(raw)

    def _membership_body(self, host, generation, epoch, rows, flag, log):
        return b"m"

    def _rows(self, cfg):
        return []


class Inst:
    def __init__(self, key, members):
        self.key = key
        self.members = list(members)
        self.reserved = {}
        self.lock = threading.RLock()
        self.host_id = 0x3000000000000001
        self.generation = 1
        self.used = {m.member_index for m in members}

    def live(self):
        return list(self.members)

    def next_member_index(self, mode, cap):
        i = 0
        while i in self.used:
            i += 1
        return i

    def put_member(self, index, eng):
        self.used.add(index)


STORE = types.SimpleNamespace(peek=lambda pid: next((Acc(x) for x in ACC if bytes.fromhex(x) + bytes(28) == pid), None))
AH = types.SimpleNamespace(INSTANCES={}, _INSTANCE_LOCK=threading.RLock(), LEAVE_LISTENERS=[], _member_index_mode=lambda cfg: "low",
                           ref=lambda: (None, object()))
GS = types.SimpleNamespace(STORE=STORE)
WS = types.SimpleNamespace(FIRETEAM_LEADERS={})
ft._engine_mods = lambda: (AH, GS, WS)
LOG = []
TIMERS = []


class FakeTimer:
    def __init__(self, delay, fn, args=()):
        self.delay, self.fn, self.args, self.daemon = delay, fn, args, False

    def start(self):
        TIMERS.append(self)


ft.threading = types.SimpleNamespace(Timer=FakeTimer, RLock=threading.RLock)


def log(note, **kw):
    LOG.append(dict(kw, _note=note))


class Broker:
    def __init__(self, invited):
        self.invited = invited

    def invited_by(self, claimant, leader):
        return self.invited


def run(name, cfg, invited=False, leaders=None, joiner_elsewhere=False, why="peer_leave_request (kind 14)", leader_leaves=False,
        rejoin=False):
    LOG.clear()
    TIMERS.clear()
    ft.PENDING.clear()
    AH.INSTANCES.clear()
    WS.FIRETEAM_LEADERS.clear()
    WS.FIRETEAM_LEADERS.update(leaders or {})
    lead, joiner, other3 = Eng(LEADER, 0), Eng(JOINER, 1), Eng(OTHER, 2)
    # a third console (a stranger) keeps the leader's instance alive when the leader leaves (activityhost ends an empty instance)
    inst = Inst(("activity", 40), [lead, other3] if joiner_elsewhere else [lead, joiner, other3])
    AH.INSTANCES[inst.key] = inst
    if joiner_elsewhere:
        other = Inst(("activity", 40, 1), [joiner])
        AH.INSTANCES[other.key] = other
    full = dict({"size": 8, "join": "open", "colocated_reserve": True, "colocated_reserve_wait_s": 3.0}, **cfg)
    ft._STATE["cfg"] = full
    ft._STATE["log"] = log
    guard = ft.make_guard(Broker(invited), full, log)
    ok = bool(guard(JOINER, LEADER))
    # the joiner's leave from the instance it was in
    src = AH.INSTANCES[("activity", 40, 1)] if joiner_elsewhere else inst
    src.members.remove(joiner)
    ft._colocated_leave(joiner, src, why)
    delay = TIMERS[0].delay if TIMERS else None
    if leader_leaves:
        inst.members.remove(lead)
    if rejoin:
        j2 = Eng(JOINER, 1)
        inst.members.append(j2)
    res = None
    for t in list(TIMERS):
        res = t.fn(*t.args)
    lines = [{"what": r.get("what"), "step": r.get("step"), "why": r.get("why")} for r in LOG
             if r.get("_note") == "fireteam" and str(r.get("what", "")).startswith(("colocated_reserve", "join_"))]
    return {"case": name, "cfg": full, "invited": invited, "leaders": {str(k): v for k, v in (leaders or {}).items()},
            "joiner_elsewhere": joiner_elsewhere, "why": why, "leader_leaves": leader_leaves, "rejoin": rejoin,
            "guard": ok, "timer_s": delay, "result": res, "lines": lines}


def main():
    cases = [
        run("reserved", {}),
        run("not_kind14", {}, why="timeout"),
        run("already_in_fireteam", {}, leaders={12: 11}),
        run("leader_gone", {}, leader_leaves=True),
        run("rejoined", {}, rejoin=True),
        run("colocated_off", {"colocated_reserve": False}),
        run("invite_no_invite", {"join": "invite"}),
        run("invite_invited", {"join": "invite"}, invited=True),
        run("open_full", {"size": 1}),
        run("not_colocated", {}, joiner_elsewhere=True),
    ]
    with open(OUT, "w") as f:
        json.dump({"module": "fireteam_x360.py", "claim_window_s": ft.CLAIM_WINDOW_S, "cases": cases}, f, indent=0)
    for c in cases:
        print(c["case"], c["guard"], c["timer_s"], c["result"], [(l["what"], l["step"], l["why"]) for l in c["lines"]])


if __name__ == "__main__":
    main()
