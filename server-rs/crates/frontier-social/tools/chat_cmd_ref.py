#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/chat_cmd_x360.py (X4, NOTES_X4 X4-4) on top of chat_x360 and admin_x360: the slash
commands (help, who, where, roll, bug, report, titles, title, playtime, reset-instance refusals, cancel, the admin commands through
admin_x360, /g /i /f, unknown / hidden), mute and rate gating, titles (ALPHA / DEV at sign-in, the picker's title_set, CROTA BREAKER at
raid_complete and from the raid_first record, xdr_title_seed, the line hook for clients with and without the "titles" cap), play time,
over a scripted world and a fake clock. Writes tests/data/chat_cmd_ref.json; tests/chat_cmd_ref.rs replays it through
frontier_social::chat_cmd. A /roll's number is masked (the Python's Mersenne Twister is not reproduced).
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-social/tools/chat_cmd_ref.py"""
import importlib.util
import json
import os
import random
import re
import shutil
import sys
import tempfile
from types import SimpleNamespace

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
HANDLERS = os.path.join(XD, "server", "handlers")
sys.path.insert(0, os.path.join(ROOT, "destiny_re", "server"))
sys.dont_write_bytecode = True

from sre_server import activityhost, control, gamestate, worldserver  # noqa: E402


def load(name, fname):
    spec = importlib.util.spec_from_file_location(name, os.path.join(HANDLERS, fname))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cx = load("chat_x360_ref2", "chat_x360.py")
ax = load("admin_x360_ref2", "admin_x360.py")
cc = load("chat_cmd_x360_ref", "chat_cmd_x360.py")

A, B, C, ADM = "0009000000F00001", "0009000000F00002", "0009000000F00003", "0009F10000000002"
T0 = 1_761_000_000.0
ACCOUNTS = [
    {"xuid": A, "char": 0x7000, "name": "Alphaname", "class": 1, "level": 20, "selected_ago": 600, "profile_ago": 30, "session": None},
    {"xuid": B, "char": 0x7001, "name": "Betaname", "class": 2, "level": 7, "selected_ago": 600, "profile_ago": 30, "session": None},
    {"xuid": C, "char": 0x7002, "name": "Gammaname", "class": 0, "level": 5, "selected_ago": 600, "profile_ago": 30, "session": None},
    {"xuid": ADM, "char": 0x7003, "name": "Testplayer", "class": 0, "level": 25, "selected_ago": 600, "profile_ago": 30, "session": None},
]


def cmd(x, text, ch="global", cid=1):
    return {"op": "cmd", "xuid": x, "ch": ch, "text": text, "cid": cid}


STEPS = [
    {"op": "settings"},
    {"op": "raid_first", "doc": {"raids": {"CHAMBER OF FLIES": {"players": [C], "character_ids": []}}}},
    {"op": "connect", "xuid": A, "caps": ["chat", "titles", "fireteam"]},
    {"op": "connect", "xuid": B, "caps": ["chat"]},
    {"op": "connect", "xuid": ADM, "caps": ["chat", "titles"]},
    {"op": "pos", "xuid": A, "pos": [10.25, -20.5, 3.125]},
    {"op": "tick"},
    {"op": "advance", "s": 1},
    {"op": "tick"},
    cmd(A, "/help"),
    cmd(A, "/help roll"),
    cmd(A, "/help /reset"),
    cmd(A, "/help mute"),
    cmd(A, "/help admin"),
    cmd(ADM, "/help admin"),
    cmd(ADM, "/?"),
    cmd(A, "/who"),
    cmd(A, "/where"),
    cmd(B, "/where"),
    cmd(A, "/roll"),
    cmd(A, "/roll 6", ch="fireteam"),
    cmd(A, "/roll 1"),
    {"op": "advance", "s": 16},
    cmd(A, "/roll x"),
    cmd(A, "/titles"),
    cmd(C, "/titles"),
    cmd(A, "/title"),
    {"op": "advance", "s": 16},
    cmd(A, "/title off"),
    cmd(A, "/title alp"),
    cmd(A, "/title crota"),
    cmd(ADM, "/title dev"),
    {"op": "advance", "s": 1},
    {"op": "advance", "s": 16},
    cmd(A, "/playtime"),
    cmd(A, "/playtime betaname"),
    cmd(A, "/bug the door does not open", cid=5),
    cmd(B, "/report alphaname   spamming the chat", cid=6),
    cmd(B, "/report"),
    cmd(B, "/frobnicate now"),
    cmd(B, "/mute alphaname 5"),
    cmd(ADM, "/mute betaname 5"),
    cmd(B, "/who"),
    cmd(B, "/help"),
    cmd(ADM, "/unmute betaname"),
    cmd(ADM, "/say hello  everyone"),
    cmd(ADM, "/lead"),
    {"op": "advance", "s": 16},
    cmd(A, "/g hi all"),
    cmd(A, "/i nobody", cid=9),
    cmd(A, "/f just me"),
    {"op": "advance", "s": 16},
    cmd(A, "/reset-instance"),
    cmd(A, "/cancel"),
    cmd(A, "/reset someone"),
    {"op": "instance", "key": ["activity", 46], "host_id": 0x90, "age": 10, "members": [[A, 1]]},
    cmd(A, "/reset-instance"),
    {"op": "instance", "key": ["activity", 40], "host_id": 0x91, "age": 5, "members": [[B, 1], [C, 2]]},
    cmd(B, "/reset"),
    cmd(B, "/where"),
    {"op": "advance", "s": 16},
    cmd(A, "/give betaname 1"),
    {"op": "title_set", "xuid": A, "id": "dev"},
    {"op": "title_set", "xuid": A, "id": None},
    {"op": "title_set", "xuid": A, "id": "alpha"},
    {"op": "raid_complete", "ev": {"raid": "Chamber of Flies", "players": [A, B], "character_ids": [0x7003], "phase": "crota"}},
    {"op": "raid_complete", "ev": {"raid": "VAULT OF GLASS", "players": [A]}},
    {"op": "advance", "s": 16},
    {"op": "chat", "xuid": A, "text": "with a title"},
    {"op": "chat", "xuid": ADM, "text": "admin line"},
    cmd(C, "/titles"),
    {"op": "connect", "xuid": C, "caps": ["chat", "titles"]},
    {"op": "tick"},
    cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"),
    cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"), cmd(B, "/who"),
    {"op": "advance", "s": 61},
    {"op": "tick"},
    cmd(A, "/playtime"),
    {"op": "files"},
]

ROLL = re.compile(r"rolls \d+")


def mask(o):
    s = json.dumps(o, default=str)
    s = ROLL.sub("rolls N", s)
    s = re.sub(r'"roll": \d+', '"roll": 0', s)
    return json.loads(s)


class Clock:
    def __init__(self):
        self.t = T0

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += s


class FakeHub:
    def __init__(self):
        self.conns, self.out, self.reqs, self.pos = {}, [], [], {}

    def players(self):
        return sorted(self.conns)

    def caps(self, p):
        return frozenset(self.conns.get(str(p).upper(), ()))

    def connections(self, p):
        return 1 if p in self.conns else 0

    def send(self, p, msg):
        if str(p).upper() not in self.conns:
            return 0
        self.out.append([str(p).upper(), json.loads(json.dumps(msg))])
        return 1

    def show(self, p, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default"):
        return self.send(p, {"type": "show", "id": nid, "title": title, "sub": sub, "ttl_s": ttl_s})

    def request(self, p, kind, payload=None, callback=None, timeout_s=8.0):
        p = str(p).upper()
        if p not in self.conns:
            return 0
        self.reqs.append([p, kind, dict(payload or {})])
        reply = None
        if kind == "where":
            pos = self.pos.get(p)
            reply = {"reply": "where", "ok": True, "x": pos[0], "y": pos[1], "z": pos[2]} if pos else {"reply": "where", "ok": False, "why": "no"}
        if callback is not None:
            callback(reply)
        return len(self.reqs)


def pid(x):
    return bytes.fromhex(x) + bytes(28)


def main():
    clock = Clock()
    hub = FakeHub()
    tmp = tempfile.mkdtemp(prefix="chat_cmd_ref_")
    real_store = gamestate.STORE
    gamestate.STORE = gamestate.Store()
    gamestate.STORE._path = os.path.join(tmp, "accounts.json")
    accounts = {}
    for a in ACCOUNTS:
        acc, _ = gamestate.STORE.account_for(pid(a["xuid"]))
        acc.characters.append({"id": a["char"], "name": a["name"], "class": a["class"], "selected_t": T0 - a["selected_ago"],
                               "profile_t": T0 - a["profile_ago"], "profile": {}, "items": {"level": a["level"]}})
        accounts[a["xuid"]] = acc
    insts = []
    worldserver.FIRETEAM_LEADERS.clear()
    logs, outputs = [], []
    hubmod = SimpleNamespace(get=lambda: hub, install=lambda *a, **k: False, subscribe=lambda *a, **k: None,
                             logtag=lambda: SimpleNamespace(detached=lambda log, tag: log))
    settings = {
        "ws_state_file": os.path.join(tmp, "accounts.json"),
        "xdr_admin": {"admins": {ADM: "testplayer2"}},
        "xdr_chat": {"channels": ["instance", "fireteam", "global"], "burst": 10, "refill_s": 1.5},
        "xdr_chat_cmd": {"titles": {"alpha": True}, "playtime_save_s": 60},
        "xdr_title_seed": {"dev": [B], "nope": [A]},
    }
    try:
        for step in STEPS:
            op = step["op"]
            hub.out, hub.reqs, logs[:] = [], [], []
            out = None
            logf = lambda note, **f: logs.append([note, json.loads(json.dumps(f, default=str))])  # noqa: E731
            if op == "settings":
                for m in (cc, cx, ax):
                    m.uninstall()
                cst = cx._st()
                cst.clock, cst.hub_mod, cst.engine_mods, cst.fleet, cst.pvp_rows = clock, hubmod, (gamestate, activityhost, worldserver), False, {46}
                ast = ax._st()
                ast.clock, ast.sleep, ast.sync, ast.hub_mod = clock, clock.sleep, True, hubmod
                ast.engine_mods = (gamestate, activityhost, worldserver, control)
                ast.fb_mod = SimpleNamespace(ACTIVE=None)
                ast.control_dir_override = tmp
                st = cc._st()
                st.clock, st.chat_mod, st.admin_mod, st.beacon, st.rng = clock, cx, ax, False, random.Random(7)
                cx.install(settings, logf, {}, thread=False)
                ax.install(settings, logf, {}, thread=False)
                cc.install(settings, logf, {}, thread=False)
            elif op == "raid_first":
                with open(os.path.join(tmp, "raid_first.json"), "w") as f:
                    json.dump(step["doc"], f)
            elif op == "connect":
                hub.conns[step["xuid"]] = set(step["caps"])
            elif op == "pos":
                hub.pos[step["xuid"]] = tuple(step["pos"])
            elif op == "instance":
                inst = activityhost.Instance(tuple(step["key"]), step["host_id"])
                inst.created = 5000.0 - step["age"]
                inst.manager = {"activity_index": step["key"][1]}
                inst.members = [SimpleNamespace(account_id=accounts[x].account_id, inst_bubble=b, left=False, identity=x,
                                                character=accounts[x].characters[0]) for x, b in step["members"]]
                activityhost.INSTANCES[tuple(step["key"])] = inst
                insts.append(inst)
            elif op == "advance":
                clock.t += step["s"]
            elif op == "tick":
                out = {"tick": cc.tick(), "chat_tick": cx.tick()}
            elif op == "cmd":
                cx.on_chat_send(step["xuid"], {"event": "chat_send", "ch": step["ch"], "text": step["text"], "cid": step["cid"]})
                out = {}
            elif op == "chat":
                cx.on_chat_send(step["xuid"], {"event": "chat_send", "ch": "global", "text": step["text"], "cid": 1})
                out = {}
            elif op == "title_set":
                cc.on_title_set(step["xuid"], {"event": "title_set", "id": step["id"]})
                out = {}
            elif op == "raid_complete":
                out = {"granted": cc.on_raid_complete(step["ev"])}
            elif op == "files":
                docs = {}
                for name in ("titles.json", "playtime.json"):
                    with open(os.path.join(tmp, name)) as f:
                        docs[name] = json.load(f)
                reps = []
                for name in sorted(os.listdir(os.path.join(tmp, "reports"))):
                    with open(os.path.join(tmp, "reports", name)) as f:
                        reps += [json.loads(l) for l in f]
                out = {"files": docs, "reports": reps}
            else:
                raise SystemExit("unknown op %r" % op)
            if out is not None:
                out.update(sent=hub.out, reqs=hub.reqs, logs=logs)
                out = json.loads(json.dumps(mask(out)).replace(tmp, "<tmp>"))
            outputs.append(out)
    finally:
        for inst in insts:
            activityhost.INSTANCES.pop(inst.key, None)
        gamestate.STORE = real_store
        worldserver.FIRETEAM_LEADERS.clear()
        for m in (cc, cx, ax):
            m.uninstall()
        shutil.rmtree(tmp, ignore_errors=True)
    ids = {a["xuid"]: accounts[a["xuid"]].account_id for a in ACCOUNTS}
    doc = {"about": "chat_cmd_x360.py reference run (frontier-social tools/chat_cmd_ref.py)", "t0": T0, "accounts": ACCOUNTS,
           "account_ids": ids, "settings_paths": True, "steps": STEPS, "outputs": outputs}
    path = os.path.join(HERE, "..", "tests", "data", "chat_cmd_ref.json")
    with open(path, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, sort_keys=True)
    print("chat_cmd_ref: %d steps -> %s" % (sum(1 for o in outputs if o is not None), os.path.relpath(path)))


if __name__ == "__main__":
    main()
