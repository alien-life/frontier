#!/usr/bin/env python3
"""Y12 (AUDIT_A1 PORTED-UNTESTED rows of frontier-world): py_ref.run() with three additions, nothing of py_ref.py changed.

1. Notices: the process-wide notice hub (handlers/notice_x360.py keeps it in sys.modules["xdr_notice_x360_state"].hub) is a recorder,
   so every hub.show() of every handler (econ_vendor's NOT AVAILABLE / NEED / component notices, postmaster's SENT TO THE POSTMASTER)
   lands in result["notices"] as {"step", "player", "nid", "title", "sub", "ttl_s"} - before the NT policy, as the Rust Session queues
   them (Session.notices).
2. Item references: a "req" step whose hex is "Y1:" + JSON {"msg": 405 | 903, "bucket": b, "pick": n, "fields": {...}} is a request
   for the n-th instanced item (slot order) of bucket b of the session's character / account as it is at that step. The payload is
   built here (worldserver's own codec) and returned in result["hex"] = {step index: hex}; the generator writes it into the stored
   scenario, so the Rust replays the same bytes.
3. "y12_catalog": no steps; the handler stack installed and the catalog dumped: result["catalog"] = {index: info} of every item the
   cosmo_roam catalog wrapper added (p3 true).

Run by y12_vectors.py inside py_ref_prod.sh (one process per scenario): python3 y12_ref.py - < scenario.json
"""
import json
import os
import sys
import types
import threading

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import py_ref  # noqa: E402  (sys.path + the fake clock)
from sre_server import worldserver as ws  # noqa: E402

NOTICES = []
HEX = {}
STEP = [0]


class Hub:
    policy = None

    def show(self, player, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default", cls=None):
        NOTICES.append({"step": STEP[0], "player": player, "nid": nid, "title": title, "sub": sub, "ttl_s": ttl_s,
                        "countdown_s": countdown_s, "cls": cls})
        return 1

    def __getattr__(self, name):        # anything else a handler calls on the hub: a no-op
        return lambda *a, **k: 0


sys.modules["xdr_notice_x360_state"] = types.SimpleNamespace(hub=Hub(), cfg=None, error=None, log=None, lock=threading.RLock(),
                                                             subs={}, policy_sig=None)


def _slots(eng, bucket):
    from sre_server import items
    cat = eng._catalog(eng._cfg(CFG[0]), lambda *a, **k: None)
    first, count, scope = cat.buckets[int(bucket)]
    slots = items.account_slots(eng.conn.account) if scope == 1 else items.state_of(eng.conn.character)["slots"]
    out = []
    for s in range(first, first + count):
        e = slots.get(s, slots.get(str(s)))
        if e and e[1]:
            out.append((s, int(e[0]), int(e[1])))
    return out


CFG = [{}]
_orig_on_request = ws.Engine.on_request
_STEP_OF = {}


def on_request(self, msg_id, payload, cfg, log):
    if payload[:3] == b"Y1:":
        spec = json.loads(payload[3:].decode())
        if "bucket_of" in spec:     # the bucket the catalog gives an item index
            spec["bucket"] = int(self._catalog(self._cfg(CFG[0]), lambda *a, **k: None).item(int(spec["bucket_of"]))["bucket"])
        found = [e for e in _slots(self, spec["bucket"]) if spec.get("index") is None or e[1] == int(spec["index"])]
        pick = int(spec.get("pick", 0))
        picked = found[pick] if pick < len(found) else (0, 1947, 0x4000000000001234)    # nothing there: a reference to no item
        c, _s, _w, msgs = ws.codec()
        f = {int(k, 0): v for k, v in (spec.get("fields") or {}).items()}
        if spec["msg"] == 405:
            value = {0: f.get(0, 27), 1: int(spec["bucket"]), 8: picked[2], 0x10: picked[1], 0x14: f.get(0x14, 1)}
        else:   # 903 sell
            value = {0: {0: 1, 8: picked[2], 0x10: 0}, 0x18: 1, 0x1C: f.get(0x1C, 13)}
        payload = c.encode_message(spec["msg"], msgs[spec["msg"]]["request"], value)
        HEX[STEP[0]] = payload.hex()
    return _orig_on_request(self, msg_id, payload, cfg, log)


ws.Engine.on_request = on_request


def run(scenario):
    CFG[0] = dict(scenario.get("cfg") or {})
    if scenario.get("y12_catalog"):
        py_ref.SINK[0] = lambda name, /, **fields: None
        py_ref.install_handlers(CFG[0])
        eng = ws.Engine(identity=None)
        cat = eng._catalog(eng._cfg(CFG[0]), lambda *a, **k: None)
        return {"catalog": {str(i): v for i, v in sorted(cat.items.items()) if isinstance(v, dict) and v.get("p3")}}
    # the step counter: py_ref.run assigns its log sink once per step, before the step runs
    STEP[0] = -1

    class Sink(list):
        def __setitem__(self, i, fn):
            STEP[0] += 1
            list.__setitem__(self, i, fn)
    py_ref.SINK = Sink(py_ref.SINK)
    # install_handlers sets SINK[0] once before the steps (the install notes): that is not a step
    if scenario.get("handlers"):
        STEP[0] = -2
    res = py_ref.run(scenario)
    res["notices"] = NOTICES
    res["hex"] = {str(k): v for k, v in HEX.items()}
    return res


if __name__ == "__main__":
    sc = json.load(sys.stdin if sys.argv[1:] in ([], ["-"]) else open(sys.argv[1]))
    json.dump(run(sc), sys.stdout, default=repr)
