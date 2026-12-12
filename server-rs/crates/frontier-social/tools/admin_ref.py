#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/admin_x360.py (X4, NOTES_X4 X4-1): every admin command over a scripted world
(accounts in the real gamestate store, real activityhost.Instance objects with scripted members, a fake notice hub answering where /
teleport / fireteam requests, a scripted invite broker, a fake clock whose sleeps run the world's hooks - the shape of
server/tests/test_admin_x360.py), writing tests/data/admin_ref.json = {"scenario": steps, "outputs": [...]}. tests/admin_ref.rs
replays the SAME steps through the Rust admin (frontier_social::admin) over the same scripted world and compares every result line
and every job line.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-social/tools/admin_ref.py"""
import importlib.util
import json
import os
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
HANDLERS = os.path.join(XD, "server", "handlers")
sys.path.insert(0, os.path.join(ROOT, "destiny_re", "server"))
sys.path.insert(0, HANDLERS)
sys.dont_write_bytecode = True

from sre_server import activityhost, control, gamestate, worldserver  # noqa: E402

spec = importlib.util.spec_from_file_location("admin_x360_ref", os.path.join(HANDLERS, "admin_x360.py"))
ax = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ax)

HOST, ALICE, ADMIN, ADMIN2, BOB = "0009000000C00001", "0009000000C00002", "0009F10000000002", "0009000000C0000A", "0009000000D00003"
T0 = 1_000_000.0
CAPS = ["markers", "prompt", "ghost_light", "roster", "invite_send", "invite"]

# ---- the scenario: accounts, then steps (each replayed by the Rust test) ----------------------------------------------------------------
ACCOUNTS = [
    {"xuid": HOST, "char": 0x5000, "name": "Hostchar", "class": 1, "level": 20, "selected_ago": 600, "profile_ago": 30},
    {"xuid": ALICE, "char": 0x5001, "name": "Alicechar", "class": 2, "level": 7, "selected_ago": 600, "profile_ago": 30},
    {"xuid": ADMIN, "char": 0x5002, "name": "Testplayer", "class": 0, "level": 25, "selected_ago": 600, "profile_ago": 30},
    {"xuid": ADMIN2, "char": 0x5003, "name": "Otheradmin", "class": 1, "level": None, "selected_ago": 600, "profile_ago": 30},
    {"xuid": BOB, "char": 0x5004, "name": "Alicechar", "class": 0, "level": 3, "selected_ago": 900, "profile_ago": 900},
]
P40 = ["activity", 40]
P0 = ["activity", 0]
P46 = ["activity", 46]


def cmd(c, *args, serial=1, **kw):
    doc = {"serial": serial, "cmd": c, "args": list(args)}
    doc.update(kw)
    return {"op": "cmd", "doc": doc}


STEPS = [
    {"op": "settings", "admin": {"admins": {ADMIN: "testplayer2"}},
     "bap": {"ah_shared_instance": True, "ah_scenario_by_activity": {"40": "cosmo_patrols_1"}}},
    {"op": "instance", "key": P40, "host_id": 0x77, "age": 120, "members": [[HOST, 7]]},
    {"op": "connect", "xuid": HOST, "caps": CAPS},
    {"op": "connect", "xuid": ALICE, "caps": CAPS},
    {"op": "connect", "xuid": ADMIN, "caps": CAPS},
    cmd("who", **{"as": HOST}),
    cmd("admins"),
    {"op": "admins_add", "xuid": ADMIN2, "label": "second"},
    cmd("admins"),
    cmd("admins", **{"as": ADMIN2.lower()}),
    {"op": "admins_del", "xuid": ADMIN2},
    cmd("shutdown"),
    cmd("who", args="notalist"),
    {"op": "leaders", "pairs": [[ALICE, HOST]]},
    cmd("who"),
    cmd("find", "Alicechar"),
    {"op": "leaders", "pairs": []},
    cmd("instances"),
    cmd("find", HOST),
    cmd("find", "aLiCeChAr"),
    cmd("find", "test"),
    cmd("find", "0009F1"),
    cmd("find", "0009000000C0"),
    cmd("find", "zz-nobody"),
    cmd("find"),
    cmd("find", "alicechar"),
    {"op": "pos", "xuid": HOST, "pos": [-82.0, -819.0, 12.0]},
    {"op": "pos", "xuid": ADMIN, "pos": [-60.0, -800.0, 12.5]},
    cmd("where", "Hostchar"),
    cmd("where", "Alicechar"),
    cmd("where", BOB),
    cmd("say", "Hostchar", "an", "admin", "is", "joining"),
    cmd("say", "all", "server", "restart", "soon"),
    cmd("say", BOB, "hello"),
    cmd("say", "x"),
    # join
    cmd("join", "Alicechar"),
    {"op": "instance", "key": P0, "host_id": 0x88, "age": 30, "members": [[ADMIN, 3]]},
    cmd("join", "Hostchar"),
    {"op": "remove", "key": P0, "xuid": ADMIN},
    {"op": "broker", "on": False},
    cmd("join", "Hostchar"),
    {"op": "broker", "on": True},
    {"op": "hook", "name": "arrive", "key": P40, "xuid": ADMIN, "bubble": 7},
    cmd("join", "hostc", serial=41),
    {"op": "hook", "name": None},
    cmd("join", "Hostchar"),
    {"op": "remove", "key": P40, "xuid": ADMIN},
    {"op": "caps", "xuid": ADMIN, "caps": ["markers", "prompt"]},
    cmd("join", "Hostchar", serial="s-2"),
    {"op": "caps", "xuid": ADMIN, "caps": CAPS},
    {"op": "broker_refuse", "invitee": ADMIN, "code": 425, "body": {"ok": False, "reason": "friend_not_in_orbit_yet", "retry_after": 15}},
    cmd("join", "Hostchar"),
    {"op": "hook", "name": "arrive", "key": P40, "xuid": ADMIN, "bubble": 7},
    cmd("join", "Hostchar", "force", serial=43),
    {"op": "hook", "name": None},
    {"op": "broker_refuse", "invitee": None},
    # goto: same instance
    {"op": "pos", "xuid": HOST, "pos": [-82.0, -819.0, 12.0]},
    {"op": "pos", "xuid": ADMIN, "pos": [-60.0, -800.0, 12.5]},
    cmd("goto", "Hostchar", serial=50),
    {"op": "bubble", "key": P40, "xuid": ADMIN, "bubble": 13},
    cmd("goto", "Hostchar"),
    {"op": "hook", "name": "follow", "key": P40, "xuid": ADMIN},
    cmd("goto", "Hostchar", "force", serial=51),
    {"op": "hook", "name": None},
    {"op": "remove", "key": P40, "xuid": ADMIN},
    # goto from orbit by join
    {"op": "pos", "xuid": ADMIN, "pos": [0.0, 0.0, 0.0]},
    {"op": "hook", "name": "arrive_far", "key": P40, "xuid": ADMIN, "bubble": 7, "pos": [-40.0, -790.0, 12.0]},
    cmd("goto", "Hostchar", serial=52),
    {"op": "hook", "name": None},
    {"op": "remove", "key": P40, "xuid": ADMIN},
    # goto from orbit by chain
    {"op": "pos", "xuid": ADMIN, "pos": [0.0, 0.0, 0.0]},
    {"op": "admin_cfg", "key": "goto_orbit", "value": "chain"},
    {"op": "hook", "name": "launch", "key": P40, "xuid": ADMIN, "bubble": 7, "pos": [-70.0, -805.0, 12.0]},
    cmd("goto", "Hostchar", serial=53),
    {"op": "hook", "name": None},
    {"op": "remove", "key": P40, "xuid": ADMIN},
    {"op": "bap", "key": "ah_shared_instance", "value": None},
    cmd("goto", "Hostchar"),
    {"op": "bap", "key": "ah_shared_instance", "value": True},
    {"op": "admin_cfg", "key": "goto_orbit", "value": "join"},
    {"op": "instance", "key": P0, "host_id": 0x89, "age": 10, "members": [[ADMIN, 3]]},
    cmd("goto", "Hostchar"),
    {"op": "remove", "key": P0, "xuid": ADMIN},
    cmd("goto", "Alicechar"),
    cmd("goto", "Hostchar", serial=54),
    # a teleport the game undoes
    {"op": "add", "key": P40, "xuid": ADMIN, "bubble": 7},
    {"op": "pos", "xuid": ADMIN, "pos": [-60.0, -800.0, 12.5]},
    {"op": "teleport_snap", "pos": [-82.0, -819.0, 12.0]},
    cmd("goto", "Hostchar", serial=55),
    {"op": "teleport_snap", "pos": None},
    {"op": "remove", "key": P40, "xuid": ADMIN},
    # far teleport: steps of 400 m
    {"op": "add", "key": P40, "xuid": ADMIN, "bubble": 7},
    {"op": "pos", "xuid": ADMIN, "pos": [900.0, -819.0, 12.0]},
    cmd("goto", "Hostchar", serial=56),
    {"op": "remove", "key": P40, "xuid": ADMIN},
    # pull
    cmd("pull", "Alicechar"),
    {"op": "instance", "key": P46, "host_id": 0x90, "age": 5, "members": [[ADMIN, 2]]},
    {"op": "hook", "name": "arrive", "key": P46, "xuid": ALICE, "bubble": 2},
    cmd("pull", "Alicechar", serial=60),
    {"op": "hook", "name": None},
    cmd("pull", "Hostchar"),
    cmd("pull", "Alicechar"),
    {"op": "remove", "key": P46, "xuid": ALICE},
    cmd("pull", "Alicechar", serial=61),
    {"op": "remove", "key": P46, "xuid": ADMIN},
    # lead
    cmd("lead"),
    {"op": "leaders", "pairs": [[ADMIN, HOST]]},
    cmd("lead"),
    {"op": "caps", "xuid": HOST, "caps": CAPS + ["fireteam"]},
    {"op": "fireteam_reply", "op_name": "promote", "reply": {"reply": "fireteam", "ok": True, "confirmed": True}},
    cmd("lead"),
    {"op": "fireteam_reply", "op_name": "promote", "reply": {"reply": "fireteam", "ok": False, "why": "busy"}},
    cmd("lead"),
    {"op": "caps", "xuid": ADMIN, "caps": CAPS + ["fireteam"]},
    {"op": "fireteam_reply", "op_name": "state", "reply": {"reply": "fireteam", "ok": True, "leader": HOST, "members": [HOST, ADMIN, ALICE]}},
    {"op": "fireteam_reply", "op_name": "promote", "reply": {"reply": "fireteam", "ok": True, "confirmed": False}},
    cmd("lead"),
    {"op": "fireteam_reply", "op_name": "state", "reply": {"reply": "fireteam", "ok": True, "leader": ADMIN, "self_leader": True, "members": [ADMIN]}},
    cmd("lead"),
    {"op": "fireteam_reply", "op_name": "state", "reply": {"reply": "fireteam", "ok": False, "why": "no_fireteam"}},
    cmd("lead"),
    {"op": "fireteam_reply", "op_name": "state", "reply": None},
    cmd("lead"),
    {"op": "admin_cfg", "key": "lead_via", "value": "self"},
    cmd("lead"),
    {"op": "admin_cfg", "key": "lead_via", "value": "leader"},
    {"op": "leaders", "pairs": []},
    {"op": "caps", "xuid": ADMIN, "caps": CAPS},
    {"op": "caps", "xuid": HOST, "caps": CAPS},
    # jobs
    cmd("job"),
    cmd("job", "j1"),
    cmd("job", "j999"),
    # chat off
    cmd("mute", "Alicechar"),
    cmd("mutes"),
    cmd("chatsay", "hello"),
    # an identity world: a plain hello naming the admin gets nothing
    {"op": "identity", "on": True},
    cmd("goto", "Hostchar"),
    cmd("join", "Hostchar"),
    cmd("who"),
    {"op": "connect", "xuid": ADMIN, "caps": CAPS, "bound": True, "replace": True},
    {"op": "add", "key": P40, "xuid": ADMIN, "bubble": 7, "identity": "0000000000000000"},
    cmd("pull", "Alicechar"),
    {"op": "identity", "on": False},
    cmd("pull", "Alicechar", serial=70),
]


# ---- the scripted world -----------------------------------------------------------------------------------------------------------------
class Clock:
    def __init__(self):
        self.t = T0
        self.hooks = []

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += float(s)
        for h in list(self.hooks):
            h(self)


def pid(x):
    return bytes.fromhex(x) + bytes(28)


class FakeHub:
    def __init__(self):
        self.conns, self.out, self.reqs, self.pos = {}, [], [], {}
        self._lock = threading.Lock()
        self._by_player, self._bound = {}, {}
        self._require_identity = False
        self._identity_from = frozenset()
        self.ft = {}            # op -> reply
        self.snap = None
        self.clock = None

    def connect(self, x, caps=(), bound=False, replace=False):
        if replace:
            self._by_player.pop(x, None)
        self.conns[x] = set(caps)
        c = object()
        self._by_player.setdefault(x, set()).add(c)
        if bound:
            self._bound[c] = x

    def players(self):
        return sorted(self.conns)

    def connections(self, p):
        return len(self._by_player.get(p, ()))

    def caps(self, p):
        return frozenset(self.conns.get(str(p).upper(), ()))

    def send(self, p, msg):
        if str(p).upper() not in self.conns:
            return 0
        self.out.append((str(p).upper(), msg))
        return 1

    def show(self, p, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default"):
        return self.send(p, {"type": "show", "id": nid, "title": title, "sub": sub, "ttl_s": ttl_s})

    def request(self, p, kind, payload=None, callback=None, timeout_s=8.0):
        p = str(p).upper()
        if p not in self.conns:
            return 0
        payload = dict(payload or {})
        self.reqs.append([p, kind, payload])
        reply = None
        if kind == "where":
            pos = self.pos.get(p)
            reply = {"reply": "where", "ok": True, "x": pos[0], "y": pos[1], "z": pos[2]} if pos else {"reply": "where", "ok": False, "why": "no player"}
        elif kind == "teleport":
            tgt = (float(payload["x"]), float(payload["y"]), float(payload["z"]))
            cur = self.pos.get(p)
            if cur is None or sum((cur[i] - tgt[i]) ** 2 for i in range(3)) ** 0.5 > float(payload.get("max_m", 500)):
                reply = {"reply": "teleport", "ok": False, "why": "too far"}
            else:
                self.pos[p] = tgt
                reply = {"reply": "teleport", "ok": True, "after": list(tgt), "tries": 1}
                if self.snap is not None:
                    snap = self.snap
                    clock = self.clock

                    def h(_c, p=p, snap=snap):
                        self.pos[p] = tuple(snap)
                        clock.hooks.remove(h)
                    clock.hooks.append(h)
        elif kind == "fireteam":
            reply = self.ft.get(payload.get("op"))
            reply = dict(reply) if reply else None
        if callback is not None:
            callback(reply)
        return len(self.reqs)


class Broker:
    """the scripted invite broker (the Rust test's FakeFacts does the same): admin_invite answers 200 with an etag and the invite bytes
    host||invitee unless a refusal is scripted for that invitee; the record is kept for invited_by until forget"""

    def __init__(self):
        self.invited, self.ready, self.refuse = {}, {}, {}
        self._pend_lock = threading.Lock()

    def admin_invite(self, host, invitee, deliver="notice", force=False):
        r = self.refuse.get(invitee)
        if r is not None and not (force and r["code"] == 425):
            return r["code"], dict(r["body"]), None
        etag = "E%s%s" % (host[-4:], invitee[-4:])
        inv = bytes.fromhex(host + invitee)
        body = {"ok": True, "etag": etag, "members": 1 + sum(1 for i in self.invited.values() if i["host"] == host)}
        if r is not None:
            body["forced"] = r["body"].get("reason")
        inst, _m = ax.membership(host)
        self.invited[invitee] = {"host": host, "etag": etag, "instance_id": id(inst) if inst is not None else None}
        if deliver == "ready":
            self.ready[invitee] = (etag, inv, body)
        return 200, body, inv

    def invited_by(self, claimant, leader):
        i = self.invited.get(claimant)
        return bool(i and i["host"] == leader)

    def forget(self, xuid, why, instance_id=None):
        i = self.invited.get(xuid)
        if i is None or (instance_id is not None and i["instance_id"] != instance_id):
            return False
        del self.invited[xuid]
        return True


def main():
    clock = Clock()
    hub = FakeHub()
    hub.clock = clock
    broker = Broker()
    cdir = tempfile.mkdtemp(prefix="admin_ref_")
    real_store = gamestate.STORE
    gamestate.STORE = gamestate.Store()
    accounts = {}
    for a in ACCOUNTS:
        acc, _ = gamestate.STORE.account_for(pid(a["xuid"]))
        acc.characters.append({"id": a["char"], "name": a["name"], "class": a["class"], "selected_t": T0 - a["selected_ago"],
                               "profile_t": T0 - a["profile_ago"], "items": {"level": a["level"]} if a["level"] is not None else {}})
        accounts[a["xuid"]] = acc
    insts = {}
    worldserver.FIRETEAM_LEADERS.clear()
    control.reset()
    fb = SimpleNamespace(ACTIVE=broker)

    def member(x, idx, bubble, identity=None):
        acc = accounts[x]
        return SimpleNamespace(character=acc.characters[0], member_index=idx, account_id=acc.account_id, inst_bubble=bubble, left=False,
                               identity=identity if identity is not None else x, machine=bytes([2, 0, 0, 0, 0, 0, 0, idx]))

    def add(key, x, bubble, identity=None):
        inst = insts[tuple(key)]
        if not any(m is not None and m.account_id == accounts[x].account_id for m in inst.members):
            inst.members.append(member(x, len(inst.members), bubble, identity))

    def find_member(key, x):
        inst = insts.get(tuple(key))
        for m in (inst.members if inst else []):
            if m is not None and m.account_id == accounts[x].account_id:
                return m
        return None

    def make_hook(step):
        name = step.get("name")
        key, x = step.get("key"), step.get("xuid")
        if name == "arrive":
            return lambda c: add(key, x, step["bubble"])
        if name == "arrive_far":
            def h(c):
                m = find_member(key, x)
                if m is None:
                    add(key, x, None)
                elif m.inst_bubble is None:
                    m.inst_bubble = step["bubble"]
                    hub.pos[x] = tuple(step["pos"])
            return h
        if name == "follow":
            def h(c):
                q = [y for y in control.QUEUES["host"] if y.get("cmd") == "transfer"]
                if q:
                    find_member(key, x).inst_bubble = int(q[0]["args"][0])
            return h
        if name == "launch":
            def h(c):
                q = [y for y in control.QUEUES["character"] if y.get("cmd") == "chain"]
                if q and find_member(key, x) is None:
                    add(key, x, step["bubble"])
                    hub.pos[x] = tuple(step["pos"])
            return h
        return None

    ax.uninstall()
    st = ax._st()
    outputs = []
    try:
        for i, step in enumerate(STEPS):
            op = step["op"]
            out = None
            if op == "settings":
                ax.uninstall()
                st = ax._st()
                st.clock, st.sleep, st.sync = clock, clock.sleep, True
                st.hub_mod = SimpleNamespace(get=lambda: hub, install=lambda *a, **k: False, subscribe=lambda *a, **k: None)
                st.fb_mod = fb
                st.engine_mods = (gamestate, activityhost, worldserver, control)
                st.control_dir_override = cdir
                s = {"xdr_admin": step["admin"]}
                s.update(step["bap"])
                ax.install(s, lambda *a, **k: None, {}, thread=False)
            elif op == "instance":
                inst = activityhost.Instance(tuple(step["key"]), step["host_id"])
                inst.created = time.monotonic() - step["age"]
                inst.manager = {"activity_index": step["key"][1]}
                inst.members = []
                insts[tuple(step["key"])] = inst
                activityhost.INSTANCES[tuple(step["key"])] = inst
                for x, b in step["members"]:
                    add(step["key"], x, b)
            elif op == "add":
                add(step["key"], step["xuid"], step["bubble"], step.get("identity"))
            elif op == "remove":
                inst = insts[tuple(step["key"])]
                inst.members = [m for m in inst.members if m is None or m.account_id != accounts[step["xuid"]].account_id]
            elif op == "bubble":
                find_member(step["key"], step["xuid"]).inst_bubble = step["bubble"]
            elif op == "connect":
                hub.connect(step["xuid"], step["caps"], step.get("bound", False), step.get("replace", False))
            elif op == "caps":
                hub.conns[step["xuid"]] = set(step["caps"])
            elif op == "pos":
                hub.pos[step["xuid"]] = tuple(step["pos"])
            elif op == "teleport_snap":
                hub.snap = step["pos"]
            elif op == "leaders":
                worldserver.FIRETEAM_LEADERS.clear()
                for m, l in step["pairs"]:
                    worldserver.FIRETEAM_LEADERS[accounts[m].account_id] = accounts[l].account_id
            elif op == "admins_add":
                st.cfg["admins"][step["xuid"]] = step["label"]
            elif op == "admins_del":
                del st.cfg["admins"][step["xuid"]]
            elif op == "admin_cfg":
                st.cfg[step["key"]] = step["value"]
            elif op == "bap":
                st.settings[step["key"]] = step["value"]
            elif op == "broker":
                fb.ACTIVE = broker if step["on"] else None
            elif op == "broker_refuse":
                broker.refuse = {} if step["invitee"] is None else {step["invitee"]: {"code": step["code"], "body": step["body"]}}
            elif op == "fireteam_reply":
                hub.ft[step["op_name"]] = step["reply"]
            elif op == "identity":
                hub._require_identity = step["on"]
            elif op == "hook":
                h = make_hook(step)
                clock.hooks = [h] if h else []
            elif op == "cmd":
                control.reset()
                res_path = os.path.join(cdir, ax.RES_FILE)
                before = os.path.getsize(res_path) if os.path.exists(res_path) else 0
                hub.out, hub.reqs = [], []
                r = ax.run_command(step["doc"])
                jobs = []
                if os.path.exists(res_path):
                    with open(res_path, encoding="utf-8") as f:
                        f.seek(before)
                        jobs = [json.loads(line) for line in f if line.strip()]
                out = {"result": json.loads(json.dumps(r, default=str)), "job_lines": jobs, "sent": [[p, m] for p, m in hub.out],
                       "requests": hub.reqs, "queued": {k: [{"serial": c.get("serial"), "cmd": c.get("cmd"), "args": c.get("args"),
                                                                 "player": c.get("player")} for c in v] for k, v in control.QUEUES.items() if v},
                       "clock": clock.t}
            else:
                raise SystemExit("unknown op %r" % op)
            outputs.append(out)
    finally:
        for k in insts:
            activityhost.INSTANCES.pop(k, None)
        gamestate.STORE = real_store
        worldserver.FIRETEAM_LEADERS.clear()
        ax.uninstall()
    ids = {a["xuid"]: accounts[a["xuid"]].account_id for a in ACCOUNTS}
    doc = {"about": "admin_x360.py reference run (frontier-social tools/admin_ref.py)", "t0": T0, "accounts": ACCOUNTS,
           "account_ids": ids, "steps": STEPS, "outputs": outputs}
    path = os.path.join(HERE, "..", "tests", "data", "admin_ref.json")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, sort_keys=True)
    n = sum(1 for o in outputs if o)
    print("admin_ref: %d commands -> %s" % (n, os.path.relpath(path)))


if __name__ == "__main__":
    main()
