#!/usr/bin/env python3
"""golden.py - golden vectors for frontier-ah's builders and decoders, made by the Python reference itself.

Every case calls one builder of destiny_re/tools/ah_ref.py (on actor_commands.Codec, the codec the Python server uses:
sre_server/worldserver.py codec()) with synthetic inputs - made-up machine ids and identities, no player data - and records
the arguments and the bytes it returned. The Rust tests (tests/golden.rs) call the same builder with the same arguments and
must produce the same bytes. Written to crates/frontier-ah/tests/data/golden.json.gz (committed).

    /tmp/uc_venv/bin/python crates/frontier-ah/tools/golden.py        (any Python 3 with the repo's destiny_re/tools)
"""
import json
import os
import random
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.normpath(os.path.join(HERE, "..", "..", "..", "..", ".."))
TOOLS = os.path.join(REPO, "destiny_re", "tools")
sys.path.insert(0, TOOLS)
import actor_commands  # noqa: E402
import ah_ref  # noqa: E402
import ws_codec  # noqa: E402

OUT = os.path.join(HERE, "..", "tests", "data", "golden.json.gz")


def jv(value):
    """a codec value as JSON: struct keys as decimal strings, reals as {"f32": bits hex}, polymorphic / command dicts kept"""
    if isinstance(value, dict):
        return {str(k): jv(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [jv(v) for v in value]
    if isinstance(value, float):
        return {"f32": "%08x" % struct.unpack(">I", struct.pack(">f", value))[0]}
    return value


def main():
    codec = actor_commands.Codec()
    h = ah_ref.Host(codec)
    rng = random.Random(41375)
    cases = []

    def add(builder, args, out):
        cases.append({"builder": builder, "args": args, "hex": bytes(out).hex()})

    # ---- kind 4 join_result: echo of a join_request ----
    for i in range(6):
        machine = bytes(rng.getrandbits(8) for _ in range(8))
        req_value = {0: rng.getrandbits(32), 8: rng.getrandbits(64),
                     0x10: {0: ah_ref.byte_array(machine), 8: ah_ref.byte_array(bytes(rng.getrandbits(8) for _ in range(8))),
                            0x10: rng.getrandbits(40), 0x18: rng.getrandbits(40), 0x20: rng.getrandbits(64)},
                     0xF2: rng.getrandbits(4)}
        if i % 2:
            req_value = codec.to_value(ah_ref.JOIN_REQUEST, *ws_codec.random_image(codec, ah_ref.JOIN_REQUEST, rng))
        req = h.encode(ah_ref.JOIN_REQUEST, req_value)
        kw = dict(result=[0, 0, 1, 0, 2, 0][i], host_name=[b"", b"destiny_re_local_host", b"x", b"frontier", b"a" * 127, b"h"][i],
                  epoch=[1, 5, 0, 255, 2, 1][i], activity_time=[0, 10, 12345, -1, 7, 0][i],
                  window_a_ms=[2000, 1000, 2000, 65535, 0, 2000][i], window_b_ms=[2000, 3000, 2000, 1, 0, 2000][i],
                  u32_17c=[0, 0, 7, 0xFFFFFFFF, 0, 0][i], s32_180=[0, -5, 0, 0, 1, 0][i], u32_184=[0, 0, 0, 9, 0, 0][i],
                  u32_194=0)   # (nonzero lands at +0x192 in ah_ref: ">IiIiBxHHI" has no padding; NOTES_W3 W3-3)
        out = h.join_result(req, **kw)
        add("join_result", dict(kw, request=req.hex(), host_name=kw["host_name"].hex()), out)

    # ---- kind 0 entity_slots_allocated ----
    add("entity_slots_allocated", {"slots": None}, h.entity_slots_allocated())
    add("entity_slots_allocated", {"slots": []}, h.entity_slots_allocated([]))
    for _ in range(4):
        s = sorted(rng.sample(range(12288), rng.randint(1, 600)))
        add("entity_slots_allocated", {"slots": s}, h.entity_slots_allocated(s))
    add("entity_slots_allocated", {"slots": list(range(0, 480)) + list(range(492, 512))},
        h.entity_slots_allocated(list(range(0, 480)) + list(range(492, 512))))

    # ---- kind 2 world_globals_state ----
    for tick, valid in ((100.0, 1), (50.5, 0), (33.333, 1), (0.0, 1)):
        add("world_globals_state", {"tick_ms": tick, "valid": valid}, h.world_globals_state(tick, valid))

    # ---- kind 1 global_activity_state ----
    for i in range(5):
        n = [22, 1, 64, 13, 0][i]
        states = [rng.choice([-1, 0, 0, 1, 2]) for _ in range(n)]
        kw = dict(activity_index=[161, -1, 7, 32767, 0][i], valid=[1, 1, 0, 1, 1][i], scenario=[1, 1, 0, 1, 0][i],
                  draining=[0, 1, 0, 0, 0][i], instance=[0, 5, 0xFFFFFFFFFFFFFFFF, 3, 0][i], s32_54=[0, 8, -1, 120, 0][i],
                  u32_58=0, u32_5c=0, world_valid=[1, 0, 1, 1, 1][i], world_u32=[0, 3, 0, 0, 1][i], world_flag=[0, 1, 0, 0, 0][i],
                  server_time=[0, 1790000000, 0, 5, 0][i], s16_992=[-1, 0, -1, 4, -1][i],
                  family_checksum=[None, 0x1234, None, 0, None][i], activity_checksum=[0xCAFEBABE, None, 0x0BADF00D, 1, None][i])
        name = [b"act_cosmo_m0_highway", b"x", b"a" * 39, b"city_tower_default1", b""][i]
        out = h.global_activity_state(name, states, **kw)
        add("global_activity_state", dict(kw, name=name.hex(), bubble_states=states), out)

    # ---- kind 1 with the activity's named settings (XeniaDestiny server/handlers/activity_settings_x360.py world_list) ----
    sys.path.insert(0, os.path.join(REPO, "XeniaDestiny", "server", "handlers"))
    import activity_settings_x360 as settings_mod

    class WithSettings(ah_ref.Host):
        def encode(self, handle, value, presence_bit=False, _entries=None):
            if handle == 0x80800E76 and self.entries:
                value[0][0x60][0x10] = settings_mod.world_list(self.entries)
            return super().encode(handle, value, presence_bit=presence_bit)

    for entries in ([{"hash": "7C28580C", "type": "real32", "value": -1.0}, {"hash": 0x1234, "type": "bool", "value": 1},
                     {"hash": "0BADF00D", "type": "s32", "value": -7}, {"hash": 1, "type": "u32", "value": 0xFFFFFFFF}],
                    [{"hash": rng.getrandbits(32), "type": t, "value": rng.randint(0, 1) if t == "bool" else rng.randint(-50, 50)}
                     for t in (rng.choice(["bool", "real32", "s32", "u32"]) for _ in range(50))]):
        # (a bool setting is sent as its bit 0: a settings file value of 2 would go out as false; NOTES_W3 W3-9)
        hs = WithSettings(codec)
        hs.entries = entries
        out = hs.global_activity_state(b"cosmo_portal_1", [0] * 22, activity_index=10, s32_54=160, u32_5c=0x60BF5C22)
        norm = [{"hash": int(e["hash"], 16) if isinstance(e["hash"], str) else e["hash"], "type": e["type"], "value": e["value"]}
                for e in entries]
        add("global_activity_state", dict(name=b"cosmo_portal_1".hex(), bubble_states=[0] * 22, activity_index=10, valid=1, scenario=1,
                                          draining=0, instance=0, s32_54=160, u32_58=0, u32_5c=0x60BF5C22, world_valid=1, world_u32=0,
                                          world_flag=0, server_time=0, s16_992=-1, family_checksum=None, activity_checksum=None,
                                          settings=norm), out)

    # ---- kind 42 advance_replication_epoch (activityhost._epoch_lockstep) ----
    for n in (0, 1, 2, 255):
        add("advance_replication_epoch", {"sequence": n}, h.encode_image(ah_ref.H2C_DEF[42], bytes([n])))

    # ---- kind 11 replicate_membership ----
    def identity():
        return bytes(rng.getrandbits(8) for _ in range(0x28))

    def record():
        image, flags = ws_codec.random_image(codec, 0x80800C56, rng)
        return codec.to_value(0x80800C56, image, flags)

    add("replicate_membership", {"generation": 2, "members": {}, "epoch": None, "masks": [1, 1, 1]},
        h.replicate_membership(2, {}, epoch=None, masks=(1, 1, 1)))
    ident = identity()
    add("replicate_membership", {"generation": 1, "members": {"0": ident.hex()}, "epoch": 1},
        h.replicate_membership(1, {0: ident}, epoch=1))
    for i in range(10):
        members = {k: identity() for k in rng.sample(range(20), rng.randint(1, 6))}
        rows = []
        for _ in range(rng.randint(0, 8 if i != 9 else 40)):
            row = {"id": rng.randint(0, 64 * 8 - 1), "ack": {str(m): rng.randint(0, 255) for m in rng.sample(sorted(members), rng.randint(0, len(members)))}}
            if rng.random() < 0.3:
                row.update(kind=rng.randint(-1, 2), sequence=rng.randint(0, 255), state=rng.randint(-1, 2), member=rng.randint(-1, 19))
            rows.append(row)
        client_data = {k: record() for k in members if rng.random() < 0.6} or None
        tr = None
        if rng.random() < 0.5:
            tr = {"state": rng.choice([1, 2, 3, 0]), "sync": rng.randint(0, 255), "bubble": rng.randint(0, 511)}
            if rng.random() < 0.5:
                tr["zone"] = rng.getrandbits(32)
        masks = None if rng.random() < 0.5 else [rng.getrandbits(20) for _ in range(3)]
        epoch = rng.randint(0, 255)
        block_byte = None if rng.random() < 0.7 else rng.randint(-1, 6)
        mm = None if rng.random() < 0.6 else bytes(rng.getrandbits(8) for _ in range(8))
        host = h
        if mm is not None:          # sre_server/activityhost._MMHost: +0x5020 (block +0x21D8) = the matchmaking host's machine
            class MM(ah_ref.Host):
                def encode(self, handle, value, presence_bit=False, _mm=mm):
                    if handle == ah_ref.MEMBERSHIP and isinstance(value.get(0x2E48), dict):
                        value[0x2E48][0x21D8] = {j: b for j, b in enumerate(_mm)}
                    return super().encode(handle, value, presence_bit=presence_bit)
            host = MM(codec)
        out = host.replicate_membership(rng.randint(0, 0xFFFFFFFF), members, epoch=epoch, second=rng.choice([1, 0, 7]),
                                        masks=masks, rows=rows or None, client_data=client_data, transfer_request=tr,
                                        block_byte=block_byte)
        gen = (int.from_bytes(out[:5], "big") >> 7) & 0xFFFFFFFF
        second = None
        args = {"generation": gen, "members": {str(k): v.hex() for k, v in members.items()}, "epoch": epoch, "masks": masks,
                "rows": rows or None, "client_data": {str(k): jv(v) for k, v in client_data.items()} if client_data else None,
                "transfer_request": tr, "block_byte": block_byte, "mm_host": mm.hex() if mm else None}
        # (the second member +4 is read back from the image below: the builder took it from rng)
        img, _f, _v = h.decode(ah_ref.MEMBERSHIP, out, presence_bit=True)
        second = struct.unpack_from(">I", img, 4)[0]
        args["second"] = second
        add("replicate_membership", args, out)

    # BT2-T5 (activityhost._membership_body): the receiver's copy of another member's record carries the order's sync at +0xB8 +0x141
    import copy
    ident0, ident1 = identity(), identity()
    rec0 = {0xB8: {0x140: 2, 0x141: 1, 0x142: 4}}
    rec1 = record()
    rec1.setdefault(0xB8, {})
    if not isinstance(rec1[0xB8], dict):
        rec1[0xB8] = {}
    sent1 = copy.deepcopy(rec1)
    sent1[0xB8][0x141] = 9
    out = h.replicate_membership(5, {0: ident0, 1: ident1}, epoch=1, client_data={0: rec0, 1: sent1},
                                 transfer_request={"state": 1, "sync": 9, "bubble": 56})
    add("replicate_membership", {"generation": 5, "members": {"0": ident0.hex(), "1": ident1.hex()}, "epoch": 1, "masks": None,
                                 "rows": None, "client_data": {"0": jv(rec0), "1": jv(rec1)}, "sync_override": {"1": 9},
                                 "transfer_request": {"state": 1, "sync": 9, "bubble": 56}, "block_byte": None, "mm_host": None}, out)

    # ---- authority table + sensor_auth_update ----
    add("sensor_auth_update", {"epoch": 1, "activity_time": 130, "table": None, "promote": [], "snapshot": False, "rows": []},
        h.sensor_auth_update(1, 130))
    for i in range(8):
        count = rng.choice([None, 22, 13, 64, 0])
        entries = {}
        for b in rng.sample(range(65), rng.randint(0, 12)):
            entries[b] = (bytes(rng.getrandbits(8) for _ in range(8)) if rng.random() < 0.8 else None,
                          rng.randint(0, 0xFFFF) if rng.random() < 0.8 else None, rng.random() < 0.2)
        promote = sorted(rng.sample(range(65), rng.randint(0, 10)))
        table = h.authority_table(count, entries)
        epoch, when = rng.randint(0, 255), rng.getrandbits(32)
        out = h.sensor_auth_update(epoch, when, table=table, promote=promote, snapshot=bool(i % 2))
        add("sensor_auth_update", {"epoch": epoch, "activity_time": when, "snapshot": bool(i % 2), "promote": promote,
                                   "table": {"bubble_count": count,
                                             "entries": {str(b): [m.hex() if m else None, s, bool(f)] for b, (m, s, f) in entries.items()}},
                                   "rows": []}, out)

    # ---- sensor rows: one per body builder ----
    def row(slot, auth, value, reset=True, sense=None):
        payload = h.auth_payload(auth, value=value, reset=reset, sense=sense)
        return payload

    rows_cases = []
    lt = h.lifetime_body(3)
    rows_cases.append(("lifetime", {"state": 3}, ah_ref.LIFETIME_AUTH, lt))
    rows_cases.append(("lifetime", {"state": 4, "flag": 1, "time_of_day": 0.729, "x984": 120, "x988": 0x12345678},
                       ah_ref.LIFETIME_AUTH, h.lifetime_body(4, flag=1, time_of_day=0.729, x984=120, x988=0x12345678)))
    rows_cases.append(("lifetime", {"state": 7, "s32_4": -3, "u32_8": 9, "s32_c": 11}, ah_ref.LIFETIME_AUTH,
                       h.lifetime_body(7, s32_4=-3, u32_8=9, s32_c=11)))
    pid = bytes(range(0x18, 0x20))
    rows_cases.append(("player", {"player_id": pid.hex(), "faction": 0, "assigned": 1, "bubble": 0}, ah_ref.PLAYER_AUTH,
                       h.player_sensor_body(pid, faction=0, assigned=1, bubble=0)))
    rows_cases.append(("player", {"player_id": pid.hex(), "faction": -1, "assigned": 0, "bubble": 14, "ready": 0, "has_object": 1,
                                  "u32_4": 77, "u8_20": 3}, ah_ref.PLAYER_AUTH,
                       h.player_sensor_body(pid, faction=-1, assigned=0, bubble=14, ready=0, has_object=1, u32_4=77, u8_20=3)))
    rows_cases.append(("squad", {"counts": [3, 0, 2], "generation": 5}, ah_ref.SQUAD_AUTH, h.squad_body([3, 0, 2], generation=5)))
    rows_cases.append(("squad", {"counts": None, "generation": None, "location": [None, -1, -1], "x4c": 1}, ah_ref.SQUAD_AUTH,
                       h.squad_body(None, generation=None, location=(None, -1, -1), x4c=1)))
    rows_cases.append(("squad", {"counts": [1, 2, 3, 4, 5, 6, 7, 8], "generation": 2, "mode": 1, "hold": 3, "ai_setting": 2,
                                 "location": [[0xD7F68DA0, 1, 29], 4, 5], "hashes": [0x11, 0xFFFFFFFF], "seed": 123456789},
                       ah_ref.SQUAD_AUTH,
                       h.squad_body([1, 2, 3, 4, 5, 6, 7, 8], generation=2, mode=1, hold=3, ai_setting=2,
                                    location=({0: 0xD7F68DA0, 4: 1, 6: 29}, 4, 5), hashes=[0x11, 0xFFFFFFFF], seed=123456789)))
    rows_cases.append(("actor", {"spawn": True, "generation": 2}, ah_ref.ACTOR_AUTH, h.actor_body(True, generation=2)))
    wait = ws_codec.dequantize_real(6, 0.0, 511.75, 11)
    cl = actor_commands.command_list(5, [actor_commands.go_to_node(0xD7F68DA0, 117, n, wait=(wait if n == 2 else None))
                                         for n in range(4)] + [{"kind": 4, "condition": 0}])
    rows_cases.append(("actor", {"spawn": False, "generation": 3, "hold": 1, "mode": 1, "commands": jv(cl)}, ah_ref.ACTOR_AUTH,
                       h.actor_body(False, generation=3, hold=1, mode=1, extra={0x90: cl})))
    rows_cases.append(("object", {"exists": True, "generation": 3}, ah_ref.OBJECT_AUTH, h.object_body(True, generation=3)))
    recs = [h.device_record(), h.device_record(switch=1.0), h.device_record(switch=0.5, serial=4, snap=True, a=0.25)]
    rows_cases.append(("object", {"exists": False, "generation": 9, "reference": [0xFC0E45A3, 4, 11],
                                  "records": [{}, {"switch": 1.0}, {"switch": 0.5, "serial": 4, "snap": True, "a": 0.25}]},
                       ah_ref.OBJECT_AUTH, h.object_body(False, generation=9, reference={0: 0xFC0E45A3, 4: 4, 6: 11}, records=recs)))
    rows_cases.append(("sequence", {"start": 477, "serial": 2, "variants": [[0x1234, 5]]}, ah_ref.SEQUENCE_AUTH,
                       h.sequence_body(477, serial=2, variants=[(0x1234, 5)])))
    rows_cases.append(("sequence", {"start": 0, "serial": 255}, ah_ref.SEQUENCE_AUTH, h.sequence_body(0, serial=255)))
    rows_cases.append(("player_objective", {"state": 1}, ah_ref.PLAYER_OBJECTIVE_AUTH, h.player_objective_body(1)))
    rows_cases.append(("player_objective", {"state": 3, "players": 5, "reference": [1, 32, 0], "target": [2, 1, 4], "progress": 7},
                       ah_ref.PLAYER_OBJECTIVE_AUTH,
                       h.player_objective_body(3, players=5, reference={0: 1, 4: 32, 6: 0}, target={0: 2, 4: 1, 6: 4}, progress=7)))
    rows_cases.append(("trigger", {"armed": True, "since": 1}, ah_ref.TRIGGER_AUTH, h.trigger_body(True, 1)))
    rows_cases.append(("trigger", {"armed": False, "since": 99}, ah_ref.TRIGGER_AUTH, h.trigger_body(False, 99)))
    rows_cases.append(("cinematic", {"start": 40, "serial": 2, "playing": True, "team": -1}, ah_ref.CINEMATIC_AUTH,
                       h.cinematic_body(40, serial=2)))
    rows_cases.append(("cinematic", {"start": 41, "serial": 3, "playing": False, "team": 1}, ah_ref.CINEMATIC_AUTH,
                       h.cinematic_body(41, serial=3, playing=False, team=1)))
    for name, args, auth, value in rows_cases:
        for reset, sense in ((True, None), (False, False), (True, False)):
            p = h.auth_payload(auth, value=value, reset=reset, sense=sense)
            cases.append({"builder": "auth_payload", "args": dict(args, body=name, auth=auth, reset=reset, sense=sense),
                          "bits": p.nbits, "hex": p.getvalue().hex()})
    # payload variants: no Auth state, reset only, a sense part with a body
    for auth, reset, sense in ((None, True, False), (ah_ref.LIFETIME_AUTH, True, None), (0x80800D31, False, False)):
        p = h.auth_payload(auth, value=None, reset=reset, sense=sense)
        cases.append({"builder": "auth_payload", "args": {"body": None, "auth": auth, "reset": reset, "sense": sense},
                      "bits": p.nbits, "hex": p.getvalue().hex()})
    sv = {0: 5, 0xC: 3, 0x14: 2, 0x18: {0: 3, 4: [3, 0, 2]}}
    p = h.auth_payload(ah_ref.SQUAD_AUTH, value=h.squad_body([1]), reset=True, sense=(ah_ref.SQUAD_SENSE, sv, True, False, 77))
    cases.append({"builder": "auth_payload", "args": {"body": "squad", "counts": [1], "generation": 1, "auth": ah_ref.SQUAD_AUTH,
                                                      "reset": True, "sense": {"handle": ah_ref.SQUAD_SENSE, "value": jv(sv),
                                                                                "flag": True, "reset": False, "sequence": 77}},
                  "bits": p.nbits, "hex": p.getvalue().hex()})

    # ---- sensor_auth_update with rows (snapshot_rows over a slot list) ----
    slots = [{"bundle": "4786C0E0", "type": 16, "index": 3, "bubble": -1, "auth": "808008A3", "sense": None},
             {"bundle": "3C2F5ED5", "type": 1, "index": 1, "bubble": 14, "auth": "8080071E", "sense": "80800357"},
             {"bundle": "3C2F5ED5", "type": 1, "index": 2, "bubble": 3, "auth": "8080071E", "sense": None},
             {"bundle": "3C2F5ED5", "type": 44, "index": 9, "bubble": 14, "record": False, "auth": None, "sense": None},
             {"bundle": "3C2F5ED5", "type": 4, "index": 5, "bubble": 200, "auth": "808007D9", "sense": "80800387"},
             {"bundle": "3C2F5ED5", "type": 2, "index": 6, "bubble": 14, "auth": None, "sense": "808005D9"},
             {"bundle": "3C2F5ED5", "type": 2, "index": 7, "bubble": None, "auth": "80800868", "sense": None}]
    bodies = {(0x4786C0E0, 16, 3): h.lifetime_body(3, time_of_day=0.5), (0x3C2F5ED5, 4, 5): h.object_body(True)}
    for bubble in (14, 3, None):
        rows = h.snapshot_rows(slots, bubble=bubble, bodies=bodies)
        out = h.sensor_auth_update(1, 477, rows=rows, snapshot=True)
        add("snapshot", {"slots": slots, "bubble": bubble, "epoch": 1, "activity_time": 477,
                         "bodies": [["4786C0E0", 16, 3, "lifetime", {"state": 3, "time_of_day": 0.5}],
                                    ["3C2F5ED5", 4, 5, "object", {"exists": True}]]}, out)

    # ---- kinds 23 / 24 (raw images) ----
    for i in range(4):
        mask = bytearray(0x600)
        for n in rng.sample(range(12288), rng.randint(0, 300)):
            mask[n >> 3] |= 0x80 >> (n & 7)
        epoch, owner = rng.randint(0, 255), rng.randint(-1, 6)
        claim = bytearray(0x608)
        claim[0] = epoch
        claim[4:0x604] = mask
        claim[0x604] = owner & 0xFF
        add("claim", {"epoch": epoch, "owner": owner, "mask": bytes(mask).hex()}, h.encode_image(ah_ref.H2C_DEF[23], bytes(claim)))
        purge = bytearray(0x604)
        purge[0] = owner & 0xFF
        purge[1] = epoch
        purge[4:0x604] = mask
        add("purge", {"epoch": epoch, "owner": owner, "mask": bytes(mask).hex()}, h.encode_image(ah_ref.H2C_DEF[24], bytes(purge)))

    # ---- client kinds: random images through the client's own presence rule (all optional members present) ----
    for kind, handle in sorted(ah_ref.C2H_DEF.items()):
        for j in range(3):
            try:
                image, flags = ws_codec.random_image(codec, handle, rng, p_absent=0.0 if j == 0 else 0.3)
                w = ws_codec.BitWriter()
                if kind in ah_ref.C2H_DELTA:
                    w.write(1, 1)
                codec.encode_image(handle, image, flags, w)
                body = w.getvalue()
                img, fl, value = h.decode_client(kind, body)
            except ws_codec.CodecError as exc:
                cases.append({"builder": "decode_client", "args": {"kind": kind}, "error": str(exc)})
                continue
            cases.append({"builder": "decode_client", "args": {"kind": kind}, "hex": body.hex(), "value": jv(value)})
    for body in ("00", "ee0000"):
        img, fl, value = h.decode_client(21, bytes.fromhex(body))
        cases.append({"builder": "decode_client", "args": {"kind": 21}, "hex": body, "value": jv(value)})

    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    import gzip
    with gzip.GzipFile(OUT, "wb", mtime=0) as gz, __import__("io").TextIOWrapper(gz) as fh:
        json.dump({"_comment": "golden vectors of destiny_re/tools/ah_ref.py (synthetic inputs, made-up ids); "
                               "regenerate with crates/frontier-ah/tools/golden.py", "cases": cases}, fh, indent=0)
    print("%d cases -> %s" % (len(cases), os.path.relpath(OUT)))


if __name__ == "__main__":
    main()
