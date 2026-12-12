#!/usr/bin/env python3
"""DROP1 parity (research/playtest/pt_20261104/NOTES_DROP1.md): worldserver Engine._drop_fallback_tick, the drops nobody picked up within
ws_loot_drop_fallback seconds go into the inventory, which the Rust port had left out. Runs the Python's own tick on the real catalog
(destiny_re/game/arsenal.json, ws.DEFAULTS) with a fixed clock over a fake world link, and records per case and pass the account after
and the ws_item lines:
 - young_then_due: a drop at 30 s (nothing) and at 61 s (into the inventory, the entry cleared);
 - two_due: two drops past the limit, both delivered in one pass;
 - full: the drop's bucket is full: kept in the world, fallback_failed, and not tried again on the next pass;
 - unknown_item: an index the catalog does not know: refused, the entry dropped;
 - off: ws_loot_drop_fallback null: nothing happens.
Writes tests/data/drop1_fallback_ref.json; tests/drop1_fallback.rs replays it through Session::drop_fallback_tick.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-world/tools/drop1_fallback_ref.py"""
import copy
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
RE = os.path.join(ROOT, "destiny_re")
OUT = os.path.join(HERE, "..", "tests", "data", "drop1_fallback_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(RE, "server"))
from sre_server import gamestate, items  # noqa: E402
from sre_server import worldserver as ws  # noqa: E402

ARSENAL = os.path.join(RE, "game", "arsenal.json")
SETTINGS = dict(ws.DEFAULTS, ws_arsenal_file=ARSENAL)
catalog, problem = items.catalog_for(SETTINGS)
assert problem is None, problem

NOW = [1_793_825_963.25]
time.time = lambda: NOW[0]           # the tick, mark_pending_loot and add_pending_loot read time.time()
LOGS = []


def log(note, **kw):
    LOGS.append({"note": note, **json.loads(json.dumps(kw, default=str))})


class FakeWorld:
    """The parts of Engine that _drop_fallback_tick and _drop_to_inventory use (no family-4 snapshot: nothing is sent)."""

    def __init__(self, account, char):
        self.conn = type("C", (), {"character": char, "account": account})()
        self.saved, self.pushed = 0, []

    def _catalog(self, cfg, log_):
        return catalog

    def _save(self, log_):
        self.saved += 1

    def _items_push(self, account, char, changes, log_, why):
        self.pushed.append(why)
        return [], []

    def _loot_entries_push(self, char, entries, log_, why):
        self.pushed.append(why)
        return None, None

    _drop_to_inventory = ws.Engine._drop_to_inventory
    _drop_fallback_tick = ws.Engine._drop_fallback_tick


def make(xuid, fill_bucket=None):
    acc_id = 0x0100000000000000 | int(xuid[-4:], 16)
    account = gamestate.Account(acc_id, bytes.fromhex(xuid) + bytes(8))
    cid = 0x0200000000000000 + int(xuid[-4:], 16) * 100
    char = {"id": cid, "class": 1, "race": 0, "gender": 0}
    account.characters.append(char)
    items.ensure_level(char, catalog)
    if fill_bucket is not None:
        for i in range(4000):
            if catalog.item(i).get("bucket") != fill_bucket:
                continue
            try:
                items.add_item(account, char, catalog, i)
            except items.BucketFull:
                break
            except (ValueError, KeyError, TypeError):
                continue
    return account, char


def pend(char, index, age, serial, table="cosmo_boss_rasputin"):
    NOW_SAVE = NOW[0]
    NOW[0] = NOW_SAVE - age
    items.add_pending_loot(char, index, 1, {"serial": serial, "id": char["id"]}, table=table, name=catalog.item(index).get("name"))
    NOW[0] = NOW_SAVE


CASES = [
    # (name, xuid, cfg changes, bucket to fill, [(index, age at the first pass)], passes (seconds after the first))
    ("young_then_due", "0009F10000000051", {}, None, [(1983, 30.0)], [0.0, 31.0]),
    ("two_due", "0009F10000000052", {}, None, [(1983, 61.0), (1979, 120.0)], [0.0]),
    ("full", "0009F10000000053", {}, 3, [(1983, 75.0)], [0.0, 5.0]),
    ("unknown_item", "0009F10000000054", {}, None, [(39999, 90.0)], [0.0]),
    ("off", "0009F10000000055", {"ws_loot_drop_fallback": None}, None, [(1983, 300.0)], [0.0]),
]
cases = []
for name, x, cfg_changes, fill, drops, passes in CASES:
    NOW[0] = 1_793_825_963.25
    cfg = dict(SETTINGS, **cfg_changes)
    account, char = make(x, fill)
    for n, (index, age) in enumerate(drops):
        pend(char, index, age, 727729659 + n)
    before = json.loads(json.dumps(account.to_json()))
    t0 = NOW[0]
    runs = []
    for dt in passes:
        NOW[0] = t0 + dt
        del LOGS[:]
        w = FakeWorld(account, char)
        out = w._drop_fallback_tick(cfg, log)
        runs.append({"now": NOW[0], "account_after": json.loads(json.dumps(account.to_json())), "pushed": w.pushed, "saved": w.saved,
                     "outs": len(out), "logs": [l for l in LOGS if l["note"] == "ws_item"]})
    cases.append({"name": name, "xuid": x, "cid": char["id"], "cfg": cfg_changes, "account_before": before, "runs": runs})

json.dump({"arsenal": ARSENAL, "cases": cases}, open(OUT, "w"), indent=0, sort_keys=True)
print("wrote", OUT, len(cases))
for c in cases:
    print(c["name"], [(len(r["logs"]), [(l.get("request"), l.get("done"), l.get("kept_in_world")) for l in r["logs"]]) for r in c["runs"]])
