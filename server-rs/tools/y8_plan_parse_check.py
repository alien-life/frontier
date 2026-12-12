#!/usr/bin/env python3
"""Y8: the lane plans' own log readers on a server.jsonl (a Rust one by default: the lines that
crates/frontier-features/tests/fired_by.rs writes with Y8_DUMP=<file> -- --test-threads=1).

Runs, unchanged, the code the plans use to read beats:
  * tools/xapi.Session.log_events / wait_log (every plan's p.beats() / p.wait_beat())
  * research/map/m5/earth_run.EarthProbe.collect_notes (beats_by_event_kind, the earth_run.json verdict)
  * research/map/m5/b/plan_common.Plan.beat's `(e.get("fired_by") or {}).get("event")` and the run_m5_* verdicts'
    `{n["beat"]: (n.get("fired_by") or {})}` -> `.get("event")`
and fails when a line's fired_by is not the Python's dict (a string there raises AttributeError, as the L1b plans did).

    python3 server-rs/tools/y8_plan_parse_check.py <server.jsonl> [--expect beat=event ...]
"""
import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.normpath(os.path.join(HERE, "..", ".."))
sys.path[:0] = [os.path.join(XD, "tools"), os.path.join(XD, "research", "map", "m5")]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("log")
    ap.add_argument("--expect", action="append", default=[], help="beat=event")
    a = ap.parse_args()
    import xapi
    s = xapi.Session({"run_dir": os.path.dirname(a.log), "run_id": "y8", "server_log": a.log}, clock=lambda: 0.0, sleep=lambda _s: None)
    beats = s.log_events("ah_beat")
    problems = []
    if not beats:
        problems.append("no ah_beat line")
    # plan_common.Plan.beat / plan_markers / plan_lair: the event of the wait_beat line
    for e in beats:
        w = s.wait_log("ah_beat", pred=lambda x, b=e["beat"]: x.get("beat") == b, timeout=0.0)
        try:
            ev = (w.get("fired_by") or {}).get("event")
        except AttributeError as exc:
            problems.append(f"{e['beat']}: fired_by {w.get('fired_by')!r}: {exc}")
            continue
        if not ev:
            problems.append(f"{e['beat']}: fired_by has no event: {w.get('fired_by')!r}")
    # run_m5_*: {beat: fired_by dict}
    try:
        fired_by = {n["beat"]: (n.get("fired_by") or {}) for n in beats}
        events = {b: fb.get("event") for b, fb in fired_by.items()}
    except AttributeError as exc:
        problems.append(f"run_m5 fired_by map: {exc}")
        events = {}
    for x in a.expect:
        b, want = x.split("=", 1)
        if events.get(b) != want:
            problems.append(f"{b}: event {events.get(b)!r}, want {want!r}")
    # earth_run.collect_notes: the verdict's kinds
    try:
        import earth_run

        class _Fake:
            doc = {}
        f = _Fake()
        f.s = s
        notes = earth_run.EarthProbe.collect_notes(f)
        kinds = notes.get("beats_by_event_kind", {})
        bad = [k for k in kinds if k.startswith("<") or " " in k]
        if bad:
            problems.append(f"earth_run kinds not events: {bad}")
    except ImportError as exc:
        kinds = {"(earth_run not importable)": str(exc)}
    # ah_transfer_order: fired_by is a dict too
    for e in s.log_events("ah_transfer_order"):
        if not isinstance(e.get("fired_by"), dict):
            problems.append(f"ah_transfer_order fired_by {e.get('fired_by')!r}")
    print(json.dumps({"beats": len(beats), "events": events, "earth_run_kinds": kinds, "problems": problems}, indent=1))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
