#!/usr/bin/env python3
"""Recorded activity-host sessions for frontier-host's differential (tests/differential.rs).

Streams pulled server logs (XeniaDestiny/server/state/aws_pull/*/server/server*.jsonl*, never loaded whole) and writes one JSON line
per activity instance: every host link that joined it (the link's 0x06 rebuilt from its ah_request's options / stream hex, its 0x08
bodies from ah_client body_hex, its close from tcp_close, in log order with their times) and what the Python sent each link
(ah_send: step, kind, body_hex, generation, rows, promote, authority, push_id). Links are keyed per server start (conn ids start
over at a restart: a seq drop or a `start` event).

    capped.sh /tmp/uc_venv/bin/python tools/extract_sessions.py OUT.jsonl.gz LOG [LOG ...] [--max N]

The output is real players' traffic: it goes under server-rs/corpus/ (git-ignored), never into the repo.
"""
import gzip
import json
import sys

KEEP_SEND = ("step", "kind", "push_id", "session_id", "member_index", "body_hex", "generation", "rows", "promote", "authority",
             "epoch", "activity_time", "bubble", "reason", "delta", "sent", "transfer_order")


def lines(path):
    op = gzip.open if path.endswith(".gz") else open
    with op(path, "rt", errors="replace") as fh:
        try:
            for line in fh:
                yield line
        except (EOFError, OSError) as exc:
            print("%s: %s" % (path, exc), file=sys.stderr)


created = set()       # (seg, host id) of instances whose creation is in the log (the whole life is recorded)


def scan(logs, want=None):
    """one pass over the logs; want = None: only the instance membership (small); else the set of (seg, conn) to collect"""
    link_host, links = {}, {}
    seg, last_seq = 0, -1
    created.clear()
    for path in logs:
        for line in lines(path):
            if '"conn"' not in line and '"event":"start"' not in line and '"event": "start"' not in line:
                continue
            if want is None and '"ah_instance"' not in line and '"start"' not in line:
                continue
            try:
                d = json.loads(line)
            except ValueError:
                continue
            seq = d.get("seq")
            if d.get("event") == "start" or (isinstance(seq, int) and seq < last_seq - 10000):
                seg += 1
            if isinstance(seq, int):
                last_seq = seq
            conn = d.get("conn")
            if conn is None:
                continue
            key = (seg, conn)
            note, ts = d.get("note"), d.get("ts")
            if note == "ah_instance" and d.get("host_id") and d.get("change") in ("created", "member", "joining"):
                link_host[key] = d["host_id"].lower()
                if d.get("change") == "created":
                    created.add((seg, d["host_id"].lower()))
            if want is None or key not in want:
                continue
            if d.get("event") == "tcp_close":
                if key in links:
                    links[key]["events"].append({"t": ts, "type": "close"})
                continue
            if note is None or not note.startswith("ah_"):
                continue
            rec = links.setdefault(key, {"events": [], "sends": [], "conn": "%d:%s" % key})
            if note == "ah_request" and "stream_hex" in d:
                rec["events"].append({"t": ts, "type": "mgr", "id": d.get("id"), "options_hex": d.get("options_hex") or "",
                                      "stream_hex": d.get("stream_hex") or "", "trailer": d.get("trailer") or 0})
            elif note == "ah_client" and "kind" in d and "body_hex" in d:
                body = d["body_hex"]
                rec["events"].append({"t": ts, "type": "c2h", "id": d.get("id"), "kind": d["kind"], "word": d.get("word"),
                                      "body_hex": body.rstrip("."), "cut": body.endswith("..."), "transfer": d.get("transfer"),
                                      "value": d.get("value") if d["kind"] in (17, 36) else None})
            elif note == "ah_send":
                rec["sends"].append(dict({k: d[k] for k in KEEP_SEND if k in d}, t=ts))
    return link_host, links


def main2(argv):
    """two passes: the instances first (small), then only the links of the chosen sessions (bounded memory on big logs)"""
    out_path, logs, cap, most = argv[0], [], 20, 6
    it = iter(argv[1:])
    for a in it:
        if a == "--max":
            cap = int(next(it))
        elif a == "--most-links":
            most = int(next(it))
        else:
            logs.append(a)
    link_host, _ = scan(logs)
    by = {}
    for key, h in link_host.items():
        by.setdefault((key[0], h), []).append(key)
    chosen = sorted(by.items(), key=lambda kv: (-(len(kv[1]) if len(kv[1]) <= most else 0), kv[0]))[:cap]
    want = {k for _s, keys in chosen for k in keys}
    _, links = scan(logs, want)
    n = 0
    with gzip.open(out_path, "wt") as out:
        for (seg, h), keys in chosen:
            s = {"host_id": h, "created_in_log": (seg, h) in created, "links": [links[k] for k in keys if k in links]}
            if not any(e["type"] == "c2h" and e["kind"] == 3 for l in s["links"] for e in l["events"]):
                continue
            out.write(json.dumps(s) + "\n")
            n += 1
    print("sessions written: %d (instances seen %d)" % (n, len(by)), file=sys.stderr)


def main(argv):
    out_path, logs, cap = argv[0], [], 50
    it = iter(argv[1:])
    for a in it:
        if a == "--max":
            cap = int(next(it))
        else:
            logs.append(a)
    sessions = {}          # (seg, host id) -> session
    link_host = {}         # (seg, conn) -> host id
    links = {}             # (seg, conn) -> {"events": [...], "sends": [...]}
    seg, last_seq = 0, -1
    for path in logs:
        for line in lines(path):
            if '"conn"' not in line and '"event":"start"' not in line and '"event": "start"' not in line:
                continue
            try:
                d = json.loads(line)
            except ValueError:
                continue
            seq = d.get("seq")
            if d.get("event") == "start" or (isinstance(seq, int) and seq < last_seq - 10000):
                seg += 1
            if isinstance(seq, int):
                last_seq = seq
            conn = d.get("conn")
            if conn is None:
                continue
            key = (seg, conn)
            note, ts = d.get("note"), d.get("ts")
            if d.get("event") == "tcp_close":
                if key in links:
                    links[key]["events"].append({"t": ts, "type": "close"})
                continue
            if note is None or not note.startswith("ah_"):
                continue
            rec = links.setdefault(key, {"events": [], "sends": [], "conn": "%d:%s" % key})
            if note == "ah_request" and "stream_hex" in d:
                rec["events"].append({"t": ts, "type": "mgr", "id": d.get("id"), "options_hex": d.get("options_hex") or "",
                                      "stream_hex": d.get("stream_hex") or "", "trailer": d.get("trailer") or 0})
            elif note == "ah_client" and "kind" in d and "body_hex" in d:
                body = d["body_hex"]
                rec["events"].append({"t": ts, "type": "c2h", "id": d.get("id"), "kind": d["kind"], "word": d.get("word"),
                                      "body_hex": body.rstrip("."), "cut": body.endswith("..."), "transfer": d.get("transfer"),
                                      "value": d.get("value") if d["kind"] in (17, 36) else None})
            elif note == "ah_send":
                rec["sends"].append(dict({k: d[k] for k in KEEP_SEND if k in d}, t=ts))
            elif note == "ah_join" and d.get("host_id_in_request"):
                rec["join"] = {"account_id": d.get("account_id"), "machine": d.get("machine")}
            elif note == "ah_instance" and d.get("host_id") and d.get("change") in ("created", "member", "joining"):
                link_host[key] = d["host_id"].lower()
    for key, rec in links.items():
        h = link_host.get(key)
        if h is None:
            continue
        s = sessions.setdefault((key[0], h), {"host_id": h, "links": []})
        s["links"].append(rec)
    n = 0
    with gzip.open(out_path, "wt") as out:
        for (_seg, _h), s in sorted(sessions.items(), key=lambda kv: -len(kv[1]["links"])):
            if not any(e["type"] == "c2h" and e["kind"] == 3 for l in s["links"] for e in l["events"]):
                continue
            out.write(json.dumps(s) + "\n")
            n += 1
            if n >= cap:
                break
    print("sessions written: %d (links seen %d)" % (n, len(links)), file=sys.stderr)


if __name__ == "__main__":
    main2(sys.argv[1:])
