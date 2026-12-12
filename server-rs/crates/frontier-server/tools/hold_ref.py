"""Reference run of XeniaDestiny/server/handlers/netops_x360.py's Hold (hold / Hold.update / route_hold / release; NETOPS-2) for
frontier-server's netops holds (X7). A fake notice hub (connections, caps, link_ids, request -> callback) and a fake instance whose
holder the script moves; the clock is the script's. Writes every unit_set the Python sent, in order, as
{"step", "player", "payload", "version"} plus the hold's describe() after each step, to tests/data/hold_ref.json.

    XeniaDestiny/server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-server/tools/hold_ref.py
"""
import importlib.util
import json
import os
import sys
import types

HERE = os.path.dirname(os.path.abspath(__file__))
HANDLERS = os.path.normpath(os.path.join(HERE, "../../../../server/handlers"))
OUT = os.path.join(HERE, "../tests/data/hold_ref.json")
P1, P2 = "0009F10000000002", "0009F10000000003"

spec = importlib.util.spec_from_file_location("netops_x360", os.path.join(HANDLERS, "netops_x360.py"))
nx = importlib.util.module_from_spec(spec)
spec.loader.exec_module(nx)

clock = [1000.0]
nx.time = types.SimpleNamespace(time=lambda: clock[0], sleep=lambda s: None)


class Hub:
    def __init__(self):
        self.links = {P1: [1], P2: [2]}
        self.sent = []
        self.next = 0

    def connections(self, x):
        return len(self.links.get(x, []))

    def caps(self, x):
        return {"unit_set"} if self.links.get(x) else set()

    def link_ids(self, x):
        return list(self.links.get(x, []))

    def request(self, x, cap, payload, callback=None, timeout_s=None):
        self.next += 1
        self.sent.append({"player": x, "cap": cap, "payload": payload, "cb": callback})
        return self.next


hub = Hub()
holder = [P1]
st = nx._st()
st.cfg = dict(nx.DEFAULTS, hold_retry_s=0.3)
nx._hub = lambda: hub
nx._holder_of = lambda inst, key, bubble=None: holder[0]
nx._members = lambda inst: [P1, P2]
out = {"sends": [], "describe": []}
seen = [0]
step = [""]


def flush():
    for s in hub.sent[seen[0]:]:
        out["sends"].append({"step": step[0], "player": s["player"], "payload": s["payload"]})
    seen[0] = len(hub.sent)


def answer(i, ok, why=None):
    s = hub.sent[i]
    s["cb"]({"ok": ok, "why": why} if why else {"ok": ok})


def snap(h):
    d = h.describe()
    out["describe"].append({"step": step[0], "applied": d["applied"], "ever": d["ever"], "version": d["version"],
                            "fields": d["fields"], "failed": d["failed"]})


step[0] = "bad"
assert nx.hold(object(), squad="502EF696/1/35", restore=True) is None
step[0] = "hold"
h = nx.hold(object(), squad="502EF696/1/35", bubble=8, immune=True, **{"except": [4]})
flush()
answer(0, True)
snap(h)
step[0] = "reroute_applied"
nx.route_hold(h)
flush()
step[0] = "holder_moves"
holder[0] = P2
nx.route_hold(h)
flush()
answer(len(hub.sent) - 1, True)
snap(h)
step[0] = "update"
h.update(immune=False)
flush()
answer(len(hub.sent) - 1, False, "no squad")
snap(h)
step[0] = "retry_early"
clock[0] += 0.1
nx.route_hold(h)
flush()
step[0] = "retry_late"
clock[0] += 0.35
nx.route_hold(h)
flush()
answer(len(hub.sent) - 1, True)
snap(h)
step[0] = "reconnect"
hub.links[P2] = [3]
nx.route_hold(h)
flush()
answer(len(hub.sent) - 1, True)
snap(h)
step[0] = "release"
nx.release(h)
flush()
for s in out["sends"]:
    s["payload"] = json.loads(json.dumps(s["payload"]))
os.makedirs(os.path.dirname(OUT), exist_ok=True)
with open(OUT, "w") as f:
    json.dump(out, f, indent=1, sort_keys=True)
print(len(out["sends"]), "sends,", len(out["describe"]), "snapshots ->", os.path.normpath(OUT))
