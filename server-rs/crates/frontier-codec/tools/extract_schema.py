#!/usr/bin/env python3
"""
extract_schema.py - write data/schema_41375.json for frontier-codec, ONCE, from destiny_re/game/EBOOT.elf.

Reuses destiny_re/tools/ws_schema.py (definitions, descriptor variables, the message rows) and the constants of
ws_codec.py / actor_commands.py / ah_ref.py; reads nothing the Python codecs do not read. The Rust server never touches
the EBOOT: it embeds this file.

What it writes (deterministic: sorted, no time stamps):
  format, game, eboot_sha256, extractor     where it came from
  specials.poly_header                      definition behind ws_codec.POLY_HEADER_VAR (type 34 header)
  specials.actor_command                    the type-38 definitions (actor_commands.py: enum and per-kind payloads)
  specials.patches                          runtime codec patches of the prod Python server applied to the definitions
                                            (PATCHES below: m5_objectives_x360.patch_codec)
  specials.named                            the handles the Python codecs name as constants (ah_ref, worldserver), for
                                            reference and for the coverage test
  messages                                  ws_schema.Schema.messages() joined with game/ws_table.json (the live table
                                            the Python server runs with: rules.json ws_table_file)
  definitions                               EVERY definition of the executable that has a bit-pack field list:
                                            [handle, name hash, size, align, presence flags,
                                             [[offset, flag, type, optional, nested handle, p0, p1, p2], ...]]
                                            (the raw descriptor words; frontier-codec interprets them as ws_schema.py does)

    /tmp/uc_venv/bin/python tools/extract_schema.py [--elf PATH] [--table PATH] [--out PATH]
"""
import argparse
import hashlib
import json
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
REPO = os.path.abspath(os.path.join(CRATE, "..", "..", "..", ".."))       # .../Destiny
TOOLS = os.path.join(REPO, "destiny_re", "tools")
sys.path.insert(0, TOOLS)
import ws_schema  # noqa: E402
import ws_codec  # noqa: E402
import actor_commands  # noqa: E402
import ah_ref  # noqa: E402

EXTRACTOR = "extract_schema.py 2"

# Runtime codec patches of the PROD Python server, applied here so the Rust codec encodes what prod encodes.
# m5_objectives_x360.patch_codec (XeniaDestiny/server/handlers/m5_objectives_x360.py, lines 72-90; also called by
# cosmo_defend_x360.py): in the player objective's marker entry MARKER_DEF the member of type 13 (at +0x10) becomes a
# nested struct VEC3_DEF = three non-optional raw real32 at +0 / +4 / +8 (size 16, align 4; value {0: x, 4: y, 8: z}).
# Only that definition is patched, not type 13 in general. VEC3_DEF is the handler's synthetic handle (not in the EBOOT).
MARKER_DEF, VEC3_DEF = 0x8080293C, 0x80FF5013
PATCHES = [{"name": "m5_marker_vec3",
            "source": "XeniaDestiny/server/handlers/m5_objectives_x360.py patch_codec (lines 72-90)",
            "definition": "0x%08X" % MARKER_DEF, "from_type": 13, "struct": "0x%08X" % VEC3_DEF}]


def apply_patches(defs):
    """PATCHES on the raw definition rows; -> the rows with VEC3_DEF added (sorted by handle)"""
    by = {d[0]: d for d in defs}
    marker = by["0x%08X" % MARKER_DEF]
    n = 0
    for f in marker[5]:
        if f[2] == 13:                       # patch_codec: offset kept (0x10), type 1, not optional, flag 0, struct VEC3_DEF
            f[:] = [f[0], 0, 1, 0, VEC3_DEF, 0, 0, 0]
            n += 1
    if n != 1:
        raise SystemExit("extract_schema: expected one type-13 member in 0x%08X, found %d" % (MARKER_DEF, n))
    vec3 = ["0x%08X" % VEC3_DEF, "0x00000000", 16, 4, 0, [[o, 0, 11, 0, 0, 0, 0, 0] for o in (0, 4, 8)]]
    return sorted(defs + [vec3], key=lambda d: int(d[0], 16))
FORMAT = "frontier-codec schema 1"


def raw_fields(schema, handle):
    """the 0x28-byte field descriptors as ws_schema.Schema.definition reads them, but raw"""
    e = schema.elf
    a = schema.defs[handle]
    fl = e.rel(a + 0x54)
    if not fl:
        return None, 0
    n = e.u32(fl)
    flags = e.u32(fl + 0x10)
    raw = e.read(fl + 0x14, n * 0x28)
    out = []
    for k in range(n):
        off, _, flag, _ = struct.unpack_from(">IIII", raw, k * 0x28)
        typ, opt = raw[k * 0x28 + 0x10], raw[k * 0x28 + 0x11]
        sub, p0, p1, p2 = struct.unpack_from(">IIII", raw, k * 0x28 + 0x14)
        if typ != 1:
            sub = 0          # only type 1 reads it (ws_schema); keep the file free of noise
        out.append([off, flag, typ, 1 if opt else 0, sub, p0, p1, p2])
    return out, flags


def named_handles():
    """the definitions the Python codecs name as constants"""
    named = {}

    def put(name, h):
        if h is not None:
            named[name] = "0x%08X" % h

    for k, h in sorted(ah_ref.H2C_DEF.items()):
        put("ah.h2c.%d.%s" % (k, ah_ref.KIND.get(k, "?")), h)
    for k, h in sorted(ah_ref.C2H_DEF.items()):
        put("ah.c2h.%d.%s" % (k, ah_ref.KIND.get(k, "?")), h)
    for name in ("MANAGER_REQUEST", "STARTUP_OPTIONS", "JOIN_REQUEST", "JOIN_RESULT", "IDENTITY", "MEMBERSHIP",
                 "AUTHORITY_TABLE", "SLOT_REFERENCE", "LIFETIME_AUTH", "PLAYER_AUTH", "PLAYER_SENSE", "SQUAD_AUTH",
                 "SQUAD_SENSE", "ACTOR_AUTH", "ACTOR_SENSE", "OBJECT_AUTH", "OBJECT_SENSE", "SEQUENCE_AUTH",
                 "PLAYER_OBJECTIVE_AUTH", "TRIGGER_AUTH", "CINEMATIC_AUTH", "DEVICE_RECORD", "INCIDENT_PAYLOAD"):
        put("ah.%s" % name.lower(), getattr(ah_ref, name))
    put("ah.heartbeat_body", 0x80802F50)
    put("ah.actor_command_list", actor_commands.COMMAND_LIST)
    put("ws.status_pair", ws_schema.STATUS_PAIR)
    put("ws.server_object", ws_schema.SERVER_OBJECT)
    put("ws.code_only", 0x8080185B)
    put("ws.status_s64", 0x8080185D)
    for (fam, cls), (_n, h) in sorted(ws_schema.OBJECT_CLASSES.items()):
        put("ws.queuez.family%d.class%d" % (fam, cls), h)
    return named


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[1] if "\n\n" in __doc__ else None)
    ap.add_argument("--elf", default=ws_schema.ELF_PATH)
    ap.add_argument("--table", default=os.path.join(REPO, "destiny_re", "game", "ws_table.json"))
    ap.add_argument("--out", default=os.path.join(CRATE, "data", "schema_41375.json"))
    a = ap.parse_args(argv)

    with open(a.elf, "rb") as f:
        sha = hashlib.sha256(f.read()).hexdigest()
    schema = ws_schema.Schema(ws_schema.Elf(a.elf))
    codec = actor_commands.Codec(schema)

    defs = []
    for h in sorted(schema.defs):
        fields, nflags = raw_fields(schema, h)
        if fields is None:
            continue
        d = schema.definition(h)
        defs.append(["0x%08X" % h, "0x%08X" % d["name_hash"], d["size"], d["align"], nflags, fields])

    defs = apply_patches(defs)

    enum_k, enum_c, kinds, conds = codec.command_definitions()
    specials = {
        "poly_header": "0x%08X" % codec.poly_header()["handle"],
        "actor_command": {"command_enum": "0x%08X" % enum_k["handle"], "condition_enum": "0x%08X" % enum_c["handle"],
                          "command_kinds": ["0x%08X" % k for k in kinds], "condition_kinds": ["0x%08X" % c for c in conds]},
        "named": named_handles(),
        "patches": PATCHES,
    }

    with open(a.table) as f:
        rows = json.load(f).get("ws_table") or []
    msgs = []
    for num, m in sorted(schema.messages(rows).items()):
        msgs.append({"number": num, "name": m.get("name_alpha"),
                     "request": None if m["request"] is None else "0x%08X" % m["request"],
                     "response": None if m["response"] is None else "0x%08X" % m["response"],
                     "request_source": m.get("request_source"), "response_source": m.get("response_source")})

    doc = {"format": FORMAT, "game": "Destiny 1.00 build 41375 (BLUS31181 EBOOT.elf; the Xbox 360 build carries the same "
                                      "definitions, DATA_STRUCTURES.md)",
           "eboot_sha256": sha, "extractor": EXTRACTOR,
           "source": "destiny_re/tools/ws_schema.py over game/EBOOT.elf (definition table 0x%X); messages joined with "
                     "game/ws_table.json" % ws_schema.BLOB,
           "specials": specials, "messages": msgs, "definitions": defs}
    # one definition per line: diffable, still compact
    with open(a.out, "w") as f:
        f.write("{\n")
        keys = [k for k in doc if k != "definitions"]
        for k in keys:
            f.write(" %s: %s,\n" % (json.dumps(k), json.dumps(doc[k], sort_keys=True, separators=(",", ":"))))
        f.write(' "definitions": [\n')
        for i, d in enumerate(defs):
            f.write("  %s%s\n" % (json.dumps(d, separators=(",", ":")), "," if i + 1 < len(defs) else ""))
        f.write(" ]\n}\n")
    print("wrote %s: %d definitions, %d messages, eboot sha256 %s" % (a.out, len(defs), len(msgs), sha), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
