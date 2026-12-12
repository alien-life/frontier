#!/usr/bin/env python3
"""Y12 parity (AUDIT_A1 G5: fr5_crucible_x360 balance, the ratings an instance balances with). In the Python every member's team is
set by `_team_map` with `_ratings(bal).get(cid)`; Ratings.load re-reads the file whenever its (mtime, size) changed, so a member gets
the file's NEWEST rating at the moment it joins, whichever instance wrote it. This records, with the handler's own Ratings / hexid /
assign_members on a temp ratings file:
 1. instance 1 is up; A joins (the file as it stood: A 1100, B 900);
 2. another instance's match end rewrites the file (its own Ratings object: Ratings.update for B vs D, B wins);
 3. B joins instance 1 -> the rating B is balanced with, and the teams;
 4. a new instance: B joins -> its rating.
Writes tests/data/y12_g5_ratings_ref.json; tests/y12_g5_ratings_ref.rs replays the steps on a live HostService (content_features with
the process's RatingsBook, frontier-server ratings.rs's apply for step 2) and reads the instance's "team" lines.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g5_ratings_ref.py"""
import importlib.util
import json
import os
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g5_ratings_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(os.path.dirname(XD), "destiny_re", "server"))
spec = importlib.util.spec_from_file_location("xdr_y12_fr5", os.path.join(XD, "server", "handlers", "fr5_crucible_x360.py"))
fr5 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fr5)

# the console characters of frontier-host's tests/common Console: account * 10 + 1
A, B, D = 211, 231, 251
tmp = tempfile.mkdtemp(prefix="y12rat")
path = os.path.join(tmp, "crucible_ratings.json")
fr5._write_json(path, {fr5.hexid(A): 1100.0, fr5.hexid(B): 900.0})
start = json.load(open(path))

inst1 = fr5.Ratings(path)               # the process's object (one per path in the Python: STATE["ratings"][path])
steps = []
tm = {"teams": {}, "rating": {}}


def join(r, tm, member, cid):
    rating = r.get(cid)
    assigned = {m: (t, tm["rating"][m]) for m, t in tm["teams"].items()}
    tm["rating"][member] = rating
    tm["teams"].update(fr5.assign_members(assigned, [(member, rating)], 2))
    return {"member": member, "character": fr5.hexid(cid), "rating": round(rating, 1), "team": tm["teams"][member]}


steps.append({"op": "join", "instance": 1, **join(inst1, tm, 0, A)})
time.sleep(0.02)                         # (a later mtime for the rewrite)
other = fr5.Ratings(path)
changed = other.update({0: [B], 1: [D]}, {0: 10, 1: 3})
after = json.load(open(path))
steps.append({"op": "other_match", "changed": {k: [round(a, 2), round(b, 2)] for k, (a, b) in changed.items()}, "file": after,
              "event": {"path": path, "ratings": after, "changed": sorted(changed)}})
steps.append({"op": "join", "instance": 1, **join(inst1, tm, 1, B)})
tm2 = {"teams": {}, "rating": {}}
steps.append({"op": "join", "instance": 2, **join(inst1, tm2, 0, B)})
json.dump({"path": path, "start": start, "steps": steps}, open(OUT, "w"), indent=1, sort_keys=True)
for s in steps:
    print(s)
