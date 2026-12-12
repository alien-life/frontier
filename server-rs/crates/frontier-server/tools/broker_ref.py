#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/fireteam_broker.py (X1, NOTES_X1 X1-14): the Broker's decisions, roster invites,
admin invites, the family-7 record and the tokens, driven over a scripted fact source and a fake clock. Writes
tests/data/broker_ref.json; tests/broker_ref.rs replays every step through the Rust broker and compares results and log lines.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-server/tools/broker_ref.py"""
import importlib.util
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
spec = importlib.util.spec_from_file_location("fireteam_broker", os.path.join(XD, "server", "handlers", "fireteam_broker.py"))
fb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fb)

HOST, ALICE, BOB, CAROL = "0009000000A00001", "0009000000A00002", "0009000000A00003", "0009000000A00004"
SESSION = bytes([0, 0x58, 0x44, 0x52, 0, 0, 0, 1, 0x0A, 0x4D, 0x6E, 0x0B]) + bytes(range(48))
SECRET = bytes(range(32))


class Facts:
    """the per-step facts: hosts {xuid: host dict}, friends {"HOST|XUID": friend dict}, default host, alive instance ids"""

    def __init__(self):
        self.hosts, self.friends, self.default, self.alive = {}, {}, None, set()

    def host_of(self, x):
        h = self.hosts.get(x)
        if h is None:
            return {"xuid": x, "online": False, "session": None, "members": 0, "since": None, "name": None}
        h = dict(h)
        h["session"] = bytes.fromhex(h["session"]) if h.get("session") else None
        return h

    def friend_of(self, host, x):
        return dict(self.friends.get("%s|%s" % (host, x)) or {"known": False, "selected_age": None, "member": False})


class One:
    def __init__(self, facts, host):
        self.facts, self.x = facts, host

    def host(self):
        return self.facts.host_of(self.x)

    def friend(self, xuid):
        return self.facts.friend_of(self.x, xuid)


class Multi:
    def __init__(self, facts):
        self.facts = facts

    def for_host(self, x):
        return One(self.facts, str(x).upper())

    def host(self):
        if not self.facts.default:
            return {"xuid": None, "online": False, "session": None, "members": 0, "since": None, "name": None}
        return self.facts.host_of(self.facts.default)

    def friend(self, xuid):
        return self.facts.friend_of(self.facts.default or "0" * 16, xuid)

    def instance_alive(self, i):
        return i in self.facts.alive


def enc(v):
    if isinstance(v, (bytes, bytearray)):
        return {"hex": bytes(v).hex()}
    if isinstance(v, tuple):
        return [enc(x) for x in v]
    if isinstance(v, list):
        return [enc(x) for x in v]
    if isinstance(v, dict):
        return {str(k): enc(x) for k, x in v.items()}
    return v


def scenario(name, cfg, steps_fn):
    facts = Facts()
    now = [1000.0]
    lines = []
    b = fb.Broker(Multi(facts), SECRET, clock=lambda: now[0], log=lambda event, **k: lines.append(dict(k, event=event)), **cfg)
    out = []

    def step(op, *args, **kw):
        del lines[:]
        fn = getattr(b, op)
        res = fn(*args, **kw)
        out.append({"now": now[0], "facts": {"hosts": json.loads(json.dumps(facts.hosts)), "friends": json.loads(json.dumps(facts.friends)),
                                               "default": facts.default, "alive": sorted(facts.alive)},
                    "op": op, "args": enc(list(args)), "kw": enc(kw), "result": enc(res), "lines": enc(list(lines))})
        return res

    steps_fn(facts, now, step)
    return {"name": name, "cfg": cfg, "steps": out}


def s_auto(facts, now, step):
    """auto_invite: decide / invite / ack / status through every refusal"""
    facts.default = HOST
    facts.hosts[HOST] = {"xuid": HOST, "online": True, "session": SESSION.hex(), "members": 1, "since": 990.0, "name": "Host",
                         "instance_age": 30.0, "instance_id": 7}
    facts.alive = {7}
    facts.friends["%s|%s" % (HOST, ALICE)] = {"known": True, "selected_age": 60.0, "member": False}
    step("decide", ALICE)
    step("status", ALICE)
    step("invite", ALICE, 0.0, None)
    step("invited_by", ALICE, HOST)
    step("invite", ALICE, 0.0, step("decide", ALICE)[1]["etag"])
    step("ack", ALICE, step("decide", ALICE)[1]["etag"], "taken")
    step("status", ALICE)
    facts.hosts[HOST]["instance_age"] = 3.0
    step("decide", ALICE)
    facts.hosts[HOST]["instance_age"] = 30.0
    facts.friends["%s|%s" % (HOST, ALICE)]["selected_age"] = 4.5
    step("decide", ALICE)
    facts.friends["%s|%s" % (HOST, ALICE)]["selected_age"] = None
    step("decide", ALICE)
    step("status", ALICE)
    facts.friends["%s|%s" % (HOST, ALICE)].update(selected_age=60.0, joining=True)
    step("decide", ALICE)
    facts.friends["%s|%s" % (HOST, ALICE)].update(joining=False, member=True)
    step("decide", ALICE)
    facts.friends["%s|%s" % (HOST, ALICE)]["member"] = False
    facts.hosts[HOST]["members"] = 8
    step("decide", ALICE)
    facts.hosts[HOST]["members"] = 9
    step("status", ALICE)
    facts.hosts[HOST].update(members=2, online=False)
    step("decide", ALICE)
    step("invite", ALICE, 0.0, None)
    facts.hosts[HOST]["online"] = True
    facts.hosts[HOST]["session"] = None
    step("decide", ALICE)
    facts.hosts[HOST]["session"] = SESSION.hex()
    # the instance the invite was served for ended: invited_by forgets
    facts.alive = set()
    step("invited_by", ALICE, HOST)
    step("invited_by", ALICE, HOST)
    step("invited_by", BOB, HOST)
    facts.alive = {7}
    step("invite", ALICE, 0.0, None)
    step("forget", ALICE, "left the host's instance (kind 14)", instance_id=8)
    step("forget", ALICE, "left the host's instance (kind 14)", instance_id=7)
    step("invited_by", ALICE, HOST)
    step("rate_ok", "10.0.0.1", 2, 60.0)
    step("rate_ok", "10.0.0.1", 2, 60.0)
    step("rate_ok", "10.0.0.1", 2, 60.0)
    now[0] += 61.0
    step("rate_ok", "10.0.0.1", 2, 60.0)


def s_roster(facts, now, step):
    """auto_invite false (prod): roster invites request / accept, the rate limit, expiry, foreign accepts, orbit records"""
    facts.default = None
    facts.hosts[HOST] = {"xuid": HOST, "online": True, "session": SESSION.hex(), "members": 2, "since": 990.0, "name": "Host",
                         "instance_age": 40.0, "instance_id": 11}
    facts.hosts[BOB] = {"xuid": BOB, "online": True, "session": SESSION[::-1].hex(), "members": 1, "since": 995.0, "name": "Bob",
                        "orbit": True, "instance_id": None}
    facts.alive = {11}
    facts.friends["%s|%s" % (HOST, ALICE)] = {"known": True, "selected_age": 8.0, "member": False}
    facts.friends["%s|%s" % (BOB, CAROL)] = {"known": True, "selected_age": 100.0, "member": False}
    facts.friends["%s|%s" % (HOST, CAROL)] = {"known": True, "selected_age": 100.0, "member": True, "co_located": True}
    step("invite", ALICE, 0.0, None)
    step("status", ALICE)
    step("request", HOST, "nothex")
    step("request", HOST, HOST.lower())
    r = step("request", HOST, ALICE.lower())
    pid = r[1]["id"]
    step("pending_for", ALICE)
    now[0] += 2.0
    step("request", HOST, ALICE)
    step("request", HOST, CAROL)
    step("accept", BOB, pid)
    step("accept", ALICE, pid)
    step("accept", ALICE, "nope")
    step("pending_for", ALICE)
    now[0] += 13.0
    facts.friends["%s|%s" % (HOST, ALICE)]["selected_age"] = 21.0
    step("accept", ALICE, pid, deliver="notice")
    step("invited_by", ALICE, HOST)
    step("invite", ALICE, 0.0, None)
    r = step("request", HOST, ALICE)
    step("accept", ALICE, r[1]["id"])
    step("invite", ALICE, 0.0, None)
    step("invite", ALICE, 0.0, None)
    # an orbit inviter: the record lasts record_s
    r = step("request", BOB, CAROL)
    step("accept", CAROL, r[1]["id"])
    step("invited_by", CAROL, BOB)
    now[0] += 1801.0
    step("invited_by", CAROL, BOB)
    # rate limit: 6 per minute per inviter (the earlier requests are older than 60 s now)
    for _ in range(7):
        step("request", HOST, CAROL)
    # expiry
    r = step("request", BOB, ALICE)
    now[0] += 61.0
    step("expire")
    step("accept", ALICE, r[1]["id"])
    r = step("request", BOB, CAROL)
    now[0] += 60.5
    step("accept", CAROL, r[1]["id"])


def s_admin(facts, now, step):
    """admin_invite (admin_x360 join / pull): no friends list or rate limit, settle waits unless force"""
    facts.hosts[HOST] = {"xuid": HOST, "online": True, "session": SESSION.hex(), "members": 3, "since": 990.0, "name": "Host",
                         "instance_age": 5.0, "instance_id": 21}
    facts.alive = {21}
    facts.friends["%s|%s" % (HOST, ALICE)] = {"known": True, "selected_age": 2.0, "member": False}
    step("admin_invite", "bad", ALICE)
    step("admin_invite", HOST, HOST)
    step("admin_invite", HOST, ALICE)
    step("admin_invite", HOST, ALICE, force=True)
    step("invited_by", ALICE, HOST)
    step("invite", ALICE, 0.0, None)
    facts.friends["%s|%s" % (HOST, ALICE)]["member"] = True
    step("admin_invite", HOST, ALICE, deliver="notice", force=True)


def s_friends(facts, now, step):
    """a friends list and a full host"""
    facts.default = HOST
    facts.hosts[HOST] = {"xuid": HOST, "online": True, "session": SESSION.hex(), "members": 2, "since": 990.0, "name": None}
    facts.friends["%s|%s" % (HOST, ALICE)] = {"known": True, "selected_age": 30.0, "member": False}
    facts.friends["%s|%s" % (HOST, BOB)] = {"known": True, "selected_age": 30.0, "member": False}
    step("decide", ALICE)
    step("decide", BOB)
    step("status", ALICE)
    step("admin_invite", HOST, ALICE)


def tokens():
    t = fb.make_token(SECRET, ALICE.lower())
    cases = [t, t.lower(), ALICE.lower() + "." + t.split(".")[1], t.split(".")[0] + "." + t.split(".")[1].upper(), BOB + "." + t.split(".")[1],
             "x", "", ALICE + ".", " " + t + " ", t + ".x", "0009000000A0000G.00"]
    return {"secret": SECRET.hex(), "token_alice": t, "token_bob": fb.make_token(SECRET, BOB),
            "checks": [{"token": c, "deny": d, "xuid": fb.check_token(SECRET, c, d)} for c in cases for d in ([], [ALICE.lower()])],
            "invite_line": fb.invite_line(fb.build_invite(int(HOST, 16), int(ALICE, 16), SESSION)),
            "binds": [[a, fb.check_bind(a)] for a in ("127.0.0.1", "0.0.0.0", "10.1.2.3", "192.168.0.4", "172.16.9.9", "100.64.1.1",
                                                       "100.128.0.1", "8.8.8.8", "169.254.3.3")]}


def main():
    doc = {"generator": "server-rs/crates/frontier-server/tools/broker_ref.py", "source": "XeniaDestiny/server/handlers/fireteam_broker.py",
           "tokens": tokens(),
           "scenarios": [scenario("auto", {"capacity": 8, "settle_s": 20.0, "host_settle_s": 15.0}, s_auto),
                         scenario("roster", {"capacity": 8, "settle_s": 20.0, "auto_invite": False, "invite_ttl_s": 60.0, "rate_per_min": 6},
                                  s_roster),
                         scenario("admin", {"capacity": 8, "settle_s": 20.0, "auto_invite": False, "friends": [BOB]}, s_admin),
                         scenario("friends", {"capacity": 2, "friends": [BOB.lower()]}, s_friends)]}
    fb.ORBIT.update(on=True)
    path = os.path.join(HERE, "..", "tests", "data", "broker_ref.json")
    with open(path, "w") as f:
        json.dump(doc, f, indent=None, sort_keys=False)
        f.write("\n")
    print("wrote %s: %d steps" % (os.path.normpath(path), sum(len(s["steps"]) for s in doc["scenarios"])))


if __name__ == "__main__":
    main()
