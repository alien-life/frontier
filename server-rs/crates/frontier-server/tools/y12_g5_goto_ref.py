#!/usr/bin/env python3
"""Y12 parity (AUDIT_A1 G5: admin_x360 goto into the same instance = a forced transfer through the host control queue).
admin_x360 cmd_goto (same instance, another bubble, force) queues control.queue_host({"serial": "admin:<job>:transfer", "cmd": "transfer",
"args": [<target's bubble>], "player": <the admin's character id>}). This runs that exact command on the two-member shared instance
of destiny_re/server/tests/test_bubble_protocol.py (A account 21 / character 22, F 23 / 24, both in bubble 7) with the staging bubble
protocol (ah_bubble_protocol "bt2": ah_transfer_per_member, scope "instance"), the admin = F, and records which link took the command
and which members hold a transfer order afterwards (bubble handle, sync).
Writes tests/data/y12_g5_goto_ref.json; tests/y12_g5_goto_ref.rs sends the same command through frontier-server's
SocialFacts::queue_command(Host, "transfer") on a live HostService.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-server/tools/y12_g5_goto_ref.py"""
import json
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
SRV = os.path.join(ROOT, "destiny_re", "server")
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g5_goto_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, SRV)
sys.path.insert(0, os.path.join(SRV, "tests"))
os.chdir(SRV)

from sre_server import control  # noqa: E402
from test_bubble_authority import _log_sink  # noqa: E402
import test_bubble_protocol as tbp  # noqa: E402


class T(unittest.TestCase):
    def runTest(self):
        pass


def run(admin, bubble, per_member_cfg):
    s = tbp.Scene(T(), defaults=tbp._bap_defaults(), **per_member_cfg)
    try:
        s.enter("A", 7)
        s.enter("F", 7)
        s.flush("A"), s.flush("F")
        eng = {"A": s.A, "F": s.F}
        chars = {"A": 22, "F": 24}
        for e, c in ((s.A, 22), (s.F, 24)):
            if not e.character:
                e.character = {"id": c}
        mark = {w: len(s.logs[w]) for w in ("A", "F")}
        control.QUEUES["host"].clear()
        control.queue_host({"serial": "admin:j1:transfer", "cmd": "transfer", "args": [str(bubble)], "player": str(chars[admin]), "t": 0})
        took = None
        for _ in range(4):
            for who in ("A", "F"):
                n0 = len(s.logs[who])
                eng[who].on_tick(s.cfg, _log_sink(s.logs[who]))
                if any(n == "ah_command_route" for n, _kw in s.logs[who][n0:]) and took is None:
                    took = who
        cmd_lines = {w: [kw for n, kw in s.logs[w] if n == "ah_command_route"] for w in ("A", "F")}
        s.flush("A"), s.flush("F")
        seen = {}
        for w in ("A", "F"):
            last = None
            for n, kw in s.logs[w][mark[w]:]:
                if n == "ah_send" and kw.get("step") == "membership" and (kw.get("transfer_order") or {}).get("state", 0):
                    last = {"state": kw["transfer_order"]["state"], "bubble": kw["transfer_order"].get("bubble")}
            seen[w] = last
        orders = {w: (None if eng[w].transfer is None else {"bubble": eng[w].transfer["bubble"], "state": eng[w].transfer["state"]})
                  for w in ("A", "F")}
        return {"admin": admin, "bubble": bubble, "settings": per_member_cfg, "took": took, "orders": orders, "memberships": seen,
                "commands": json.loads(json.dumps(cmd_lines, default=str))}
    finally:
        s.close()


cases = [run("F", 8, {"ah_bubble_protocol": "bt2"}), run("A", 8, {"ah_bubble_protocol": "bt2"}), run("F", 8, {})]
json.dump({"cases": cases}, open(OUT, "w"), indent=1, sort_keys=True)
for c in cases:
    print(c["admin"], c["settings"], "took", c["took"], c["orders"], c["memberships"])
