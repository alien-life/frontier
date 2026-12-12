#!/usr/bin/env python3
"""tower_actors.py --sock SOCK [--hash HEX ...]   (World agent, 2026-10-04; read-only PINE)
The scenario's ACTOR slots that hold a character: slot, generation, the character's object kind (description handle),
its node definition and position, and the distance to the local player. Optionally scans each actor's description
and object record (first 0x400 bytes) for given 32-bit hashes (e.g. the vendor rows' first words), to see which
character carries which vendor hash."""
import argparse
import json
import math
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "tools")
sys.path.insert(0, TOOLS)
import pine  # noqa: E402
import player_pos  # noqa: E402
import sensor_dump as sd  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sock")
    ap.add_argument("--hash", nargs="*", default=[])
    ap.add_argument("--scan", type=lambda x: int(x, 0), default=0x400)
    a = ap.parse_args()
    hashes = {int(h, 16): h.upper() for h in a.hash}
    p = pine.Pine(a.sock)
    out = {"actors": []}
    with p:
        r = sd.Reader(p)
        me = sd._safe(lambda: player_pos.read(p).get("position"), None)
        out["player"] = me
        for g, obj in sd._slots_of_type(p, r, sd.ACTOR_TYPE):
            ah = r.u32(obj + 0x13C)
            row = {"slot": g, "sensor": "0x%08X" % obj,
                   "generation": int.from_bytes(p.read_bytes(obj + 0x108, 4), "big", signed=True),
                   "has_actor": ah != 0xFFFFFFFF}
            daddr, dhead = sd._description(p, r, obj, a.scan)
            row["description"] = None if daddr is None else "0x%08X" % daddr
            if ah != 0xFFFFFFFF:
                base, stride = r.u32(sd.ACTORS_BASE), r.u32(sd.ACTORS_STRIDE)
                act = (base + (ah & 0x1FFF) * stride) & 0xFFFFFFFF
                nh, oh = r.u32(act + 0x2C), r.u32(act + 0x30)
                row["actor"] = "%08X" % ah
                row["object"] = "%08X" % oh
                row["kind"] = player_pos.object_kind(p, oh)
                node = sd._safe(lambda: sd._node(p, r, nh), None)
                if node:
                    row.update(node)
                    if me:
                        row["distance"] = round(math.dist(node["position"][:2], me[:2]), 1)
            if hashes and dhead:
                found = []
                for off in range(0, len(dhead) - 3, 4):
                    v = struct.unpack_from(">I", dhead, off)[0]
                    if v in hashes:
                        found.append({"where": "description", "offset": "0x%X" % off, "hash": hashes[v]})
                if found:
                    row["hash_hits"] = found
            out["actors"].append(row)
    out["actors"].sort(key=lambda x: x.get("distance", 1e9))
    print(json.dumps(out))


if __name__ == "__main__":
    main()
