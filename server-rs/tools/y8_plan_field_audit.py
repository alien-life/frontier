#!/usr/bin/env python3
"""Y8: which server.jsonl (note, field) pairs the lane plans / verdict scripts read, and whether the Rust lines carry them with
the Python's type. Heuristic pairing: a file that names a note (a string literal equal to a note seen in the logs) and reads a
key (`.get("k")` / `["k"]`) that the note carries in the Python logs reads that pair.

    server-rs/tools/capped.sh python3 server-rs/tools/y8_plan_field_audit.py [--py N] [--rust N] [--md]

Logs: Rust = runs/*/server/server.jsonl with server/rust_bin.txt (newest --rust N); Python = the newest --py N other lane logs.
Only ah_* / instance* / m4_* / sandbox* / loot* / vault* / cosmo* / ws_* / ... lines are read (every note; big files are capped).
"""
import argparse
import glob
import json
import os
import re
import sys

XD = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
PLAN_GLOBS = ["research/**/plan*.py", "research/**/earth_run*.py", "research/**/hell*_run.py", "research/**/run_beacon_ft*.py",
              "research/**/fireteam_run*.py", "tools/xe2e.py", "tools/mp360/coop_x360.py", "research/pvp/cq2/cq2_lanes.py",
              "tools/xbugtrace.py", "research/**/report_run.py", "research/**/*verdict*.py", "server-rs/tools/lanes/*.py"]
MAX_BYTES = 40 << 20


def tname(v):
    return {dict: "dict", list: "list", str: "str", bool: "bool", int: "int", float: "float", type(None): "null"}[type(v)]


def scan(paths):
    """-> {note: {"n": lines, "fields": {k: {type: count}}}}"""
    out = {}
    for p in paths:
        try:
            with open(p, "rb") as f:
                data = f.read(MAX_BYTES)
        except OSError:
            continue
        for line in data.split(b"\n"):
            if b'"note"' not in line:
                continue
            try:
                e = json.loads(line)
            except ValueError:
                continue
            n = e.get("note")
            if not isinstance(n, str):
                continue
            rec = out.setdefault(n, {"n": 0, "fields": {}})
            rec["n"] += 1
            for k, v in e.items():
                ty = rec["fields"].setdefault(k, {})
                ty[tname(v)] = ty.get(tname(v), 0) + 1
    return out


def logs(n_py, n_rust):
    runs = sorted(glob.glob(os.path.join(XD, "runs", "*", "server", "server.jsonl")), key=os.path.getmtime, reverse=True)
    rust, py = [], []
    for p in runs:
        is_rust = os.path.exists(os.path.join(os.path.dirname(p), "rust_bin.txt"))
        (rust if is_rust else py).append(p)
    return py[:n_py], rust[:n_rust]


LIT = re.compile(r"""["']([A-Za-z_][A-Za-z0-9_]{2,60})["']""")
KEY = re.compile(r"""(?:\.get\(\s*|\[\s*)["']([A-Za-z_][A-Za-z0-9_]{0,60})["']""")


def plan_reads(notes):
    files = set()
    for g in PLAN_GLOBS:
        files.update(p for p in glob.glob(os.path.join(XD, g), recursive=True) if "/runs/" not in p and "worktrees" not in p)
    reads = {}
    for p in sorted(files):
        try:
            src = open(p, encoding="utf-8", errors="replace").read()
        except OSError:
            continue
        named = {m for m in LIT.findall(src) if m in notes}
        keys = set(KEY.findall(src))
        for n in named:
            for k in keys:
                if k in notes[n]["fields"] and k not in ("note", "event", "ts", "conn", "seq", "wall_us"):
                    reads.setdefault((n, k), set()).add(os.path.relpath(p, XD))
    return reads


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--py", type=int, default=30)
    ap.add_argument("--rust", type=int, default=25)
    ap.add_argument("--md", action="store_true")
    a = ap.parse_args()
    py_logs, rust_logs = logs(a.py, a.rust)
    py, rs = scan(py_logs), scan(rust_logs)
    reads = plan_reads(py)
    rows = []
    for (n, k), files in sorted(reads.items()):
        pt = py[n]["fields"][k]
        rt = rs.get(n, {}).get("fields", {}).get(k, {})
        rnote = rs.get(n, {}).get("n", 0)
        pmain = {t for t in pt if t != "null"}
        rmain = {t for t in rt if t != "null"}
        if rnote == 0:
            state = "no Rust line"
        elif not rt:
            state = "MISSING in Rust"
        elif rmain and pmain and not (rmain <= pmain | {"int", "float"} if pmain & {"int", "float"} else rmain <= pmain):
            state = "TYPE DIFF"
        else:
            state = "equal"
        rows.append(dict(note=n, key=k, files=sorted(files), py=pt, rust=rt, py_lines=py[n]["n"], rust_lines=rnote, state=state))
    if a.md:
        print("| note | key | Python types | Rust types | state | read by |")
        print("|---|---|---|---|---|---|")
        for r in rows:
            if r["state"] == "equal" and "--all" not in sys.argv:
                continue
            print("| %s | %s | %s | %s | %s | %s |" % (r["note"], r["key"], r["py"], r["rust"] or "-", r["state"],
                                                     ", ".join(os.path.basename(f) for f in r["files"][:4]) + (" ..." if len(r["files"]) > 4 else "")))
    else:
        print(json.dumps({"py_logs": len(py_logs), "rust_logs": len(rust_logs), "rows": rows}, indent=1))
    counts = {}
    for r in rows:
        counts[r["state"]] = counts.get(r["state"], 0) + 1
    sys.stderr.write("%s\n" % counts)


if __name__ == "__main__":
    main()
