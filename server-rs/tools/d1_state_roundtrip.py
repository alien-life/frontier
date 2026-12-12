#!/usr/bin/env python3
"""D1 (server-rs/notes/NOTES_D1.md, acceptance E): the Rust server's state files read back in the Python server.

    d1_state_roundtrip.py --orig <staging copy accounts> --py <Python run's accounts> --rs <Rust run's accounts> [--touched XUID ...]

Checks, each PASS / FAIL:
  1. the Python's own loader (sre_server/gamestate.Store.configure, destiny_re/play/stable/server) loads the Rust-written file: no load
     error, the main file (not .prev), every account;
  2. load -> to_json of the Rust file equals the Rust file itself (the Python keeps every field the Rust wrote: none lost or retyped);
  3. accounts no session touched are equal to the staging copy's (nothing dropped, reordered or rewritten);
  4. the touched accounts: Rust-written vs Python-written after the SAME recorded sessions, compared as the Python loads them; the paths
     that differ are listed (wall-clock fields such as created / t / ts / last_* are reported apart, as volatile).
Run under server-rs/tools/capped.sh. Prints a summary line and exits 1 on a FAIL.
"""
import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "destiny_re", "play", "stable", "server"))
from sre_server import gamestate  # noqa: E402

VOLATILE = {"created", "t", "ts", "time", "last_login", "last_seen", "last", "logins", "updated", "at", "wall", "seen"}


def load(path):
    st = gamestate.Store()
    info = st.configure(path)
    return st, info


def diff(a, b, path="", out=None):
    out = [] if out is None else out
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b), key=str):
            if k not in a:
                out.append((path + "/" + str(k), "only rust"))
            elif k not in b:
                out.append((path + "/" + str(k), "only python"))
            else:
                diff(a[k], b[k], path + "/" + str(k), out)
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append((path, "len %d vs %d" % (len(a), len(b))))
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, "%s[%d]" % (path, i), out)
    elif a != b or type(a) is not type(b):
        if isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool) and a == b:
            return out
        out.append((path, "%r vs %r" % (str(a)[:60], str(b)[:60])))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--orig", required=True)
    ap.add_argument("--py", required=True)
    ap.add_argument("--rs", required=True)
    ap.add_argument("--touched", nargs="*", default=[])
    a = ap.parse_args()
    fails = 0

    def res(ok, msg):
        nonlocal fails
        print(("PASS " if ok else "FAIL ") + msg)
        fails += 0 if ok else 1

    st_rs, info = load(a.rs)
    raw_rs = json.load(open(a.rs))
    res(info["load_error"] is None and info["source"] == "main" and info["accounts"] == len(raw_rs["accounts"]),
        "1. the Python loader reads the Rust file: %s" % {k: info[k] for k in ("accounts", "load_error", "load_warning", "source")})
    lost = []
    for item in raw_rs["accounts"]:
        acc = st_rs.peek(bytes.fromhex(item["platform_id"]))
        lost += [(item["platform_id"][:16],) + d for d in diff(item, json.loads(json.dumps(acc.to_json())))]
    res(not lost, "2. Python load -> save keeps every field of the Rust file (%d differences%s)" % (len(lost), "; " + repr(lost[:3]) if lost else ""))

    touched = {x.lower() for x in a.touched}
    st_o, _ = load(a.orig)
    st_py, info_py = load(a.py)
    same, changed = 0, []
    for acc in st_o.accounts():
        pid = acc.platform_id.hex()[:16]
        if pid in touched:
            continue
        r = st_rs.peek(acc.platform_id)
        d = diff(json.loads(json.dumps(acc.to_json())), json.loads(json.dumps(r.to_json()))) if r else [("", "missing")]
        same += not d
        if d:
            changed.append((pid, d[:3]))
    res(not changed, "3. accounts no session touched: %d equal to the staging copy%s" % (same, "; changed " + repr(changed[:2]) if changed else ""))
    order_o = [x.platform_id for x in st_o.accounts()]
    order_rs = [x.platform_id for x in st_rs.accounts()]
    res(order_rs[:len(order_o)] == order_o, "3b. account order kept (%d of the copy first, %d new)" % (len(order_o), len(order_rs) - len(order_o)))

    hard, vol = [], []
    for acc in st_py.accounts():
        r = st_rs.peek(acc.platform_id)
        if r is None:
            hard.append((acc.platform_id.hex()[:16], "", "only python"))
            continue
        for p, why in diff(json.loads(json.dumps(r.to_json())), json.loads(json.dumps(acc.to_json()))):
            leaf = p.rsplit("/", 1)[-1].split("[")[0]
            (vol if leaf in VOLATILE else hard).append((acc.platform_id.hex()[:16], p, why))
    for acc in st_rs.accounts():
        if st_py.peek(acc.platform_id) is None:
            hard.append((acc.platform_id.hex()[:16], "", "only rust"))
    print("4. Rust vs Python after the same sessions: %d differences, %d volatile (wall-clock)" % (len(hard), len(vol)))
    for h in hard[:40]:
        print("   DIFF", *h)
    for v in vol[:10]:
        print("   volatile", *v)
    print("summary: %d FAIL" % fails)
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
