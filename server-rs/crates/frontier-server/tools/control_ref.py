"""Reference run of destiny_re/server/sre_server/control.py (parse / poll / _now loot + status / queues / _expire / finish / status) for
frontier-server's sandbox_control (X7). A temp control directory, the clock the script's; writes the results.jsonl entries and the status
documents the Python produced to tests/data/control_ref.json.

    XeniaDestiny/server-rs/tools/capped.sh /tmp/uc_venv/bin/python server-rs/crates/frontier-server/tools/control_ref.py
"""
import json
import os
import sys
import tempfile
import types

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "../../../../.."))
sys.path.insert(0, os.path.join(ROOT, "destiny_re/server"))
from sre_server import control  # noqa: E402

clock = [1000.0]
control.time = types.SimpleNamespace(time=lambda: clock[0], monotonic=lambda: clock[0], sleep=lambda s: None)
d = tempfile.mkdtemp(prefix="control_ref_")
cfg = {"sandbox_control_dir": d, "sandbox_command_timeout": 30, "ws_loot_squads": {"11111111/1/1": {"kill": "base"}}}
logs = []
log = lambda note, **f: logs.append(dict(f, note=note))  # noqa: E731
STEPS = [
    ("before", ['{"serial": "old", "cmd": "status", "args": []}']),
    ("first_look", []),
    ("lines", [
        '{"serial": "s1", "t": 1.0, "cmd": "status", "args": []}',
        '{"serial": "s2", "cmd": "loot", "args": ["7ae7a451/1/4", "squad_kill"]}',
        '{"serial": "s3", "cmd": "loot", "args": ["fallen", "kind_table"]}',
        '{"serial": "s4", "cmd": "loot", "args": ["zz/1/4", "t"]}',
        '{"serial": "s5", "cmd": "loot", "args": ["one"]}',
        '{"serial": "s6", "cmd": "dance", "args": []}',
        '{"serial": "s7", "cmd": "time", "args": "0.5"}',
        'garbage',
        '[1, 2]',
        '{"serial": "s8", "cmd": "time", "args": [0.5], "player": "Guardian"}',
        '{"serial": "s9", "cmd": "level", "args": [5], "player": 1234}',
        '{"serial": "s10", "cmd": "status"}',
    ]),
    ("expire", []),
]
out = {"results": [], "status": []}
fname = os.path.join(d, "commands.jsonl")
for step, lines in STEPS:
    if lines:
        with open(fname, "a") as f:
            for l in lines:
                f.write(l + "\n")
    if step == "before":
        continue
    if step == "expire":
        clock[0] += 31
    control.poll(cfg, log)
    clock[0] += 1
    with open(os.path.join(d, "status.json")) if os.path.exists(os.path.join(d, "status.json")) else open(os.devnull) as f:
        txt = f.read()
    out["status"].append({"step": step, "status": json.loads(txt) if txt else None})
with open(os.path.join(d, "results.jsonl")) as f:
    out["results_raw"] = f.read().splitlines()
out["overrides"] = control.loot_overrides(cfg)
OUT = os.path.join(HERE, "../tests/data/control_ref.json")
with open(OUT, "w") as f:
    json.dump(out, f, indent=1, sort_keys=True)
print(len(out["results_raw"]), "results ->", os.path.normpath(OUT))
for r in out["results_raw"]:
    print(r[:200])
