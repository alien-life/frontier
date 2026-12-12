"""W1 (server-rs frontier-connect): reference outputs of the Python server's pre-world protocols, for tests/python_ref.rs.

Runs the real handlers (destiny_re/server + XeniaDestiny/server/handlers *_x360 overlays, read-only; nothing is written there)
on deterministic scenarios and writes the JSON the Rust tests replay. Standard library only.

    server-rs/tools/capped.sh python3 -I tests/tools/gen_python_ref.py tests/fixtures/python_ref.json
"""
import base64
import importlib.util
import json
import os
import random
import struct
import sys

ROOT = "/home/cats/Documents/Development/Destiny"
SRV = os.path.join(ROOT, "destiny_re", "server")
XH = os.path.join(ROOT, "XeniaDestiny", "server", "handlers")
sys.path.insert(0, SRV)
sys.dont_write_bytecode = True

from sre_server import aes, bap as framing, pb, registry, tlsutil, wire  # noqa: E402
from sre_server.rules import Request  # noqa: E402
import sre_server.server as core  # noqa: E402


def load(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class Clock:
    def __init__(self, t):
        self.t = float(t)

    def time(self):
        return self.t

    def monotonic(self):
        return self.t

    def sleep(self, d):
        self.t += d


def jsonable(v):
    if isinstance(v, float) and (v != v or v in (float("inf"), float("-inf"))):
        return {"_float": repr(v)}
    if isinstance(v, (bytes, bytearray)):
        return {"_bytes": bytes(v).hex()}
    if isinstance(v, dict):
        return {str(k): jsonable(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [jsonable(x) for x in v]
    return v


def capture():
    notes = []

    def log(name, **fields):
        notes.append([name, jsonable(fields)])
    return notes, log


OUT = {}
RULES = {r["name"]: r for r in json.load(open(os.path.join(SRV, "rules.json")))["rules"]}

# ---------------------------------------------------------------- BAP gateway (bap_x360.py over bap.py)
bapx = load(os.path.join(XH, "bap_x360.py"), "w1_bap_x360")
base = bapx._base()
ENV_AES, ENV_HMAC, TOKEN = bytes(range(16)), bytes(range(16, 32)), bytes(range(100, 132))
registry.put("bap_signon", TOKEN.hex(), {"aes_key": ENV_AES.hex(), "hmac_key": ENV_HMAC.hex(), "token": TOKEN.hex()})
GCM_KEY, NONCE, IV = bytes([7] * 16), bytes(range(40, 52)), bytes([9] * 16)
BAP_SETTINGS = {"gcm_key_hex": GCM_KEY.hex(), "gcm_nonce_hex": NONCE.hex(), "envelope_iv_hex": IV.hex(),
                "ws_enabled": False, "ah_enabled": False}


def inc(n):
    o = bytearray(n)
    for i in range(len(o)):
        o[i] = (o[i] + 1) & 0xFF
        if o[i]:
            break
    return bytes(o)


def bap_flow(name, settings, frames_fn):
    conn = {"identity": "0009F10000000002"}
    steps = []
    send_nonce = [NONCE[:11] + bytes([NONCE[11] ^ 1])]
    ident = [0]

    def plain(msg, payload=b"", ftype=2):
        inner = struct.pack(">HI", msg, ident[0]) + payload
        ident[0] += 1
        return struct.pack(">BBI", 1, ftype, len(inner)) + inner

    def enc(msg, payload=b"", corrupt=False):
        inner = struct.pack(">HI", msg, ident[0]) + payload
        c, t = aes.aes_gcm_encrypt(GCM_KEY, send_nonce[0], inner)
        if corrupt:
            t = bytes(16)
        else:
            send_nonce[0] = inc(send_nonce[0])
            ident[0] += 1
        return struct.pack(">BBI", 1, 1, 16 + len(c)) + t + c

    for raw in frames_fn(plain, enc):
        notes, log = capture()
        ftype, length = framing.parse_header(raw[:6])
        frame = framing.parse_payload(ftype, raw[6:6 + length])
        body = frame.pop("body")
        req = Request(transport="tcp", proto="bap", data=raw, body=body, bap=dict(frame, body=body), conn=conn, log=log, conn_id="t1")
        req.settings = dict(settings)
        res = bapx.handle(req)
        sends = [r["bytes"].hex() for r in res] if isinstance(res, list) else []
        steps.append({"in": raw.hex(), "sends": sends, "notes": notes})
    OUT.setdefault("bap", []).append({"name": name, "settings": settings, "steps": steps})


ERR_REPORT = pb.encode_message([{"field": 1, "type": "varint", "value": 2}, {"field": 4, "type": "message", "value": [
    {"field": 1, "type": "varint", "value": 6}, {"field": 2, "type": "message", "value": [
        {"field": 26, "type": "varint", "value": 27}, {"field": 27, "type": "varint", "value": 33},
        {"field": 14, "type": "varint", "value": 1800000000}]}]}])


def flow_gateway(plain, enc):
    hello = b"\x0a\x20" + TOKEN + b"\x10\x01"
    return [
        struct.pack(">BBI", 1, 1, 30) + bytes(range(30)),     # encrypted before the hello: undecodable
        plain(0x19, hello),
        enc(0x79), enc(0x12E, b"\x00\x24" + bytes(range(36)) + b"\x00\x02"), enc(0xFA),
        enc(0x12, struct.pack(">Q", 1)),
        enc(0x17, bytes.fromhex("000101ff0009000000d35771")),
        enc(0xAB, ERR_REPORT),
        enc(0xFA, corrupt=True), enc(0xFA),
        enc(0x0A, struct.pack(">H", 1501) + b"\x00"),
        enc(0x15, b"\x01\x02"), enc(0x17, bytes.fromhex("000101ff0009000000d35772")), enc(0xFA),
        enc(0x08, bytes(8) + b"\x01\x02"), enc(0x0A, b"\x05"),
        plain(0x79, b"", 0),
    ]


def flow_unknown_token(plain, enc):
    return [plain(0x19, b"\x0a\x20" + b"T" * 32 + b"\x10\x02"), enc(0x79), enc(0x06, struct.pack(">Q", 5))]


def flow_bad_hello(plain, enc):
    return [plain(0x19, b"\xff\xff"), enc(0x79)]


def flow_plain_first(plain, enc):
    return [plain(0x79, b"", 0), plain(0x12E, b"", 0), b"\x01\x02\x00\x00\x00\x03abc"]


bap_flow("gateway", BAP_SETTINGS, flow_gateway)
bap_flow("unknown_token_latest", BAP_SETTINGS, flow_unknown_token)
bap_flow("unknown_token_silence", dict(BAP_SETTINGS, unknown_token="silence"), flow_unknown_token)
bap_flow("bad_hello", BAP_SETTINGS, flow_bad_hello)
bap_flow("plain_before_hello", BAP_SETTINGS, flow_plain_first)
bap_flow("unordered_log_keys", dict(BAP_SETTINGS, ordered_replies=False, log_keys=True, encrypt_replies=False), flow_gateway)

# ---------------------------------------------------------------- the 360 lobby
lx = load(os.path.join(XH, "lobby_x360.py"), "w1_lobby_x360")
lbase = lx._base()
clock = Clock(1000.0)
lx.time = clock
lx._find_answer.__defaults__ = (clock.sleep, clock.time, None)
LOBBY_SETTINGS = dict(RULES["demonware-lobby"]["settings"])
LOBBY_SETTINGS.update({"find_sessions": "others", "find_match": "activity", "find_wait": 15, "find_tiebreak": True,
                       "session_ids": "global"})


def tb(b):
    return b"\x13\x08" + struct.pack("<I", len(b)) + b


def u32(v):
    return b"\x08" + struct.pack("<I", v)


def game_part(act, tag):
    return tb(bytes([tag]) * 80) + u32(act) + b"\x10Guardian\x00"


def fr(body, enc=0, kind=None):
    payload = bytes([enc]) + (bytes([kind]) if kind is not None else b"") + body
    return struct.pack("<I", len(payload)) + payload


def task(service, t, args=b""):
    return bytes([service, 3, t]) + args


HEADER = struct.pack("<II", 200, 0x10000)
SID1 = bytes.fromhex("0500000000000001")
events = [
    (1000, "L1", "AAAA000000000001", "data", HEADER),
    (1001, "L1", None, "data", fr(task(0x8A, 1, tb(b"\xa1" * 36) + u32(1) + u32(2) + tb(game_part(40, 1))))),
    (1002, "L2", "BBBB000000000002", "data", HEADER + fr(task(0x8A, 1, tb(b"\xa2" * 36) + u32(3) + u32(4) + tb(game_part(40, 2))))),
    (1003, "L2", None, "data", fr(task(0x8A, 5, u32(16)))),
    (1020, "L1", None, "data", fr(task(0x8A, 2, b"\x10s\x00" + tb(SID1) + tb(b"\xb1" * 36) + u32(1) + u32(2) + tb(game_part(40, 1))))),
    (1021, "L2", None, "data", fr(task(0x8A, 5, u32(16)))),
    (1022, "L1", None, "data", fr(task(0x8A, 5, u32(16)))),
    (1022.5, "L1", None, "data", b"\x00\x00\x00\x00" + fr(task(0x1C, 4, u32(9))) + fr(b"\x01\x02", enc=1)
     + fr(b"\x00\x01hello", kind=7) + fr(task(0x8A, 9), kind=0x86) + b"\x01\x00\x00\x00\x00"),
    (1023, "L3", "BBBB000000000002", "data", HEADER),
    (1023.5, "L5", "CCCC000000000003", "data", HEADER + fr(task(0x8A, 1, tb(b"\xa5" * 36) + u32(5) + u32(6) + tb(game_part(46, 5))))
     + fr(task(0x8A, 5, u32(16)))),
    (1024, "L1", None, "data", fr(task(0x8A, 3, tb(SID1)))),
    (1025, "L1", None, "close", b""),
    (1026, "L4", None, "data", HEADER + struct.pack("<I", 0x200000) + b"xx"),
    (1027, "L4", None, "data", b"more"),
    (1028, "L6", None, "data", b"\x01\x02\x03"),
]
conns = {}
lsteps = []
for t, cid, owner, ev, data in events:
    clock.t = max(clock.t, float(t))
    t_used = clock.t
    store = conns.setdefault(cid, {})
    if owner:
        store["identity"] = owner
    notes, log = capture()
    req = Request(transport="tcp", proto="raw", event=ev, data=data, conn=store, conn_id=cid, peer=("10.0.0.%s" % cid[1], 1), log=log)
    req.settings = dict(LOBBY_SETTINGS)
    res = lx.handle(req)
    sends = [r["bytes"].hex() for r in res] if isinstance(res, list) else []
    lsteps.append({"t": t_used, "conn": cid, "owner": owner, "event": ev, "in": data.hex(),
                   "result": res if isinstance(res, str) or res is None else "frames", "sends": sends, "notes": notes, "t_after": clock.t})
OUT["lobby_x360"] = {"settings": LOBBY_SETTINGS, "steps": lsteps}

# ---------------------------------------------------------------- HTTP: sign-on, auth, manifest
sx = load(os.path.join(XH, "signon_x360.py"), "w1_signon_x360")
pclock = Clock(1793064097)
pb.time = pclock
SIGNON_SETTINGS = dict(RULES["signon"]["settings"])
PROD_BODY = bytes.fromhex("080112001a02656e2a0f34313334352d332d31323133323435321834313337352e31342e30372e30332e313530312e6c697665380068c3e6b2dbcdd9f0f0d8017a0a828080800e818080800e8a01126e6f7274685f616d65726963615f646973639a0102656e")


def http_req(method, target, headers, body, host="", ip="198.18.0.1", port=443):
    path, _, query = target.partition("?")
    h = {k.lower(): v for k, v in headers}
    hh = h.get("host", "").rsplit(":", 1)[0] if h.get("host") else ""
    return Request(transport="tcp", proto="http", host=hh or host, ip=ip, port=port, method=method, path=path,
                   query=query, target=target, headers=h, body=body, data=b"")


class FakeRules:
    base_dir = SRV


def response_bytes(spec, method, close):
    core.email.utils.formatdate = lambda *a, **k: "Tue, 27 Oct 2026 01:21:37 GMT"
    raw, _status, _headers, _body = core.Server._http_response(type("S", (), {"rules": FakeRules})(), spec, method, close)
    return raw.hex()


sign = []
for name, extra, headers, port in [
    ("prod_slots", {"xdr_mm_slots": [[45, 2, 0], [44, 2, 0], [292, 2, 0], [386, 2, 0], [0, 0, 15]]},
     [("Host", "www6.signon.gravityshavings.net"), ("Content-Length", "102")], 443),
    ("no_slots", {}, [("Host", "www4.signon.deadorbit.net:8080")], 8080),
    ("no_engine_config", {"engine_config": False}, [], 80),
    ("fixed_url_no_timeouts", {"manifest_url": "http://x/y.pb", "manifest_guid": "G-1", "timeouts_ms": None, "config_id": 7,
                               "config_version": 3}, [("Host", "h")], 80),
    ("bad_slots", {"xdr_mm_slots": [[1, 30, 0], {"row": 2, "quorum": 1}, [1], [1, 2, 3], [4], [5], [6], [7], [8]]}, [("Host", "h")], 80),
    ("dict_slots", {"xdr_mm_slots": [{"row": 46, "quorum": 4, "timeout_s": 20}]}, [("Host", "h")], 0),
]:
    notes, log = capture()
    req = http_req("POST", "/SignOn?platform=xenon&build=41375.14.07.03.1501.live", headers, PROD_BODY,
                   host="www6.signon.gravityshavings.net", port=port)
    req.log = log
    req.settings = dict(SIGNON_SETTINGS, **extra)
    res = sx.handle(req)
    sign.append({"name": name, "settings": req.settings, "headers": headers, "port": port, "now": pclock.t,
                 "body": res["body_bytes"].hex(), "status": res["status"], "notes": notes,
                 "response_bytes": response_bytes(res, "POST", False)})
OUT["signon"] = {"random": {k: v.hex() for k, v in pb._RANDOM.items()}, "request_body": PROD_BODY.hex(),
                 "manifest_file": os.path.join(ROOT, "destiny_re", "game", "manifest", "manifest_en.pb"), "cases": sign}

ax = load(os.path.join(XH, "auth_x360.py"), "w1_auth_x360")
AUTH_BASE = dict(RULES["demonware-auth"]["settings"])
X360_AUTH = dict(AUTH_BASE, auth_task=43, client_ticket_size=128, magic=0xEFBDADDE)
PROD_AUTH = b'{"extra_data": "{\\"version\\": \\"0\\"}", "title_id": "18407", "auth_task": "42", "iv_seed": "387389820"}'
tok = base64.b64encode(bytes(294)).decode()
PS3_AUTH = json.dumps({"extra_data": json.dumps({"token": tok}), "title_id": "5378", "auth_task": "18", "iv_seed": "110790112"}).encode()
auth = []
for name, settings, body in [
    ("x360_prod", X360_AUTH, PROD_AUTH),
    ("x360_dpi", dict(X360_AUTH, dpi="café \"q\""), PROD_AUTH),
    ("x360_off", dict(X360_AUTH, extra_data_x360=False), PROD_AUTH),
    ("ps3", dict(AUTH_BASE, magic=0x11223344, extra_data_x360=False), PS3_AUTH),
    ("ps3_fields", dict(AUTH_BASE, magic=0x11223344, session_key_hex="a1" * 24, ticket_title_id="echo", extra_data_x360=False,
                        ticket_username="Guardian_Selftest", ticket_user_id=77, ticket_type=3, iv_seed=5, auth_task="echo"), PS3_AUTH),
    ("unparsed", X360_AUTH, b"not json"),
    ("bad_extra", X360_AUTH, b'{"extra_data": "nope", "iv_seed": "3"}'),
    ("bad_iv_seed", X360_AUTH, b'{"iv_seed": "x"}'),
]:
    notes, log = capture()
    req = http_req("POST", "/auth/", [("Host", "panther-xbox360-auth3.prod.demonware.net")], body)
    req.log = log
    req.settings = dict(settings)
    try:
        res = ax.handle(req)
        auth.append({"name": name, "settings": settings, "body": body.hex(), "reply": res["body_bytes"].hex(), "notes": notes,
                     "response_bytes": response_bytes(res, "POST", True)})
    except Exception as exc:  # noqa: BLE001
        auth.append({"name": name, "settings": settings, "body": body.hex(), "error": repr(exc), "notes": notes})
OUT["auth"] = auth

mh = load(os.path.join(SRV, "handlers", "manifest.py"), "w1_manifest")
X360_FILE = os.path.join(ROOT, "XeniaDestiny", "server", "manifest", "manifest_en_x360.pb")
man = []
registry.put("manifest", "current", {"guid": "00000000-0000-4000-8000-000000000001", "url": "u"})
for name, settings in [
    ("x360_signon_guid", {"manifest_file": X360_FILE}),
    ("x360_file_guid", {"manifest_file": X360_FILE, "guid": "file"}),
    ("x360_fixed_guid_cid", {"manifest_file": X360_FILE, "guid": "ABC", "content_id": "0xD00000BB"}),
    ("missing", {"manifest_file": "/nonexistent/manifest.pb"}),
]:
    notes, log = capture()
    req = http_req("GET", "/content_manifest/manifest_en.pb?x=1", [("Host", "www6.signon.gravityshavings.net"), ("X-TransactionID", "0")], b"")
    req.log = log
    req.settings = dict(settings)
    res = mh.handle(req)
    man.append({"name": name, "settings": settings, "status": res["status"], "notes": notes,
                "body": (res.get("body_bytes") or res.get("body", "").encode()).hex(), "response_bytes": response_bytes(res, "GET", True)})
OUT["manifest"] = man

# ---------------------------------------------------------------- differential fuzz of the pure functions
rng = random.Random(41375)


def rnd(n):
    return bytes(rng.randrange(256) for _ in range(n))


def mutate(seed):
    b = bytearray(seed)
    for _ in range(rng.randrange(1, 4)):
        op = rng.randrange(3)
        if op == 0 and b:
            b[rng.randrange(len(b))] = rng.randrange(256)
        elif op == 1 and b:
            del b[rng.randrange(len(b)):]
        else:
            b.insert(rng.randrange(len(b) + 1), rng.randrange(256))
    return bytes(b)


fz = {}
seeds = [task(0x8A, 1, tb(b"\xa1" * 36) + u32(1) + u32(2) + tb(game_part(40, 1))), task(0x8A, 5, u32(16)),
         bytes([0x8A, 3, 2, 1, 1, 2, 0xFF, 3, 7, 5, 0xFE, 0xFF, 6, 1, 0, 7, 1, 2, 3, 4, 9]) + bytes(8) + b"\x0d\x00\x00\xc0\x3f\x0e" + bytes(8) + b"\x11ab\x00"]
fz["parse_task"] = []
for i in range(600):
    d = mutate(rng.choice(seeds)) if i % 3 else rnd(rng.randrange(0, 40))
    fz["parse_task"].append([d.hex(), jsonable(lbase["parse_task"](d))])
pb_seeds = [PROD_BODY, bytes.fromhex(sign[0]["body"]), pb.encode_message([{"field": 1, "type": "fixed64", "value": 5}, {"field": 2, "type": "fixed32", "value": 7}, {"field": 3, "type": "bytes", "hex": "0001"}])]
fz["try_decode"] = []
for i in range(500):
    d = mutate(rng.choice(pb_seeds)) if i % 2 else rnd(rng.randrange(0, 30))
    fz["try_decode"].append([d.hex(), jsonable(pb.try_decode(d))])
fz["identity"] = []
for i in range(300):
    d = mutate(rng.choice([b"SRX1 XUID 0009F10000000002\n", b"SRX1 XUID 0009f10000000002\nGET", b"SRX1 XUID 0009F1000000000\n"])) if i % 2 else rnd(rng.randrange(0, 70))
    r = wire.parse_identity(d)
    fz["identity"].append([d.hex(), {"xuid": r.xuid, "length": r.length} if isinstance(r, wire.Identity) else r])
fz["preamble"] = []
for i in range(300):
    d = mutate(rng.choice([wire.make_tcp_preamble("198.18.0.1", 443, "www6.signon.gravityshavings.net", 7), wire.make_tcp_preamble("198.19.0.1", 7500, "", 0)])) if i % 2 else rnd(rng.randrange(0, 50))
    r = wire.parse_tcp_preamble(d)
    fz["preamble"].append([d.hex(), {"ip": r.ip, "port": r.port, "host": r.host, "sock_id": r.sock_id, "length": r.length} if isinstance(r, wire.Preamble) else r])
fz["tls_bap"] = []
for i in range(300):
    d = mutate(rng.choice([b"\x16\x03\x01\x02\x00", b"\x80\x2e\x01\x03\x01", b"\x01\x02\x00\x00\x00\x2a"])) if i % 2 else rnd(rng.randrange(0, 8))
    fz["tls_bap"].append([d.hex(), tlsutil.looks_like_tls(d), tlsutil.hello_record_length(d), framing.looks_like_bap(d)])
fz["acct_ids"] = []
for i in range(300):
    d = mutate(rng.choice([bytes.fromhex("000101ff0009000000d35771"), bytes.fromhex("000201ff") + bytes(72), bytes.fromhex("000107ff") + b"Order".ljust(36, b"\0")]))
    r = base["parse_acct_ids"](d)
    fz["acct_ids"].append([d.hex(), [x.hex() for x in r] if r is not None else None])
fz["error_report"] = []
for i in range(300):
    d = mutate(ERR_REPORT) if i % 2 else rnd(rng.randrange(0, 30))
    r = base["client_error_report"](d)
    if r:
        r.pop("reason_name", None)
    fz["error_report"].append([d.hex(), r])
env_ok = base["envelope_seal"](ENV_AES, ENV_HMAC, IV, NONCE + GCM_KEY)
fz["envelope_open"] = []
for i in range(200):
    d = mutate(env_ok) if i % 4 else env_ok
    try:
        r = base["envelope_open"](ENV_AES, ENV_HMAC, d).hex()
    except ValueError as exc:
        r = {"error": str(exc)}
    fz["envelope_open"].append([d.hex(), r])
desc_seeds = [(0x19, b"\x0a\x20" + TOKEN + b"\x10\x01\x18\x05\x22\x02ab\x28\x01"), (0x12E, b"\x00\x24" + bytes(36) + b"\x00\x02"),
              (0x0A, b"\x05\xdd\x00"), (0x12, bytes(8)), (0x17, bytes.fromhex("000101ff0009000000d35771")), (0x10, bytes(8)), (0xAB, ERR_REPORT)]
fz["describe"] = []
for i in range(400):
    msg, seed = rng.choice(desc_seeds)
    d = mutate(seed) if i % 2 else seed
    fz["describe"].append([msg, d.hex(), jsonable(base["describe"](msg, d))])
fz["activity_of"] = []
for i in range(200):
    d = mutate(game_part(40, 1))
    fz["activity_of"].append([d.hex(), lx._activity_of(d)])
OUT["fuzz"] = fz

with open(sys.argv[1], "w") as f:
    json.dump(OUT, f, separators=(",", ":"))
print("written", sys.argv[1], os.path.getsize(sys.argv[1]), {k: len(v) for k, v in fz.items()})
