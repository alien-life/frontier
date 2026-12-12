#!/usr/bin/env python3
"""
gen_vectors.py - parity vectors for frontier-codec from the Python reference (destiny_re/tools/ws_codec.py,
actor_commands.py).

1. tests/data/client_vectors.json.gz (committed): EXACTLY the random struct images that destiny_re/tools/tests/
   run_ws_client_code.py fed to the client's own encoder / decoder in Unicorn (its checks A, B and D, 12/12 ok in
   run_ws_client_code.out): the same seed (20261002), the same definitions, the same order of ws_codec.random_image calls.
   For each: the image, its presence flags, the reference's bits with every flag on (what the client produced in A / D)
   and with the flags (what the client decoded back to the image in B / D). Rust == these => Rust == the client on the
   cases the client executed.
2. --all OUT (git-ignored corpus): N random images of EVERY definition the reference can encode, with the reference's
   bits, image after decode, and value (canonical JSON, extract_corpus.canon).

    /tmp/uc_venv/bin/python tools/gen_vectors.py [--all ../../corpus/ws/random_vectors.jsonl.gz --per 4]
"""
import argparse
import gzip
import json
import os
import random
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
REPO = os.path.abspath(os.path.join(CRATE, "..", "..", "..", ".."))
sys.path.insert(0, os.path.join(REPO, "destiny_re", "tools"))
sys.path.insert(0, HERE)
import ws_codec  # noqa: E402
import ws_schema  # noqa: E402
import actor_commands  # noqa: E402
from extract_corpus import canon, flags_json, decode_msg, decode_obj, objects_of  # noqa: E402

SENSOR_DEFS = [0x808008A3, 0x808022A5, 0x80802C30, 0x8080071E, 0x80800357, 0x808004B1, 0x808009ED, 0x80800C56]


def case(codec, h, image, flags, check):
    all_bits = codec.encode_image(h, image, None)
    some_bits = codec.encode_image(h, image, flags)
    return {"check": check, "handle": "0x%08X" % h, "image": bytes(image).hex(), "flags": flags_json(flags),
            "bits_all": all_bits.getvalue().hex(), "nbits_all": all_bits.nbits,
            "bits": some_bits.getvalue().hex(), "nbits": some_bits.nbits,
            "value": canon(codec.to_value(h, image, flags))}


def client_vectors():
    schema = ws_schema.Schema()
    codec = ws_codec.Codec(schema)
    msgs = schema.messages()
    handles = sorted({m[k] for m in msgs.values() for k in ("request", "response") if m[k] is not None}
                     | {ws_schema.STATUS_PAIR, 0x8080185D})
    rng = random.Random(20261002)
    out = []
    for h in handles:                                         # A: all presence bits 1
        for _ in range(6):
            image, flags = ws_codec.random_image(codec, h, rng, p_absent=0.0)
            out.append(case(codec, h, image, flags, "A"))
    for h in handles:                                         # B: optional members left out at random
        for _ in range(6):
            image, flags = ws_codec.random_image(codec, h, rng, p_absent=0.35)
            out.append(case(codec, h, image, flags, "B"))
    for h in SENSOR_DEFS:                                     # D
        for k in range(6):
            try:
                image, flags = ws_codec.random_image(codec, h, rng, p_absent=0.0 if k < 3 else 0.35)
            except ws_codec.CodecError:
                break
            out.append(case(codec, h, image, flags, "D"))
    return out


def special_vectors():
    """type 38 (actor command lists), type 34 (polymorphic members) and the quantise / dequantise arithmetic"""
    codec = actor_commands.Codec()
    rng = random.Random(38)
    cases = []
    wait = ws_codec.dequantize_real(6, 0.0, 511.75, 11)
    lists = [actor_commands.command_list(5, [actor_commands.go_to_node(0xD7F68DA0, 117, n, wait=(wait if n == 2 else None))
                                             for n in range(4)] + [{"kind": 4, "condition": 0}])]
    for _ in range(20):                                      # random kinds with random payload members
        entries = []
        for _ in range(rng.randint(0, 32)):
            k, c = rng.randrange(10), rng.randrange(3)
            _ek, _ec, kinds, conds = codec.command_definitions()
            cimg, _ = ws_codec.random_image(codec, kinds[k], rng, p_absent=0.0)
            wimg, _ = ws_codec.random_image(codec, conds[c], rng, p_absent=0.0)
            entries.append({"kind": k, "condition": c, "command": codec.to_value(kinds[k], cimg),
                            "wait": codec.to_value(conds[c], wimg)})
        lists.append(actor_commands.command_list(rng.getrandbits(30), entries, start=rng.randrange(32)))
    for v in lists:
        image, flags = codec.from_value(actor_commands.COMMAND_LIST, v)
        cases.append(case(codec, actor_commands.COMMAND_LIST, image, flags, "CMD"))
    # actor Auth with a command list inside (the member at +0x90)
    image, flags = codec.from_value(0x80800868, {0: 2, 4: 0, 5: 0, 6: 1, 0x90: lists[0]})
    cases.append(case(codec, 0x80800868, image, flags, "CMD"))
    # kind 37 heartbeat: polymorphic member with a body, and empty
    for body in ({4: 5, 8: 3}, {}, None):
        v = {0: {"definition": None}} if body is None else {0: {"definition": 0x80802F50, "body": body}}
        image, flags = codec.from_value(0x80800D06, v)
        cases.append(case(codec, 0x80800D06, image, flags, "POLY"))
    # m5_objectives_x360.patch_codec (the prod server's runtime patch, mirrored in the schema by extract_schema.py): the
    # marker entry 0x8080293C's type-13 member at +0x10 = three raw real32. Reference = a codec patched by the handler itself.
    sys.path.insert(0, os.path.join(REPO, "XeniaDestiny", "server", "handlers"))
    import m5_objectives_x360 as m5  # noqa: E402
    pc = actor_commands.Codec()
    assert m5.patch_codec(pc)
    no_slot = {0: 0x811C9DC5, 4: -1, 6: -1}
    for xyz in ((0.0, 0.0, 0.0), (1.5, -2.25, 1e6), (-1234.5, 87.0625, 3.4e38)):
        mv = {0: 1, 1: 2, 4: no_slot, 0xC: 7, 0x10: {0: xyz[0], 4: xyz[1], 8: xyz[2]}, 0x20: no_slot}
        image, flags = pc.from_value(m5.MARKER_DEF, mv)
        cases.append(case(pc, m5.MARKER_DEF, image, flags, "VEC3"))
    for _ in range(4):                                      # player objective Auth with ten random marker entries
        entries = {}
        for i in range(10):
            entries[i * 0x40] = {0: rng.randrange(-1, 14), 1: rng.randrange(-1, 6), 4: no_slot, 0xC: rng.randrange(-2**31, 2**31),
                                 0x10: {o: rng.uniform(-1e4, 1e4) for o in (0, 4, 8)}, 0x20: no_slot}
        image, flags = pc.from_value(0x80802A1B, {0: 1, 0x2C0: -1, 0x40: entries})
        cases.append(case(pc, 0x80802A1B, image, flags, "VEC3"))
    quant = []
    for _ in range(400):
        bits = rng.randint(1, 31)
        lo = rng.choice([0.0, -1.0, -512.0, rng.uniform(-1e4, 1e4)])
        hi = lo + rng.choice([1.0, 511.75, 1e-3, rng.uniform(0, 1e5)])
        x = rng.choice([lo, hi, rng.uniform(lo - 10, hi + 10), rng.uniform(lo, hi), float("nan"), float("inf"), -0.0])
        try:
            q = ws_codec.quantize_real(x, lo, hi, bits)
        except Exception as ex:  # noqa: BLE001
            q = "error: %s" % type(ex).__name__
        r = rng.getrandbits(bits)
        dq = ws_codec.dequantize_real(r, lo, hi, bits)
        f = lambda y: "0x%08X" % struct.unpack(">I", struct.pack(">f", y))[0]
        quant.append({"value": f(x), "lo": f(lo), "hi": f(hi), "bits": bits, "q": q, "r": r, "dq": f(dq)})
    return {"cases": cases, "quantise": quant}


def ws_vector_records():
    """destiny_re/server/tests/ws_vectors.json (requests from the client's own encoder, the Python server's replies) in the
    corpus record format of extract_corpus.py, with the Python's decode: requests by the catalog's request definition,
    0x0B replies by its response definition, 0x7B pushes and 206 attachments as queuez updates, their objects by type id"""
    codec = actor_commands.Codec()
    with open(os.path.join(REPO, "destiny_re", "game", "ws_table.json")) as f:
        messages = codec.schema.messages(json.load(f).get("ws_table") or [])
    with open(os.path.join(REPO, "destiny_re", "server", "tests", "ws_vectors.json")) as f:
        vec = json.load(f)
    recs, objs = [], []
    for conn in vec["connections"]:
        for x in conn:
            pairs = [("req" if x["bap"] == 10 else None, x["payload"])] + \
                    [({11: "rsp", 123: "push"}.get(b), h) for b, h in x["replies"]]
            for kind, h in pairs:
                if kind is None or not h:
                    continue
                data = bytes.fromhex(h)
                if kind == "push":
                    obj = objects_of(data)
                    recs.append({"kind": "push", "hex": h, "count": 1, "py": {"ok": obj is not None, "objects": len(obj or [])}})
                    objs += obj or []
                    continue
                number = struct.unpack(">H", data[:2])[0]
                handle = (messages.get(number) or {}).get("request" if kind == "req" else "response")
                rec = {"kind": kind, "number": number, "handle": None if handle is None else "0x%08X" % handle, "hex": h, "count": 1}
                if handle is None:
                    rec["py"] = {"ok": False, "error": "no definition known"}
                else:
                    rec["py"], m = decode_msg(codec, data, handle)
                    if m is not None and m["attachment"] and number == 206:
                        objs += objects_of(m["attachment"]) or []
                recs.append(rec)
    for t, p in objs:
        handle = codec.schema.by_hash.get(t)
        rec = {"kind": "obj", "type_id": "0x%08X" % t, "handle": None if handle is None else "0x%08X" % handle, "hex": p.hex(), "count": 1}
        rec["py"] = decode_obj(codec, p, handle) if handle is not None and p else {"ok": False, "error": "no definition / empty"}
        recs.append(rec)
    return recs


def all_vectors(path, per):
    codec = actor_commands.Codec()
    rng = random.Random(41375)
    n = skipped = 0
    with gzip.open(path, "wt") as f:
        for h in sorted(codec.schema.defs):
            d = codec.schema.definition(h)
            if d["fields"] is None:
                continue
            for k in range(per):
                try:
                    image, flags = ws_codec.random_image(codec, h, rng, p_absent=0.0 if k % 2 == 0 else 0.35)
                    rec = case(codec, h, image, flags, "R")
                except Exception as ex:  # noqa: BLE001 - types the reference does not implement
                    f.write(json.dumps({"check": "R", "handle": "0x%08X" % h, "error": "%s: %s" % (type(ex).__name__, ex)}) + "\n")
                    skipped += 1
                    break
                f.write(json.dumps(rec, separators=(",", ":")) + "\n")
                n += 1
    print("wrote %s: %d cases, %d definitions not encodable by the reference" % (path, n, skipped), file=sys.stderr)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--client-out", default=os.path.join(CRATE, "tests", "data", "client_vectors.json.gz"))
    ap.add_argument("--all", metavar="OUT")
    ap.add_argument("--per", type=int, default=4)
    a = ap.parse_args(argv)
    vec = client_vectors()
    os.makedirs(os.path.dirname(a.client_out), exist_ok=True)
    with gzip.open(a.client_out, "wt") as f:
        f.write("[\n" + ",\n".join(json.dumps(v, separators=(",", ":")) for v in vec) + "\n]\n")
    print("wrote %s: %d cases" % (a.client_out, len(vec)), file=sys.stderr)
    special = os.path.join(os.path.dirname(a.client_out), "special_vectors.json.gz")
    with gzip.open(special, "wt") as f:
        json.dump(special_vectors(), f, separators=(",", ":"))
    print("wrote %s" % special, file=sys.stderr)
    wsv = os.path.join(os.path.dirname(a.client_out), "ws_vectors_py.jsonl.gz")
    with gzip.open(wsv, "wt") as f:
        for r in ws_vector_records():
            f.write(json.dumps(r, separators=(",", ":")) + "\n")
    print("wrote %s" % wsv, file=sys.stderr)
    if a.all:
        all_vectors(a.all, a.per)
    return 0


if __name__ == "__main__":
    sys.exit(main())
