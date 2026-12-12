#!/usr/bin/env python3
"""walk_report.py <run-dir>  (World agent, 2026-10-04)
Timeline of a patrol walk from the run's server log: transfers, arrivals, snapshots (bubble, regrant, squads with a body),
placement / form / repeat beats (squads drawn), on-leave clears, the entity-slot handshake (client 32 / 25 / 26 with the
bits given up per instance, host 23 / 24; F644) and the client's leave (14);
then the squad reads walk_bubbles.sh saved (dumps/squads_w*.json: placed / alive per read)."""
import glob
import json
import os
import re
import sys

R = sys.argv[1].rstrip("/")
J = os.path.join(R, "server", "server.jsonl")
t0 = None
rows = []
leaves = 0
given = [0]                  # entity bits the client gave up (kind 32 + kind 25 masks) since the instance began (F644)
counts = {14: 0, 19: 0, 20: 0, 23: 0, 24: 0, 25: 0, 26: 0, 32: 0, "entity_indices": 0, "abdicate_release": 0}
for line in open(J, encoding="utf-8", errors="replace"):
    try:
        d = json.loads(line)
    except ValueError:
        continue
    note, ts = d.get("note"), d.get("ts", 0)
    if t0 is None and note in ("ah_send", "ah_transfer", "sandbox_command"):
        t0 = ts
    t = "%7.1f" % (ts - (t0 or ts))
    if note == "sandbox_command":
        rows.append(f"{t} command {d.get('cmd')} {' '.join(map(str, d.get('args') or []))}")
    elif note == "ah_transfer" and d.get("state") == 0:
        rows.append(f"{t} arrival (bubble code {d.get('bubble')})")
    elif note == "ah_send" and d.get("step") == "snapshot" and (d.get("size") or 0) > 1000:
        sq = [w for w in d.get("with_body") or [] if w.get("auth") == "8080071E"]
        rows.append(f"{t} snapshot bubble {d.get('bubble')} regrant={d.get('regrant')} authority={d.get('authority')} "
                    f"squads with body {len(sq)}")
    elif note == "ah_beat":
        fired = d.get("fired_by") or {}
        sq = [w for w in d.get("with_body") or [] if w.get("auth") == "8080071E"]
        why = str(fired.get("event")) + (" %s" % fired.get("repeat") if fired.get("event") == "repeat" else "")
        extra = "" if d.get("sent", True) else " NOT SENT: " + str(d.get("reason") or d.get("hint") or "")[:120]
        rows.append(f"{t} beat {d.get('beat')} ({why}) rows {d.get('rows')} squads {len(sq)}{extra}")
    elif note == "ah_on_leave":
        rows.append(f"{t} on_leave bubble {d.get('bubble')} cleared {d.get('cleared')} now in {d.get('now_in')}"
                    + (f" cap {d.get('cap')}" if d.get("cap") else ""))
    elif note == "ah_client" and d.get("kind") in (14, 25, 26, 32):
        b = bytes.fromhex(d.get("body_hex") or "")
        k = d.get("kind")
        n = sum(bin(x).count("1") for x in (b[1:] if k == 32 else b[1:-1] if k == 25 else b[1:]))
        given[0] += n if k in (25, 32) else 0
        extra = f" bubble {b[0]}" if k == 32 and b else ""
        rows.append(f"{t} client {d.get('kind_name')}" + ("" if k == 14 else f"{extra} bits {n} (given up this instance: {given[0]})"))
        leaves += k == 14
        counts[k] += 1
    elif note == "ah_send" and d.get("kind") in (23, 24):
        rows.append(f"{t} host {d.get('kind_name')}")
        counts[d.get("kind")] += 1
    elif note == "ah_client" and d.get("kind") in (19, 20):
        rows.append(f"{t} client {d.get('kind_name')} ({len(bytes.fromhex(d.get('body_hex') or ''))} bytes)")
        counts[d.get("kind")] += 1
    elif note == "ah_send" and d.get("step") in ("entity_indices", "abdicate_release", "abdicate_regrant"):
        rows.append(f"{t} host {d.get('step')} {d.get('slots') or d.get('granted') or d.get('bubble') or ''}")
        counts[d.get("step")] = counts.get(d.get("step"), 0) + 1
    elif note == "ah_send" and d.get("step") == "entity_slots":
        rows.append(f"{t} host entity_slots_allocated ({d.get('slots')}): new instance")
        given[0] = 0
print("\n".join(rows))
print("client leaves (kind 14): %d" % leaves)
print("entity-slot handshake: client 32 abdicate %d, 25 abandon %d, 26 request_purge %d; host 23 claim %d, 24 purge %d, "
      "abdicate release %d; client 19 allocate %d / 20 free %d; host index grants %d"
      % (counts[32], counts[25], counts[26], counts[23], counts[24], counts["abdicate_release"], counts[19], counts[20],
         counts["entity_indices"]))
print("squad reads:")
for f in sorted(glob.glob(os.path.join(R, "dumps", "squads_w*.json")), key=os.path.getmtime):
    try:
        s = json.load(open(f))
    except ValueError:
        print("  %s: unreadable" % os.path.basename(f))
        continue
    gens = sorted({q.get("generation") for q in s.get("squads") or [] if q.get("alive")})
    print("  %s: %s, generations of live squads %s" % (re.sub(r"^squads_|\.json$", "", os.path.basename(f)), s.get("summary"), gens))
