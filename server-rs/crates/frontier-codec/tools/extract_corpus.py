#!/usr/bin/env python3
"""
extract_corpus.py - the WorldServer parity corpus for frontier-codec, from the pulled server logs.

Streams XeniaDestiny/server/state/aws_pull/*/server/server*.jsonl* (plain or .gz) and collects, deduplicated by bytes:
  req   BAP 0x0A bodies the clients sent        `bap_message` lines, dir c2s, msg 10, payload.hex (complete)
  rsp   BAP 0x0B bodies the server sent         `ws_reply` lines, body_hex (skipped when cut: ends in "..."), response_def
  push  BAP 0x7B bodies (queuez updates)        `ws_push` lines, body_hex (skipped when cut)
  obj   every object payload inside a push or a 206 reply's attachment, decoded by the definition its type id names
Each unique item is decoded HERE with the Python reference (destiny_re/tools/actor_commands.Codec = ws_codec + type 38,
the codec the Python server runs) and written with the Python's result, so the Rust test compares against it without
Python. The output holds real players' traffic: it goes to server-rs/corpus/ws/ (git-ignored), gzip-compressed.

    /tmp/uc_venv/bin/python tools/extract_corpus.py [--pull DIR] [--out FILE]
"""
import argparse
import collections
import glob
import gzip
import hashlib
import json
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
SERVER_RS = os.path.dirname(os.path.dirname(CRATE))
REPO = os.path.abspath(os.path.join(SERVER_RS, "..", ".."))
sys.path.insert(0, os.path.join(REPO, "destiny_re", "tools"))
import ws_codec  # noqa: E402
import ws_schema  # noqa: E402
import actor_commands  # noqa: E402

NEEDLES = ('"note":"bap_message"', '"note":"ws_reply"', '"note":"ws_push"')


def canon(v):
    """the Python value in frontier-codec's canonical JSON (Value::to_canonical_json)"""
    if isinstance(v, bool):
        return int(v)
    if isinstance(v, int):
        return v
    if isinstance(v, float):
        return {"f32": "0x%08X" % struct.unpack(">I", struct.pack(">f", v))[0]}
    if isinstance(v, list):
        return [None if x is None else canon(x) for x in v]
    if isinstance(v, dict):
        if "definition" in v and all(isinstance(k, str) for k in v):
            out = {"definition": None if v["definition"] is None else "0x%08X" % v["definition"]}
            if "body" in v:
                out["body"] = canon(v["body"])
            return out
        if "kind" in v and "command" in v:
            return {"kind": v["kind"], "condition": v["condition"], "command": canon(v["command"]), "wait": canon(v["wait"])}
        return {"+0x%X" % k: canon(x) for k, x in v.items()}
    raise TypeError(type(v))


def flags_json(flags):
    top = sorted(f for f in flags if not isinstance(f, tuple))
    poly = collections.defaultdict(list)
    for t in flags:
        if isinstance(t, tuple):
            poly[str(t[1])].append(t[2])
    return {"top": top, "poly": {k: sorted(v) for k, v in sorted(poly.items())}}


def open_any(path):
    return gzip.open(path, "rt", errors="replace") if path.endswith(".gz") else open(path, errors="replace")


def scan(pull, items, stats):
    files = sorted(glob.glob(os.path.join(pull, "*", "server", "server*.jsonl*")))
    for path in files:
        n = 0
        try:
            with open_any(path) as f:
                for line in f:
                    if not any(nd in line for nd in NEEDLES):
                        continue
                    try:
                        d = json.loads(line)
                    except ValueError:
                        stats["bad_json"] += 1
                        continue
                    note = d.get("note")
                    if note == "bap_message":
                        if d.get("dir") != "c2s" or d.get("msg") != 10:
                            continue
                        p = d.get("payload") or {}
                        h = p.get("hex") or ""
                        if len(h) // 2 != p.get("size"):
                            stats["req_cut"] += 1
                            continue
                        add(items, ("req", None), h)
                        n += 1
                    elif note == "ws_reply":
                        h = d.get("body_hex") or ""
                        if not h or h.endswith("...") or not d.get("response_def"):
                            stats["rsp_cut_or_none"] += 1
                            continue
                        add(items, ("rsp", int(d["response_def"], 16)), h)
                        n += 1
                    elif note == "ws_push":
                        h = d.get("body_hex") or ""
                        if not h or h.endswith("..."):
                            stats["push_cut_or_none"] += 1
                            continue
                        add(items, ("push", None), h)
                        n += 1
        except (OSError, EOFError) as ex:
            stats["file_error"] += 1
            print("  %s: %s" % (path, ex), file=sys.stderr)
        print("%7d  %s" % (n, os.path.relpath(path, pull)), file=sys.stderr)
    return files


def add(items, key, h):
    slot = items[key]
    slot[h] = slot.get(h, 0) + 1


def decode_msg(c, data, handle):
    out = {}
    try:
        m = c.decode_message(data, lambda _n: handle)
        out.update(ok=True, number=m["number"], image=m["image"].hex(), flags=flags_json(m["flags"]),
                   value=canon(m["value"]), attachment=m["attachment"].hex(), bits_used=m["bits_used"])
        try:
            again = c.encode_message(m["number"], handle, image=m["image"], flags=m["flags"], attachment=m["attachment"])
            out["reencode_equal"] = again == data
        except Exception as ex:  # noqa: BLE001
            out["reencode_error"] = "%s: %s" % (type(ex).__name__, ex)
        return out, m
    except Exception as ex:  # noqa: BLE001
        out.update(ok=False, error="%s: %s" % (type(ex).__name__, ex))
        return out, None


def decode_obj(c, payload, handle):
    out = {}
    try:
        r = ws_codec.BitReader(payload)
        image, flags = c.decode_image(handle, r)
        out.update(ok=True, image=bytes(image).hex(), flags=flags_json(flags), value=canon(c.to_value(handle, image, flags)),
                   bits_used=r.pos)
        try:
            again = c.encode_image(handle, image, flags).getvalue()
            out["reencode_equal"] = again == payload
        except Exception as ex:  # noqa: BLE001
            out["reencode_error"] = "%s: %s" % (type(ex).__name__, ex)
    except Exception as ex:  # noqa: BLE001
        out.update(ok=False, error="%s: %s" % (type(ex).__name__, ex))
    return out


def objects_of(update):
    """(type id, payload) of a queuez update, or None when it does not parse"""
    try:
        pos, out = 4, []
        (nf,) = struct.unpack_from(">I", update, 0)
        for _ in range(nf):
            _fam, _root, _ver, _fl, n = struct.unpack_from(">IQiBI", update, pos)
            pos += 21
            for _ in range(n):
                t, _oid, ln = struct.unpack_from(">IQI", update, pos)
                pos += 16
                out.append((t, bytes(update[pos:pos + ln])))
                pos += ln
        return out if pos == len(update) else None
    except struct.error:
        return None


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--pull", default=os.path.join(REPO, "XeniaDestiny", "server", "state", "aws_pull"))
    ap.add_argument("--out", default=os.path.join(SERVER_RS, "corpus", "ws", "ws_corpus.jsonl.gz"))
    ap.add_argument("--table", default=os.path.join(REPO, "destiny_re", "game", "ws_table.json"))
    a = ap.parse_args(argv)
    items, stats = collections.defaultdict(dict), collections.Counter()
    files = scan(a.pull, items, stats)

    c = actor_commands.Codec()
    with open(a.table) as f:
        messages = c.schema.messages(json.load(f).get("ws_table") or [])
    os.makedirs(os.path.dirname(a.out), exist_ok=True)
    objs = {}
    counts = collections.Counter()
    with gzip.open(a.out, "wt") as out:
        def emit(rec):
            out.write(json.dumps(rec, separators=(",", ":")) + "\n")

        for (kind, handle), seen in sorted(items.items(), key=lambda kv: (kv[0][0], kv[0][1] or 0)):
            for h, n in sorted(seen.items()):
                data = bytes.fromhex(h)
                number = struct.unpack(">H", data[:2])[0] if len(data) >= 2 else None
                if kind == "push":
                    obj = objects_of(data)
                    counts[("push", "parsed" if obj is not None else "unparsed")] += 1
                    emit({"kind": "push", "hex": h, "count": n, "py": {"ok": obj is not None, "objects": len(obj or [])}})
                    for t, p in obj or []:
                        objs.setdefault((t, p), 0)
                        objs[(t, p)] += n
                    continue
                if kind == "req":
                    row = messages.get(number) or {}
                    handle_used = row.get("request")
                else:
                    handle_used = handle
                rec = {"kind": kind, "number": number, "handle": None if handle_used is None else "0x%08X" % handle_used,
                       "hex": h, "count": n}
                if handle_used is None:
                    rec["py"] = {"ok": False, "error": "no definition known"}
                else:
                    rec["py"], m = decode_msg(c, data, handle_used)
                    if m is not None and kind == "rsp" and number == 206 and m["attachment"]:
                        for t, p in objects_of(m["attachment"]) or []:
                            objs.setdefault((t, p), 0)
                            objs[(t, p)] += n
                counts[(kind, number, rec["py"]["ok"])] += 1
                emit(rec)
        for (t, p), n in sorted(objs.items()):
            handle = c.schema.by_hash.get(t)
            rec = {"kind": "obj", "type_id": "0x%08X" % t, "handle": None if handle is None else "0x%08X" % handle,
                   "hex": p.hex(), "count": n}
            rec["py"] = decode_obj(c, p, handle) if handle is not None and p else {"ok": False, "error": "no definition / empty"}
            counts[("obj", rec["handle"], rec["py"]["ok"])] += 1
            emit(rec)
    summary = {"files": len(files), "stats": dict(stats),
               "unique": {" ".join(map(str, k)): v for k, v in sorted(counts.items(), key=str)}}
    with open(a.out.replace(".jsonl.gz", ".summary.json"), "w") as f:
        json.dump(summary, f, indent=1)
    print(json.dumps(summary, indent=1), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
