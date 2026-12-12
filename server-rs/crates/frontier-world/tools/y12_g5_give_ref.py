#!/usr/bin/env python3
"""Y12 parity (AUDIT_A1 G5: chat_cmd_x360 /give + the gift ledger, delivered on the receiver's world tick). Runs the handler's own
find_item / give / deliver (XeniaDestiny/server/handlers/chat_cmd_x360.py) on the real catalog (destiny_re/game/arsenal.json) and
items.add_item, with a fixed clock, and records:
 - find_item for a set of queries (index, exact name, unique prefix, ambiguous, not givable, unknown, empty);
 - the ledger file after each give();
 - deliver() over fake world links (bucket space, own bucket full -> LOST ITEMS, both full -> waiting + retry, a second pass inside the
   retry, a self-gift, two gifts in one pass): the account before / after, the replies, the chat_gift lines, the ledger after.
Writes tests/data/y12_g5_give_ref.json; tests/y12_g5_give_ref.rs replays it through frontier_world::gifts and Session::gift_tick.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-world/tools/y12_g5_give_ref.py"""
import copy
import importlib.util
import json
import os
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
RE = os.path.join(ROOT, "destiny_re")
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g5_give_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(RE, "server"))
from sre_server import gamestate, items  # noqa: E402
from sre_server import worldserver as ws  # noqa: E402

spec = importlib.util.spec_from_file_location("xdr_y12_cc_give", os.path.join(XD, "server", "handlers", "chat_cmd_x360.py"))
cc = importlib.util.module_from_spec(spec)
sys.modules["xdr_y12_cc_give"] = cc
spec.loader.exec_module(cc)

ARSENAL = os.path.join(RE, "game", "arsenal.json")
SETTINGS = dict(ws.DEFAULTS, ws_arsenal_file=ARSENAL)
catalog, problem = items.catalog_for(SETTINGS)
assert problem is None, problem

NOW = [1_791_135_520.25]
st = cc._st()
st.clock = lambda: NOW[0]
st.catalog = catalog
st.settings = SETTINGS
TMP = tempfile.mkdtemp(prefix="y12give")
st.gifts_path = os.path.join(TMP, "chat_gifts_test.json")
LOGS, REPLIES = [], []
st.log = lambda note, **kw: LOGS.append({"note": note, **json.loads(json.dumps(kw, default=str))})
cc.reply = lambda x, text: REPLIES.append({"xuid": x, "text": text}) or 1
cc.name_of = lambda x: "Name%s" % str(x)[-2:]


def ledger():
    if not os.path.exists(st.gifts_path):
        return None
    return json.load(open(st.gifts_path))


# ---- find_item ----
finds = []
for q in ["1626", " 1626 ", "Alchemist Cast", "alchemist cast", "ALCHEMIST", "alch", "Gunslinger", "gun", "s", "Chatterwhite", "chatter",
          "0", "999999", "1", "no such thing here", "", "   ", "Bladedancer", "blade"]:
    try:
        i, n = cc.find_item(q)
        finds.append({"q": q, "ok": [i, n]})
    except cc.Refuse as r:
        finds.append({"q": q, "err": r.text, "code": r.code})

# ---- give ----
X, Y, ADM = "0009F10000000031", "0009F10000000032", "0009F10000000002"
gives = []
for by, to, idx, n in ((ADM, X, 1626, 2), (ADM, Y, 1626, 1), (X, X, 1626, 1)):
    NOW[0] += 1.37
    gid = cc.give(by, to, idx, cc.find_item(str(idx))[1], n)
    gives.append({"by": by, "to": to, "index": idx, "n": n, "now": NOW[0], "id": gid, "ledger": copy.deepcopy(ledger())})


# ---- deliver ----
class FakeWorld:
    def __init__(self, account, char):
        self.conn = type("C", (), {"character": char, "account": account})()
        self.saved, self.pushed = 0, []

    def _catalog(self, cfg, log):
        return catalog

    def _save(self, log):
        self.saved += 1

    def _items_push(self, account, char, changes, log, why):
        self.pushed.append(why)
        return [], []


def make(xuid, emblems, lost):
    acc_id = 0x0100000000000000 | int(xuid[-4:], 16)
    account = gamestate.Account(acc_id, bytes.fromhex(xuid) + bytes(8))
    cid = 0x0200000000000000 + int(xuid[-4:], 16) * 100 + emblems + lost
    char = {"id": cid, "class": 1, "race": 0, "gender": 0}
    account.characters.append(char)
    items.ensure_level(char, catalog)
    for i in [i for i in range(4000) if i != 1626 and catalog.item(i).get("bucket") == 25][:emblems]:
        items.add_item(account, char, catalog, i)
    filled = 0
    if lost:
        for i in range(4000):
            if filled >= lost:
                break
            if catalog.item(i).get("bucket") in (None,) or i == 1626:
                continue
            try:
                items.add_item(account, char, catalog, i, bucket=20, equip_slot=catalog.item(i).get("equip_slot"))
                filled += 1
            except (ValueError, KeyError, TypeError, items.BucketFull):
                break
    return account, char


delivers = []
CASES = [
    # (name, receiver, emblems in the bucket, lost items, [(by, index, n)], passes [(dt)])
    ("space", "0009F10000000041", 0, 0, [(ADM, 1626, 2)], [0.0]),
    ("own_full", "0009F10000000042", 10, 0, [(ADM, 1626, 1)], [0.0]),
    ("both_full_retry", "0009F10000000043", 10, 99, [(ADM, 1626, 2)], [0.0, 30.0, 61.0]),
    ("self_gift", "0009F10000000044", 0, 0, [("0009F10000000044", 1626, 1)], [0.0]),
    ("two_gifts", "0009F10000000045", 9, 0, [(ADM, 1626, 1), (Y, 1626, 2)], [0.0]),
]
for name, x, emblems, lost, gifts, passes in CASES:
    st.gifts = None
    st.gift_retry = {}
    st.gifts_path = os.path.join(TMP, "chat_gifts_%s.json" % name)
    account, char = make(x, emblems, lost)
    before = json.loads(json.dumps(account.to_json()))
    for by, idx, n in gifts:
        NOW[0] += 1.0
        cc.give(by, x, idx, catalog.item(idx).get("name"), n)
    led0 = copy.deepcopy(ledger())
    runs = []
    t0 = NOW[0]
    for dt in passes:
        NOW[0] = t0 + 2.0 + dt
        del LOGS[:]
        del REPLIES[:]
        w = FakeWorld(account, char)
        cc.deliver(w, SETTINGS, None)
        runs.append({"now": NOW[0], "account_after": json.loads(json.dumps(account.to_json())), "pushed": w.pushed, "saved": w.saved,
                     "replies": list(REPLIES), "logs": [l for l in LOGS if l["note"] == "chat_gift"], "ledger": copy.deepcopy(ledger()),
                     "retry": dict(st.gift_retry)})
    delivers.append({"name": name, "xuid": x, "cid": char["id"], "account_before": before, "ledger_before": led0, "runs": runs})

json.dump({"arsenal": ARSENAL, "tmp": TMP, "finds": finds, "gives": gives, "delivers": delivers}, open(OUT, "w"), indent=0, sort_keys=True)
print("wrote", OUT, len(finds), len(gives), len(delivers))
