#!/usr/bin/env python3
"""Reference run of XeniaDestiny/server/handlers/peer_watch_x360.py `observe` (X4, NOTES_X4 X4-7): a five-member instance whose consoles
report lag switches (kind 44), link quality (kind 45) and transfer records (kind 21) over a scripted clock -> the `peer_watch` lines
(start / status / end / after). Writes tests/data/peer_ref.json; tests/peer_ref.rs replays the observations.
Run: server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-social/tools/peer_ref.py"""
import importlib.util
import json
import os
import sys
from types import SimpleNamespace

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
spec = importlib.util.spec_from_file_location("peer_watch_ref", os.path.join(XD, "server", "handlers", "peer_watch_x360.py"))
pw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pw)

MEMBERS = [{"i": i, "player": ("0009000000C3000%d" % i) if i != 4 else None, "machine": "02000000000000%02x" % i, "bubble": 56} for i in range(5)]
OBS = []
t = 1000.0
for i in range(5):
    OBS.append({"t": t, "m": i, "kind": 45, "q": [40.0 + i * 10.5, 90.0, 5.0]})
t += 1
OBS.append({"t": t, "m": 0, "kind": 21, "x": [48, 56, 2, 7]})
OBS.append({"t": t, "m": 1, "kind": 21, "x": [48, 56, 3, 7]})
for k in range(8):
    t += 1.5
    OBS.append({"t": t, "m": k % 4, "kind": 44, "named": [MEMBERS[(k + 1) % 5]["machine"], MEMBERS[(k + 2) % 5]["machine"]]})
for k in range(30):
    t += 1.0
    OBS.append({"t": t, "m": 2, "kind": 44 if k < 10 else 0, "named": [MEMBERS[0]["machine"]]})
OBS.append({"t": t + 0.5, "m": 1, "kind": 21, "x": [48, 56, 3, 7]})
OBS.append({"t": t + 1.0, "m": 0, "kind": 21, "x": [48, 56, 4, 8]})
t += 2
for k in range(25):
    t += 1.0
    OBS.append({"t": t, "m": 3, "kind": 0})
OBS.append({"t": t + 1, "m": 1, "kind": 21, "x": [48, 56, 4, 9]})
for k in range(70):
    t += 1.0
    OBS.append({"t": t, "m": 4, "kind": 0})


def main():
    cfg = dict(pw.DEFAULTS)
    lines = []
    log = lambda note, **f: lines.append(json.loads(json.dumps(f)))  # noqa: E731
    inst = SimpleNamespace(host_id=0x030056EC760C0887, members=[])
    engines = []
    for m in MEMBERS:
        e = SimpleNamespace(instance=inst, machine=bytes.fromhex(m["machine"]), member_index=m["i"], inst_bubble=m["bubble"], client_data={},
                            player=m["player"])
        engines.append(e)
    inst.members = engines
    inst.live = lambda: [e for e in engines]
    pw._player = lambda e: e.player
    out = []
    for o in OBS:
        lines[:] = []
        e = engines[o["m"]]
        value = None
        if o["kind"] == 44:
            value = {0: {4: [{0: {i: b for i, b in enumerate(bytes.fromhex(n))}} for n in o["named"]]}}
        elif o["kind"] == 45:
            value = {0: {0x18: {0: o["q"][0], 4: o["q"][1], 8: o["q"][2]}}}
        elif o["kind"] == 21:
            d, s, sub, seq = o["x"]
            e.client_data = {0xB8: {0xA0: {0: d}, 0: {0: s}, 0x142: sub, 0x140: seq}}
        pw.observe(e, o["kind"], value, cfg, log, now=o["t"])
        out.append(list(lines))
    path = os.path.join(HERE, "..", "tests", "data", "peer_ref.json")
    with open(path, "w") as f:
        json.dump({"about": "peer_watch_x360.observe reference (frontier-social tools/peer_ref.py)", "host_id": inst.host_id, "members": MEMBERS,
                   "obs": OBS, "lines": out}, f, indent=1, sort_keys=True)
    print("peer_ref: %d observations, %d lines -> %s" % (len(OBS), sum(len(x) for x in out), os.path.relpath(path)))


if __name__ == "__main__":
    main()
