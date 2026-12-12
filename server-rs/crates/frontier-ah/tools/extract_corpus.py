#!/usr/bin/env python3
"""extract_corpus.py - the activity-host parity corpus for frontier-ah (W3, server-rs/ARCHITECTURE.md section 4).

Streams the pulled server logs (XeniaDestiny/server/state/aws_pull/*/server/server*.jsonl*, plain or .gz) and writes, into
server-rs/corpus/ah/ (git-ignored: real players' traffic):

  client.jsonl.gz   one line per distinct (kind, body) the clients sent (ah_client lines):
                    {"k": kind, "b": body hex (FULL: a body the ah_client line cut is taken from the frame's bap_message),
                     "n": times seen, "v": the Python's decoded value (worldserver._json form) when logged,
                     "vo": true when the value was omitted (too long), "u": the Python's error when it could not decode,
                     "s": kind 6: the Python's decode_sense_update result (when logged)}
  send.jsonl.gz     one line per distinct (kind, step, body) the server sent (ah_send lines):
                    {"k", "st": step, "b": body hex (the first 512 bytes when "t"), "t": true when the log cut it,
                     "n", "f": the logged builder inputs (every field but the envelope / hint ones)}
  ctx.jsonl.gz      per membership (kind 11) send of a link whose instance had ONE member: the client's own join_request
                    body and the link's kind 21 bodies up to that point (all of them: activityhost keeps client_data per link) (the identity and the relayed record of the body),
                    {"b": body prefix, "f": fields, "join": hex, "k21": [hex, ...]}; and per link its kind 21 stream
                    with the Python's merged transfer record after each one: {"stream": [[hex, transfer], ...]}
  slots.json.gz     {"BUNDLE/type/index": [auth handle or null, sense handle or null]} from every sensor dump in the repo
                    (what decode_sense_update's sense_of needs; the rows of kind 5 by their Auth definition)

Duplicates (the same log pulled several times, rotated copies) collapse by content (one 8-byte digest per distinct
record, at most --max-per-kind per kind); records are written as they are found (streamed). Lines of a world that logs no
bodies (body_hex empty, size > 0) are counted (hex_off) and skipped. Run with any Python 3:
    python3 crates/frontier-ah/tools/extract_corpus.py [--max-per-kind N]
"""
import argparse
import glob
import gzip
import hashlib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
RS = os.path.normpath(os.path.join(HERE, "..", "..", ".."))            # server-rs/
XD = os.path.dirname(RS)                                                # XeniaDestiny/
REPO = os.path.dirname(XD)
PULL = os.path.join(XD, "server", "state", "aws_pull")
OUT = os.path.join(RS, "corpus", "ah")

ENVELOPE = {"ts", "wall_us", "seq", "event", "conn", "note", "kind", "kind_name", "bap", "push_id", "session_id", "size",
            "body_size", "basis", "hint", "body_hex", "step", "content_guess", "id", "count"}


def files():
    seen = set()
    out = []
    for path in sorted(glob.glob(os.path.join(PULL, "*", "server", "server*.jsonl*"))):
        st = os.stat(path)
        with open(path, "rb") as fh:
            head = hashlib.sha1(fh.read(1 << 20)).hexdigest()
        key = (st.st_size, head)
        if key in seen:              # an identical copy (rotated file pulled again)
            continue
        seen.add(key)
        out.append(path)
    return out


def lines(path):
    op = gzip.open if path.endswith(".gz") else open
    with op(path, "rt", errors="replace") as fh:
        try:
            for line in fh:
                yield line
        except (EOFError, OSError) as exc:        # a .gz pulled while it was written: what is there counts
            print("  %s: %s" % (os.path.relpath(path, PULL), exc), file=sys.stderr)


def slot_table():
    table, clash = {}, 0
    roots = [os.path.join(REPO, "destiny_re", "play"), os.path.join(XD, "server")]
    for root in roots:
        for path in glob.glob(os.path.join(root, "**", "sensors_b*.json"), recursive=True):
            try:
                doc = json.load(open(path))
            except (OSError, ValueError):
                continue
            for s in doc.get("slots") or []:
                try:
                    key = "%s/%d/%d" % (s["bundle"].upper(), s["type"], s["index"])
                except (KeyError, AttributeError, TypeError):
                    continue
                val = [s.get("auth"), s.get("sense")]
                if key in table and table[key] != val:
                    clash += 1
                    continue
                table[key] = val
    return table, clash


def digest(*parts):
    return hashlib.blake2b("\0".join(str(p) for p in parts).encode(), digest_size=8).digest()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--max-per-kind", type=int, default=200000, help="distinct bodies kept per client kind / send step")
    ap.add_argument("--max-ctx", type=int, default=20000)
    ap.add_argument("--max-k21-per-link", type=int, default=4000)
    args = ap.parse_args()
    os.makedirs(OUT, exist_ok=True)

    # streamed: every record goes to its gz file when first seen; memory = one 8-byte digest per distinct record (bounded by
    # --max-per-kind per kind) plus the per-link context of the file being read
    out = {name: gzip.open(os.path.join(OUT, name), "wt", compresslevel=6) for name in ("client.jsonl.gz", "send.jsonl.gz", "ctx.jsonl.gz")}

    def put(name, rec):
        out[name].write(json.dumps(rec, separators=(",", ":")) + "\n")

    seen = {}                    # (direction, kind[, step]) -> set of digests
    totals = {}                  # "client 6" / "send 5 tick" -> [distinct, lines]
    ctx_seen, stream_seen = set(), set()
    stats = {"files": 0, "ah_client": 0, "ah_send": 0, "client_cut_restored": 0, "client_cut_lost": 0, "hex_off": 0, "ctx": 0,
             "streams": 0}

    def first(key, d):
        s_ = seen.setdefault(key, set())
        if d in s_ or len(s_) >= args.max_per_kind:
            return False
        s_.add(d)
        return True

    for path in files():
        stats["files"] += 1
        frames = {}
        joins, k21, k21_stream = {}, {}, {}
        last_seq = -1

        def flush_streams():
            for stream in k21_stream.values():
                dg = digest(json.dumps(stream))
                if stream and dg not in stream_seen:
                    stream_seen.add(dg)
                    stats["streams"] += 1
                    put("ctx.jsonl.gz", {"stream": stream})

        for line in lines(path):
            i = line.find('"seq":')
            if i >= 0:
                j = i + 6
                k = j
                while k < len(line) and line[k].isdigit():
                    k += 1
                if k > j:
                    seq = int(line[j:k])
                    if seq + 10000 < last_seq:      # (threads log slightly out of order: only a big drop is a restart)
                        # the server restarted and appended to the same file: conn ids start over, so does every link's context
                        stats["restarts"] = stats.get("restarts", 0) + 1
                        flush_streams()
                        frames, joins, k21, k21_stream = {}, {}, {}, {}
                    last_seq = seq
            if '"note":"' not in line:
                continue
            if '"note":"bap_message"' in line:
                if '"msg":8,' not in line or '"dir":"c2s"' not in line:
                    continue
                try:
                    d = json.loads(line)
                except ValueError:
                    continue
                p = d.get("payload") or {}
                if not p.get("truncated"):
                    frames[(d.get("conn"), d.get("id"))] = p.get("hex")
                    if len(frames) > 4096:
                        frames.pop(next(iter(frames)))
                continue
            if '"note":"ah_client"' in line:
                try:
                    d = json.loads(line)
                except ValueError:
                    continue
                stats["ah_client"] += 1
                kind, body = d.get("kind"), d.get("body_hex") or ""
                if kind is None:
                    continue
                if not body and d.get("size"):
                    stats["hex_off"] += 1          # a world that logs no bodies
                    continue
                if body.endswith("..."):
                    raw = frames.get((d.get("conn"), d.get("id")))
                    body = None
                    if raw and len(raw) >= 26:
                        tag = int(raw[0:2], 16)
                        n = int(raw[10:18], 16)
                        start = 26 if tag == 1 else 18
                        cand = raw[start:start + 2 * n]
                        if len(cand) == 2 * n and cand.startswith(d["body_hex"][:-3]):
                            body = cand
                    if body is None:
                        stats["client_cut_lost"] += 1
                        continue
                    stats["client_cut_restored"] += 1
                conn = d.get("conn")
                if kind == 3:
                    joins[conn] = body           # (the link's record is NOT reset: activityhost keeps client_data per link)
                elif kind == 21:
                    lst = k21.setdefault(conn, [])
                    if len(lst) < args.max_k21_per_link:
                        lst.append(body)
                        k21_stream.setdefault(conn, []).append([body, d.get("transfer")])
                t = totals.setdefault("client %d" % kind, [0, 0])
                t[1] += 1
                if not first(("c", kind), digest(kind, body)):
                    continue
                t[0] += 1
                rec = {"k": kind, "b": body, "n": 1}
                if "value" in d and d["value"] is not None:
                    rec["v"] = d["value"]
                if d.get("value_omitted"):
                    rec["vo"] = True
                if d.get("undecodable"):
                    rec["u"] = d["undecodable"]
                if kind == 6 and isinstance(d.get("sense"), dict) and "rows" in d["sense"]:
                    rec["s"] = d["sense"]
                if kind == 18 and isinstance(d.get("incident"), dict):
                    rec["i"] = d["incident"]
                put("client.jsonl.gz", rec)
                continue
            if '"note":"ah_send"' in line:
                try:
                    d = json.loads(line)
                except ValueError:
                    continue
                stats["ah_send"] += 1
                kind, step, body = d.get("kind"), d.get("step"), d.get("body_hex")
                if kind is None or body is None:
                    continue
                if not body and d.get("body_size"):
                    stats["hex_off"] += 1
                    continue
                cut = body.endswith("...")
                if cut:
                    body = body[:-3]
                fields = {k: v for k, v in d.items() if k not in ENVELOPE}
                conn = d.get("conn")
                if kind == 11 and fields.get("members") == 1 and "relayed_from" not in fields and conn in joins \
                        and stats["ctx"] < args.max_ctx:
                    dg = digest(body, json.dumps(fields.get("rows")), len(k21.get(conn, [])))
                    if dg not in ctx_seen:
                        ctx_seen.add(dg)
                        stats["ctx"] += 1
                        put("ctx.jsonl.gz", {"b": body, "t": cut, "f": fields, "join": joins[conn], "k21": list(k21.get(conn, []))})
                t = totals.setdefault("send %s %s" % (kind, step), [0, 0])
                t[1] += 1
                if not first(("s", kind, step), digest(kind, step, body)):
                    continue
                t[0] += 1
                rec = {"k": kind, "st": step, "b": body, "n": 1, "f": fields}
                if cut:
                    rec["t"] = True
                put("send.jsonl.gz", rec)
        flush_streams()
        print("%-90s %s" % (os.path.relpath(path, PULL), sum(v[0] for v in totals.values())), file=sys.stderr)
    for f in out.values():
        f.close()
    table, clash = slot_table()
    with gzip.open(os.path.join(OUT, "slots.json.gz"), "wt") as fh:
        json.dump(table, fh)
    stats.update(slots=len(table), slot_clashes=clash, per_kind_distinct_lines=dict(sorted(totals.items())))
    json.dump(stats, open(os.path.join(OUT, "stats.json"), "w"), indent=1)
    print(json.dumps({k: v for k, v in stats.items() if k != "per_kind_distinct_lines"}, indent=1))


if __name__ == "__main__":
    main()
