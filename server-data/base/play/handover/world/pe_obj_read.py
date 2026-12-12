#!/usr/bin/env python3
"""pe_obj_read.py --sock SOCK [--bundle ED3C5B0A]   (World agent, 2026-10-04; read-only PINE)

What decides whether a PER-PLAYER player objective (an event's HUD objective) is current for the local player, read
from the running game. Code read (sub_3561D8 playerobj_auth_b, sub_356948 playerobj_hud_state, sub_1FA920,
sub_129C8C / sub_129DB8):
  * the sensor object holds the Auth image at +0x110 (state +0x110, timer flag +0x11C, timer +0x120, done +0x140,
    total +0x144, mask +0x3D0 = Auth +0x2C0);
  * when the description's byte +0x44 is 1 (per player) and sub_1FA920 (the description's +0x24 reference resolves)
    is non-zero, the client walks the 16 simulation players k: for each valid one with s8 index i = record +4 != -1,
    participant bit k (+0x3EC) = mask bit i; current_for_local (+0x3F0) = participant bit (local record +0x4C);
  * sub_356948: per player and not current_for_local -> the HUD record shows state 1 ("EVENT INCOMING
    (OPTIONAL)") for Auth state 1 or 3, nothing for other states, and no timer (record +0xF8 = -1).
Prints, per type-32 slot of the bundle: state, timer flag, done / total, mask, participants, current_for_local,
acknowledged, the description's raw +0x24 reference and its bytes +0x44 / +0x54 / +0x58 /
+0x74; and the simulation players: array index, +4 (s8), +0x40 flags, +0x44, +0x4C."""
import argparse
import json
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "tools"))
import pine  # noqa: E402
import sensor_dump as sd  # noqa: E402


def _pool(p, r, idx):
    """the pool address sub_25FF80 / sub_1484A0 compute for a 16-bit pool index (T = 0x17D2D00)"""
    T = 0x17D2D00
    ent = (T + r.u32(T) + idx * r.u32(T + 8)) & 0xFFFFFFFF
    return r.u32(ent + 0x30)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sock", required=True)
    ap.add_argument("--bundle", default="ED3C5B0A")
    a = ap.parse_args()
    p = pine.Pine(a.sock)
    out = {"objectives": [], "players": []}
    with p:
        r = sd.Reader(p)

        def lookup(name):
            """sub_1484A0: the name at description +0x24 in the list of pool *(u16 0x18A9680): {.., +0x10 name, +0x14 value}
            entries of 0x14 bytes, count at +4. -> {"found", "value", "count"}"""
            idx = int.from_bytes(p.read_bytes(0x18A9680, 2), "big")
            if not idx:
                return {"pool": 0}
            lst = _pool(p, r, idx)
            n = r.u32(lst + 4)
            for i in range(min(n, 512)):
                if r.u32(lst + 0x14 * i + 0x10) == name:
                    return {"found": i, "value": "%08X" % r.u32(lst + 0x14 * i + 0x14), "count": n}
            return {"found": None, "count": n, "name": "%08X" % name}
        for g, q in sd._slots_of_type(p, r, 32, 128):
            rec = sd._safe(lambda: r.resolve(r.u32(q + 0x104)), 0)
            head = p.read_bytes(rec, 0x30) if rec else b""
            ref = "%08X/%d/%d" % (int.from_bytes(head[0:4], "big"), struct.unpack(">b", head[4:5])[0],
                                  struct.unpack(">h", head[6:8])[0]) if head else None
            if not ref or not ref.startswith(a.bundle.upper()):
                continue
            img = p.read_bytes(q + 0x110, 0x40)
            tail = p.read_bytes(q + 0x3D0, 0x30)
            daddr, desc = sd._description(p, r, q, 0x80)
            out["objectives"].append({
                "slot": g, "ref": ref, "object": "0x%08X" % q, "state": struct.unpack(">b", img[0:1])[0],
                "timer_flag": img[0xC], "timer": list(struct.unpack(">B3x5if", img[0x10:0x2C])),
                "done": struct.unpack(">i", img[0x30:0x34])[0], "total": struct.unpack(">i", img[0x34:0x38])[0],
                "mask": "%08X" % int.from_bytes(tail[0:4], "big"),
                "participants": "%08X" % int.from_bytes(tail[0x1C:0x20], "big"),
                "current_for_local": tail[0x20], "byte_3F1": tail[0x21], "acknowledged": tail[0x22],
                "desc_24_raw": desc[0x24:0x2C].hex() if desc else None,      # sub_1FA920 resolves this (slot_fn_148538)
                "desc_24_lookup": sd._safe(lambda: lookup(int.from_bytes(desc[0x24:0x28], "big")), "read failed") if desc else None,
                "desc": None if daddr is None else "0x%08X" % daddr,
                "desc_44_per_player": desc[0x44] if desc else None, "desc_54_countdown": desc[0x54] if desc else None,
                "desc_58": int.from_bytes(desc[0x58:0x5C], "big", signed=True) if desc else None,
                "desc_74_ack": desc[0x74] if desc else None})
        base, stride, cap = r.u32(sd.SIMPLAYERS + 8), r.u32(sd.SIMPLAYERS + 0xC), r.u32(sd.SIMPLAYERS + 0x10)
        for i in range(min(cap, 16)):
            e = base + i * stride
            raw = p.read_bytes(e, 0x50)
            if raw[0x40] & 1 or any(raw[0x18:0x20]):
                out["players"].append({"array_index": i, "byte_4": struct.unpack(">b", raw[4:5])[0], "flags_40": raw[0x40],
                                       "u32_44": int.from_bytes(raw[0x44:0x48], "big", signed=True),
                                       "u32_4C": int.from_bytes(raw[0x4C:0x50], "big", signed=True)})
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
