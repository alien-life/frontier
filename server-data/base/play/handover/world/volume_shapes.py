#!/usr/bin/env python3
"""volume_shapes.py --sock SOCK [--bundle HEX] [--out FILE]   (World agent, 2026-10-04; read-only PINE)

The SHAPES of the current registry's type-58 trigger volumes, read from the running game.

Read live in run 20261004T172818Z (bubble 7), not from code:
  * every type-58 slot of a bundle has the same first registry reference {handle, offset 0, class 0x80800937}.
    That is ONE container object per bundle, not one object per volume (tools/volumes.py reads it as if it were
    the volume, so all its volumes show the same "mask" 0x8080067A = a class handle).  The registry entry's second
    reference {same handle, offset 0xF4 + 0x14 k, class 0x808007F2} names the volume's entry in that container:
    container +0xF0 = count, then entries of 0x14 bytes {u32 handle, u32 handle, u32 0, u32 tag handle, u32 offset}.
  * tag handle + offset = the volume's DESCRIPTION (0xF0 bytes, content): +0x8 bundle, +0xC s8 type 58,
    +0xE s16 index (the slot's own reference), +0xA0 / +0xB0 bounding box min / max (x, y, z, 1),
    +0xC0 vertex count, +0xC4 self-relative offset of the vertex list {count, definition 0x80800094, 0, 0} whose
    (x, y, z, 1) entries follow at +0x10, +0xC8 / +0xCC a second list (6 entries of index bytes, [I] the
    triangulation), +0xD0 height (real), +0xE0 a point (x, y, z) inside the box [I: the centre on the floor].
  So a volume is a vertical prism: the polygon at the floor z, extruded by the height (bbox z max = z + height).
Which runtime word holds the player's bit (sub_B2FB68: "volume object +8") is not settled here."""
import argparse
import json
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "tools")
sys.path.insert(0, TOOLS)
import pine  # noqa: E402
import player_pos  # noqa: E402
import sensor_dump as sd  # noqa: E402

VOLUME_TYPE = 58


def _f3(b, o):
    return [round(v, 2) for v in struct.unpack_from(">3f", b, o)]


def shapes(p, bundle=None):
    r = sd.Reader(p)
    h = int.from_bytes(p.read_bytes(sd.REGISTRY_HANDLE, 2), "big")
    reg = r.pool(h) if h else 0
    if not reg:
        return {"error": "no registry"}
    first, count = struct.unpack(">hh", p.read_bytes(reg + sd.R_TYPE_TABLE + 4 * VOLUME_TYPE, 4))
    out = []
    for k in range(max(0, min(count, 256))):
        g = int.from_bytes(p.read_bytes(reg + sd.R_TYPE_INDEX + 2 * (first + k), 2), "big", signed=True)
        if not 0 <= g < sd.MAX_SLOTS:
            continue
        ent = p.read_bytes(reg + sd.R_SLOT_TYPE + g * sd.R_SLOT_SIZE, sd.R_SLOT_SIZE)
        h1, o1, c1, h2, o2, c2 = struct.unpack(">IIIIII", ent[4:28])
        cont = sd._safe(lambda: r.resolve(h1), 0)
        if not cont:
            continue
        cont = (cont + o1) & 0xFFFFFFFF
        e = p.read_bytes(cont + o2, 0x14)
        rh1, rh2, _, tag, toff = struct.unpack(">IIIII", e)
        tbase = sd._safe(lambda: r.resolve(tag), 0)
        if not tbase:
            continue
        d = (tbase + toff) & 0xFFFFFFFF
        desc = p.read_bytes(d, 0xF0)
        ref = "%08X/%d/%d" % (struct.unpack_from(">I", desc, 8)[0], struct.unpack_from(">b", desc, 0xC)[0],
                              struct.unpack_from(">h", desc, 0xE)[0])
        if bundle and not ref.startswith(bundle.upper()):
            continue
        n = struct.unpack_from(">i", desc, 0xC0)[0]
        rel = struct.unpack_from(">I", desc, 0xC4)[0]
        verts = []
        if 0 < n <= 64:
            vb = p.read_bytes((d + 0xC4 + rel + 0x10) & 0xFFFFFFFF, 16 * n)
            verts = [_f3(vb, 16 * i)[:2] for i in range(n)]
        lo, hi = _f3(desc, 0xA0), _f3(desc, 0xB0)
        out.append({"slot": ref, "registry_slot": g, "container": "0x%08X" % cont, "entry": "0x%08X" % (cont + o2),
                    "handles": ["%08X" % rh1, "%08X" % rh2], "description": "0x%08X" % d,
                    "centre": _f3(desc, 0xE0), "floor_z": round(lo[2], 2),
                    "height": round(struct.unpack_from(">f", desc, 0xD0)[0], 2),
                    "box": {"min": lo, "max": hi}, "polygon": verts})
    return {"volumes": out}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sock", required=True)
    ap.add_argument("--bundle")
    ap.add_argument("--out")
    a = ap.parse_args()
    p = pine.Pine(a.sock)
    with p:
        res = shapes(p, a.bundle)
        me = sd._safe(lambda: player_pos.read(p).get("position"), None)
    res["player"] = me
    if me:
        for v in res.get("volumes", []):
            v["distance"] = round(((v["centre"][0] - me[0]) ** 2 + (v["centre"][1] - me[1]) ** 2) ** 0.5, 1)
    s = json.dumps(res, indent=1)
    if a.out:
        with open(a.out, "w") as f:
            f.write(s + "\n")
    print(s)


if __name__ == "__main__":
    main()
