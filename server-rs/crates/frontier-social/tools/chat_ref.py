#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/chat_x360.py (X4, NOTES_X4 X4-2): chat_send events, refusals, rate / duplicate limits,
mutes (the file), the admin api (mute / unmute / mutes / chatlog / say), the fireteam rules (FIRETEAM_LEADERS, published 702 sessions,
the console's own fireteam events, last seen), instance chat, the tick (chat_history to new connections, chat_state on change / every
state_push_s), the day files and their prune - over a scripted world and a fake clock. Writes tests/data/chat_ref.json; tests/chat_ref.rs
replays the steps through frontier_social::chat and compares the messages sent, the api results and the log lines.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-social/tools/chat_ref.py"""
import importlib.util
import json
import os
import shutil
import sys
import tempfile
import time
from types import SimpleNamespace

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
HANDLERS = os.path.join(XD, "server", "handlers")
sys.path.insert(0, os.path.join(ROOT, "destiny_re", "server"))
sys.dont_write_bytecode = True

from sre_server import activityhost, gamestate, worldserver  # noqa: E402

spec = importlib.util.spec_from_file_location("chat_x360_ref", os.path.join(HANDLERS, "chat_x360.py"))
cx = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cx)

A, B, C, D, E = "0009000000E00001", "0009000000E00002", "0009000000E00003", "0009000000E00004", "0009000000E00005"
T0 = 1_761_000_000.0
SESS_AB = "00584452000000010a4d6e0b" + "11" * 48
SESS_C = "0058445200000009" + "00000000" + "22" * 48           # ina 0: not a published session
ACCOUNTS = [
    {"xuid": A, "char": 0x6000, "name": "Alphaname", "class": 1, "level": 20, "selected_ago": 600, "profile_ago": 30, "session": SESS_AB},
    {"xuid": B, "char": 0x6001, "name": "Betaname", "class": 2, "level": 7, "selected_ago": 600, "profile_ago": 30, "session": SESS_AB},
    {"xuid": C, "char": 0x6002, "name": "Gammanamewaytoolongforit", "class": 0, "level": 25, "selected_ago": 600, "profile_ago": 30,
     "session": SESS_C},
    {"xuid": D, "char": 0x6003, "name": "Deltaname", "class": 1, "level": 3, "selected_ago": 600, "profile_ago": 600, "session": SESS_AB},
    {"xuid": E, "char": 0x6004, "name": "", "class": 1, "level": 3, "selected_ago": 600, "profile_ago": 600, "session": None},
]
CH = ["chat", "fireteam"]


def send(x, ch, text, cid=1):
    return {"op": "send", "xuid": x, "msg": {"event": "chat_send", "ch": ch, "text": text, "cid": cid}}


STEPS = [
    {"op": "settings", "chat": {"channels": ["instance", "fireteam", "global"], "burst": 10, "refill_s": 1.5, "dup_max": 3, "dup_window_s": 30,
                                "max_chars": 200, "max_raw": 2000, "history_n": 30, "history_window_s": 1800, "state_push_s": 30,
                                "mute_default_min": 60, "log_days": 14, "fireteam_watch": True, "fireteam_keep_s": 600}},
    {"op": "old_day", "name": "2025-01-01.jsonl"},
    {"op": "connect", "xuid": A, "caps": CH},
    {"op": "connect", "xuid": B, "caps": CH},
    {"op": "connect", "xuid": C, "caps": ["chat"]},
    {"op": "connect", "xuid": D, "caps": ["markers"]},
    {"op": "tick"},
    {"op": "tick"},
    send(A, "global", "hello  world\tthere​‮!", 11),
    send(A, "instance", "nobody here", 12),
    send(A, "nope", "x", 13),
    send(A, "global", "   ", 14),
    send(A, "global", 42, 15),
    send(A, "global", "x" * 2001, 16),
    send(A, "global", "y" * 250, 17),
    send(D, "global", "no cap", 18),
    send("not-a-xuid", "global", "who", 19),
    send(A, "global", "Café ß", 20),
    {"op": "instance", "key": ["activity", 40], "host_id": 0x77, "age": 100, "members": [[A, 7], [C, 7], [D, 3]]},
    {"op": "instance", "key": ["activity", 46], "host_id": 0x78, "age": 50, "members": [[B, 1]]},
    send(A, "instance", "inside the patrol", 21),
    send(B, "instance", "crucible chat", 22),
    {"op": "tick"},
    send(A, "fireteam", "fireteam via session", 23),
    send(C, "fireteam", "solo me", 24),
    {"op": "leaders", "pairs": [[C, A]]},
    send(C, "fireteam", "family 7 now", 25),
    {"op": "leaders", "pairs": []},
    {"op": "ft_event", "xuid": C, "msg": {"event": "fireteam", "leader": C, "members": [C, B]}},
    send(C, "fireteam", "the console's view", 26),
    {"op": "ft_event", "xuid": C, "msg": {"event": "fireteam", "leader": None, "members": []}},
    send(C, "fireteam", "last seen", 27),
    {"op": "advance", "s": 700},
    send(C, "fireteam", "alone again", 28),
    send(B, "global", "same", 30), send(B, "global", "SAME", 31), send(B, "global", "same", 32), send(B, "global", "same", 33),
    {"op": "advance", "s": 31},
    send(B, "global", "a1", 40), send(B, "global", "a2", 41), send(B, "global", "a3", 42), send(B, "global", "a4", 43),
    send(B, "global", "a5", 44), send(B, "global", "a6", 45), send(B, "global", "a7", 46), send(B, "global", "a8", 47),
    send(B, "global", "a9", 48), send(B, "global", "a10", 49), send(B, "global", "a11", 50), send(B, "global", "a12", 51),
    {"op": "advance", "s": 3},
    send(B, "global", "after a refill", 52),
    send(B, "global", "too soon", 53),
    {"op": "api", "call": "mute", "args": [C, 2.5, "0009F10000000002"]},
    send(C, "global", "am I muted", 60),
    {"op": "advance", "s": 100},
    send(C, "global", "still", 61),
    {"op": "api", "call": "mutes", "args": []},
    {"op": "advance", "s": 60},
    send(C, "global", "free again", 62),
    {"op": "api", "call": "mute", "args": [A, "inf", "0009F10000000002"]},
    send(A, "global", "perm muted", 63),
    {"op": "api", "call": "mute", "args": [B, None, "0009F10000000002"]},
    {"op": "api", "call": "mutes", "args": []},
    {"op": "api", "call": "unmute", "args": [A, "0009F10000000002"]},
    {"op": "api", "call": "unmute", "args": [E, "0009F10000000002"]},
    {"op": "reload_mutes"},
    {"op": "api", "call": "mutes", "args": []},
    {"op": "api", "call": "say", "args": ["  server says hi  ", "0009F10000000002"]},
    {"op": "api", "call": "say", "args": ["​", "0009F10000000002"]},
    {"op": "connect", "xuid": E, "caps": CH},
    {"op": "tick"},
    {"op": "advance", "s": 31},
    {"op": "tick"},
    {"op": "disconnect", "xuid": C},
    {"op": "tick"},
    {"op": "connect", "xuid": C, "caps": ["chat"]},
    {"op": "tick"},
    {"op": "api", "call": "chatlog", "args": [5, None]},
    {"op": "api", "call": "chatlog", "args": [50, C]},
    {"op": "advance", "s": 86400},
    send(A, "global", "next day", 70),
    {"op": "api", "call": "chatlog", "args": [3, None]},
]


class Clock:
    def __init__(self):
        self.t = T0

    def __call__(self):
        return self.t


class FakeHub:
    def __init__(self):
        self.conns, self.out, self.reqs = {}, [], []

    def players(self):
        return sorted(self.conns)

    def caps(self, p):
        return frozenset(self.conns.get(str(p).upper(), ()))

    def send(self, p, msg):
        if str(p).upper() not in self.conns:
            return 0
        self.out.append([str(p).upper(), json.loads(json.dumps(msg))])
        return 1

    def request(self, p, kind, payload=None, callback=None, timeout_s=8.0):
        if str(p).upper() not in self.conns:
            return 0
        self.reqs.append([str(p).upper(), kind, dict(payload or {})])
        return len(self.reqs)


def pid(x):
    return bytes.fromhex(x) + bytes(28)


def main():
    clock = Clock()
    hub = FakeHub()
    tmp = tempfile.mkdtemp(prefix="chat_ref_")
    real_store = gamestate.STORE
    gamestate.STORE = gamestate.Store()
    accounts = {}
    for a in ACCOUNTS:
        acc, _ = gamestate.STORE.account_for(pid(a["xuid"]))
        prof = {0x20: {0x3F0: {0: {0: 60, 4: list(bytes.fromhex(a["session"]))}}}} if a["session"] else {}
        acc.characters.append({"id": a["char"], "name": a["name"], "class": a["class"], "selected_t": T0 - a["selected_ago"],
                               "profile_t": T0 - a["profile_ago"], "profile": prof, "items": {"level": a["level"]}})
        accounts[a["xuid"]] = acc
    insts = []
    worldserver.FIRETEAM_LEADERS.clear()
    logs = []
    outputs = []
    st = None
    try:
        for step in STEPS:
            op = step["op"]
            hub.out, hub.reqs, logs[:] = [], [], []
            out = None
            if op == "settings":
                cx.uninstall()
                st = cx._st()
                st.clock = clock
                st.hub_mod = SimpleNamespace(get=lambda: hub, install=lambda *a, **k: False, subscribe=lambda *a, **k: None,
                                             logtag=lambda: SimpleNamespace(detached=lambda log, tag: log))
                st.engine_mods = (gamestate, activityhost, worldserver)
                st.fleet = False
                st.pvp_rows = {46}
                cfg = dict(step["chat"], state_file=os.path.join(tmp, "chat_mutes.json"), log_dir=os.path.join(tmp, "chat"))
                cx.install({"xdr_chat": cfg}, lambda note, **f: logs.append([note, json.loads(json.dumps(f, default=str))]), {}, thread=False)
                logs[:] = []
            elif op == "old_day":
                os.makedirs(os.path.join(tmp, "chat"), exist_ok=True)
                with open(os.path.join(tmp, "chat", step["name"]), "w") as f:
                    f.write('{"kind":"line","t":1,"id":0,"ch":"global","from_x":"X","from":"old","n":0,"reached":0,"text":"old"}\n')
                cx.prune()
            elif op == "connect":
                hub.conns[step["xuid"]] = set(step["caps"])
            elif op == "disconnect":
                hub.conns.pop(step["xuid"], None)
            elif op == "instance":
                inst = activityhost.Instance(tuple(step["key"]), step["host_id"])
                inst.created = 5000.0 - step["age"]
                inst.manager = {"activity_index": step["key"][1]}
                inst.members = [SimpleNamespace(account_id=accounts[x].account_id, inst_bubble=b, left=False, identity=x) for x, b in step["members"]]
                activityhost.INSTANCES[tuple(step["key"])] = inst
                insts.append(inst)
            elif op == "leaders":
                worldserver.FIRETEAM_LEADERS.clear()
                for m, l in step["pairs"]:
                    worldserver.FIRETEAM_LEADERS[accounts[m].account_id] = accounts[l].account_id
            elif op == "ft_event":
                cx.on_fireteam_event(step["xuid"], step["msg"])
            elif op == "send":
                cx.on_chat_send(step["xuid"], step["msg"])
                out = {}
            elif op == "tick":
                out = {"tick": cx.tick()}
            elif op == "advance":
                clock.t += step["s"]
            elif op == "reload_mutes":
                cx._load_mutes()
            elif op == "api":
                args = [float("inf") if a == "inf" else a for a in step["args"]]
                r = getattr(st.api, step["call"])(*args)
                out = {"api": json.loads(json.dumps(r, default=str).replace(tmp, "<tmp>"))}
            else:
                raise SystemExit("unknown op %r" % op)
            if out is not None:
                out.update(sent=hub.out, reqs=hub.reqs, logs=json.loads(json.dumps(logs).replace(tmp, "<tmp>")))
            outputs.append(out)
    finally:
        for inst in insts:
            activityhost.INSTANCES.pop(inst.key, None)
        gamestate.STORE = real_store
        worldserver.FIRETEAM_LEADERS.clear()
        cx.uninstall()
        shutil.rmtree(tmp, ignore_errors=True)
    ids = {a["xuid"]: accounts[a["xuid"]].account_id for a in ACCOUNTS}
    doc = {"about": "chat_x360.py reference run (frontier-social tools/chat_ref.py)", "t0": T0, "accounts": ACCOUNTS, "account_ids": ids,
           "steps": STEPS, "outputs": outputs}
    path = os.path.join(HERE, "..", "tests", "data", "chat_ref.json")
    with open(path, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, sort_keys=True)
    print("chat_ref: %d steps -> %s" % (sum(1 for o in outputs if o is not None), os.path.relpath(path)))


if __name__ == "__main__":
    main()
