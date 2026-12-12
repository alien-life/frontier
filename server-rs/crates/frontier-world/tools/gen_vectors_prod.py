#!/usr/bin/env python3
"""X2: frontier-world's Python reference vectors under PROD's settings and handler stack: tests/data/py_vectors_prod.json.gz =
{"settings": the bap-gateway rule's settings (prod composition), "vectors": [{"name", "scenario", "result"}]}.

Runs inside tools/py_ref_prod.sh (bubblewrap: the composed paths /rpcs3/... resolve, handler state files go to a per-run dir):

    server-rs/tools/capped.sh crates/frontier-world/tools/py_ref_prod.sh replay_runs/x2_ref replay_runs/compose/settings_prod.txt \
        crates/frontier-world/tools/gen_vectors_prod.py [scenario name ...]
    cp replay_runs/x2_ref/py_vectors_prod.json.gz crates/frontier-world/tests/data/

Every scenario runs in its own Python process (the handlers keep process-wide state, as on a fresh server: the gate's Python starts
fresh too), with "handlers": true (py_ref.install_handlers) and cfg = the prod settings + the scenario's overrides. The Rust test
tests/parity_prod.rs loads the same settings (with /rpcs3 mapped to the repo) and compares every Out and the state file.
"""
import gzip
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import gen_vectors as gv  # noqa: E402  (py_ref's sys.path + fake clock, the request builders)

X = ["0009F1000000AB%02X" % i for i in range(16)]


def onboarding(st, session, xuid, klass, name):
    """the client's own order on prod (gate4 s000): 503, family 4, 206, families 0 / 2, 701, 501, 206, 702"""
    acc = gv.full_flow(st, session, xuid, klass=klass, name=name)
    st.add(session, "req", gv.req(702, {0: {0x20: {0x480: 0xB22417AE}}}), xuid)
    return acc


def scenarios():
    out = []
    for klass, label in ((1, "hunter"), (0, "titan"), (2, "warlock")):
        st = gv.Steps()
        acc = onboarding(st, 0, X[klass], klass, label)
        st.add(0, "req", gv.req(105, {0: 125}), X[klass])
        st.add(0, "req", gv.req(505, {}), X[klass])
        st.add(0, "req", gv.req(104, {}), X[klass])
        st.add(0, "close", "", X[klass])
        # a second login: the loadout merge, the ammo top-up, the shader and the handlers' passes on a character that exists
        st.add(1, "req", gv.login(X[klass]), X[klass])
        st.add(1, "sub", gv.sub(4, acc), X[klass])
        st.add(1, "req", gv.req(206, {0: 3, 8: acc}), X[klass])
        st.add(1, "sub", gv.sub(0, acc), X[klass])
        st.add(1, "sub", gv.sub(2, acc), X[klass])
        st.add(1, "req", gv.req(504, {0: gv.gen_char_id(acc, 0)}), X[klass])
        st.add(1, "req", gv.req(206, {0: 3, 8: acc}), X[klass])
        out.append(("prod_new_" + label, {}, None, st.steps))

    # kills on FR2 tables (fr2 kind_loot's post wrapper puts fr2_table / fr2_label on the squad_kill event; here the event carries them),
    # world drops picked up with 601 by the kill's nonce; seeded FR2 and loot generators (the Python's are unseeded on prod)
    seeded = {"xdr_fr2_seed": 99, "ws_loot_seed": 4242}
    for klass, label in ((1, "hunter"), (2, "warlock")):
        st = gv.Steps()
        x = X[8 + klass]
        acc = onboarding(st, 0, x, klass, label)
        cid = gv.gen_char_id(acc, 0)
        st.add(0, "req", gv.req(105, {0: 0}), x)
        st.add(0, "join_tick", "", x, activity=12)
        st.add(0, "join_tick", "", x, activity=12)                 # (sent once)
        kills = [("fr2:cosmo:standard", "fallen_vandal"), ("fr2:cosmo:fodder", "fallen_dreg"), ("fr2:cosmo:major", "fallen_captain"),
                 ("fr2:cosmo:standard", "hive_acolyte"), ("fr2:cosmo:fodder", "hive_thrall")] * 4
        for n, (table, unit) in enumerate(kills):
            nonce = {"serial": 1000 + n, "kind": 1, "id": cid}
            st.add(0, "loot", "", x, events=[{"source": "squad_kill", "slot": ["D7F68DA0", 1, 35], "count": 1, "alive": 2, "was": 3,
                                              "nonce": nonce, "fr2_table": table, "fr2_label": unit}])
            st.add(0, "req", gv.req(601, {0: 3, 8: {0: {0: nonce["serial"], 8: nonce["id"]}, 0x10: 0}}), x)
        st.add(0, "req", gv.req(505, {}), x)
        st.add(0, "close", "", x)
        out.append(("prod_loot_" + label, seeded, None, st.steps))

    # 403 / 404 / 801 / 802 on the loadout's items: unequip and equip the primary, node selects on the primary, an armour piece and
    # the subclass (earned progression prices them), refusals (not owned, no such node)
    for klass, label in ((1, "hunter"), (0, "titan")):
        st = gv.Steps()
        x = X[12 + klass]
        acc = onboarding(st, 0, x, klass, label)
        cid = gv.gen_char_id(acc, 0)
        base = ((cid & 0xFFFFFFFF) << 16) | 0x4000000000000001
        sub, helmet, primary = base, base + 1, base + 6
        st.add(0, "req", gv.req(404, {0: primary}), x)
        st.add(0, "req", gv.req(403, {0: primary}), x)
        st.add(0, "req", gv.req(404, {0: helmet}), x)
        st.add(0, "req", gv.req(403, {0: helmet}), x)
        for node in (1, 2, 3, 4, 5, 6, 7, 1, 2):
            st.add(0, "req", gv.req(801, {0: primary, 8: node}), x)
        for node in (1, 2, 3, 4, 5, 8):
            st.add(0, "req", gv.req(801, {0: helmet, 8: node}), x)
        for node in (0, 1, 2, 3, 20, 13):
            st.add(0, "req", gv.req(802, {0: sub, 8: node}), x)
        st.add(0, "req", gv.req(801, {0: base + 0x99, 8: 1}), x)
        st.add(0, "req", gv.req(801, {0: primary, 8: 40}), x)
        shader = base + 11                                          # (the 12th item: default_shader gives it after the loadout)
        st.add(0, "req", gv.req(405, {0: 27, 1: 27, 8: shader, 0x10: 3007, 0x14: 1}), x)   # into the vault: kept
        st.add(0, "req", gv.req(402, {0: {0: 1, 8: shader, 0x10: 3007}, 0x18: 1}), x)       # the last copy: kept
        st.add(0, "req", gv.req(405, {0: 21, 1: 20, 8: helmet, 0x10: 11, 0x14: 1}), x)       # the Postmaster's claim (nothing there)
        st.add(0, "req", gv.req(405, {0: 27, 1: 2, 8: primary, 0x10: 3159, 0x14: 1}), x)     # into the vault (worn: refused)
        st.add(0, "req", gv.req(505, {}), x)
        out.append(("prod_items_" + label, {}, None, st.steps))

    # econ_income: world events (xdr_events) posting income rows - Cosmodrome area boss / walker kills, public events, patrol
    # completions; repeated so the cooldowns and weekly limits act; reputation ranks
    st = gv.Steps()
    x = X[15]
    acc = onboarding(st, 0, x, 1, "earner")
    cid = gv.gen_char_id(acc, 0)
    st.add(0, "req", gv.req(105, {0: 0}), x)
    evs = [("boss_kill", {"character_id": cid, "boss": "cosmo_dreg_baron", "area": "steppes", "scenario": "cosmo_patrols_1"}),
           ("boss_kill", {"character_id": cid, "boss": "walker_steppes", "area": "steppes", "scenario": "cosmo_patrols_1"}),
           ("public_event", {"character_ids": [cid], "id": "defend_shack", "scenario": "cosmo_patrols_1", "bubble": 3, "result": "win",
                             "tier": "gold", "area": "steppes", "beat": "pe_end"}),
           ("activity_complete", {"character_id": cid, "activity": "patrol", "scenario": "cosmo_patrols_1", "beat": "patrol_done"})]
    for _ in range(6):
        for topic, fields in evs:
            st.add(0, "emit", "", x, topic=topic, fields=fields)
    st.add(0, "req", gv.req(505, {}), x)
    # two players: B follows A's family 2 (A creates its character, launches, B's tick sends the delta)
    st2 = gv.Steps()
    xa, xb = X[6], X[7]
    acc_a = gv.account_id_of(xa)
    st2.add(0, "req", gv.login(xa), xa)
    st2.add(0, "sub", gv.sub(4, acc_a), xa)
    st2.add(0, "req", gv.req(206, {0: 3, 8: acc_a}), xa)
    onboarding(st2, 1, xb, 0, "bee")
    st2.add(1, "sub", gv.sub(2, acc_a), xb)
    st2.add(1, "player_tick", "", xb)
    st2.add(0, "req", gv.create(0, 1, 1, "aye"), xa)
    st2.add(1, "player_tick", "", xb)
    st2.add(0, "join_tick", "", xa, activity=12)
    st2.add(1, "player_tick", "", xb)
    st2.add(1, "player_tick", "", xb)
    st2.add(0, "req", gv.req(702, {0: {0x20: {0x480: 0xB22417AE}}}), xa)     # (a save of A's state after the join)
    st2.add(1, "req", gv.req(305, {}), xb)                                       # the roster's inspect, then family 1 for A (PF1-2)
    st2.add(1, "sub", gv.sub(1, acc_a), xb)
    # family 7: B follows A's published fireteam session (worldserver _fireteam_tick)
    sess = lambda n: gv.req(702, {0: {0x20: {0x3F0: {0: {0: 3, 4: {0: n, 1: 2, 2: 3}}}}}})
    st2.add(1, "sub", gv.sub(7, acc_a), xb)
    st2.add(1, "fireteam_tick", "", xb)
    st2.add(0, "req", sess(1), xa)
    st2.add(1, "fireteam_tick", "", xb)
    st2.add(1, "fireteam_tick", "", xb)
    st2.add(0, "req", sess(5), xa)
    st2.add(1, "fireteam_tick", "", xb)
    out.append(("prod_follow", {}, None, st2.steps))
    out += vendor_scenarios()
    out += bounty_scenarios()
    out += x6_scenarios()
    out += x6b_scenarios()
    out += x8_scenarios()
    out += y10_scenarios()
    out += z2_scenarios()
    out.append(("prod_income", {"xdr_fr2_seed": 7, "ws_loot_seed": 77}, None, st.steps))
    return out


def give(st, session, xuid, stacks=(), items=(), flags=None, xp=None):
    """X2b fixture step (py_ref "give"): items into the character without a push"""
    st.add(session, "give", "", xuid)
    st.steps[-1].update({"stacks": [list(x) for x in stacks], "items": list(items), "flags": flags or {}, "xp": xp})


def buy(st, session, xuid, vendor, offer, when=1_800_000_000):
    st.add(session, "req", gv.req(901, {0: vendor, 2: offer, 8: when}), xuid)


def vendor_scenarios():
    """X2b: 901 / 903 under prod's handler stack (econ_vendor rules, fr2 tiered_decrypt / vendor_stage, tower weekly seed, bounties hooks)"""
    out = []
    seeded = {"xdr_fr2_seed": 5, "ws_loot_seed": 55, "x2_test_decrypt_seed": 31}
    for klass, label in ((1, "hunter"), (2, "warlock")):
        st = gv.Steps()
        x = X[4 + klass]
        acc = onboarding(st, 0, x, klass, label)
        cid = gv.gen_char_id(acc, 0)
        st.add(0, "req", gv.req(105, {0: 0}), x)
        # Cryptarch decrypts: second-set engrams of every kind and tier (1946 + kind base offset + tier)
        engrams = [1947, 1948, 1950, 1951, 1952, 1953, 1955, 1957, 1958, 1962, 1965, 1966, 1969, 1972, 1975, 1978]
        give(st, 0, x, stacks=[(899, 24000), (1642, 30), (1641, 12)], items=engrams)
        V = json.load(open(os.path.join(gv.py_ref.REPO, "destiny_re", "server", "vendors_disc.json")))
        cryptarch = {o["index"]: o for v in V["vendors"] if v["index"] == 19 for o in v["offers"]}
        by_price = {}
        for o in cryptarch.values():
            for c in o.get("costs") or []:
                by_price.setdefault(c["item_index"], o["index"])
        for e in engrams:
            if e in by_price:
                buy(st, 0, x, 19, by_price[e])
        buy(st, 0, x, 19, by_price.get(1947, 23))            # the engram is gone: refused (price)
        buy(st, 0, x, 26, 0)                                  # Arm Yourself (claim-once)
        buy(st, 0, x, 26, 1)                                  # a second claim: refused
        buy(st, 0, x, 24, 0)                                  # row 24: refused
        buy(st, 0, x, 7, 2)                                   # Alchemist Cast: reserved
        buy(st, 0, x, 7, 0)                                   # a shader for Glimmer
        # Special Orders (Eververse prices; not its Ghost shells 0 / 1: destiny_re/server's built-in shell rows are newer than the
        # stable tree the reference runs, NOTES_X2 X2-9)
        buy(st, 0, x, 13, 5)
        buy(st, 0, x, 13, 2)
        buy(st, 0, x, 13, 50)
        buy(st, 0, x, 13, 10)                                 # Helium short: refused (REL1-B NEED)
        st.add(0, "tick", "", x)
        buy(st, 0, x, 12 if klass == 2 else 11, 0)            # the mentor's field equipment (claim-once)
        buy(st, 0, x, 8, 0)                                   # a missive offer below level 20
        buy(st, 0, x, 99, 0)                                  # no such vendor
        buy(st, 0, x, 26, 8)                                  # a quest component offer (not held)
        buy(st, 0, x, 6, 4)
        buy(st, 0, x, 30, 7)
        buy(st, 0, x, 23, 30)
        buy(st, 0, x, 18, 5)
        # 903 sell: a stack and the decrypted gear
        st.add(0, "req", gv.req(903, {0: {0: 0, 8: 0, 0x10: 1642}, 0x18: 3, 0x1C: 13}), x)
        base = ((cid & 0xFFFFFFFF) << 16) | 0x4000000000000001
        st.add(0, "req", gv.req(903, {0: {0: 1, 8: base + 0x1C, 0x10: 0}, 0x18: 1, 0x1C: 13}), x)   # the first decrypt
        st.add(0, "req", gv.req(903, {0: {0: 1, 8: base + 6, 0x10: 0}, 0x18: 1, 0x1C: 13}), x)    # worn: refused
        st.add(0, "req", gv.req(505, {}), x)
        st.add(0, "close", "", x)
        out.append(("prod_vendor_" + label, seeded, None, st.steps))
    return out


def post(st, session, xuid, event):
    st.add(session, "post", "", xuid)
    st.steps[-1]["event"] = event


def x6_scenarios():
    """X6: the Crucible's WorldServer side (fr5_crucible's normalised stats push at a Crucible join / leave, fr5_fairplay's match-end
    reward posts) and raid_first's world-first emblem (raid_complete on the bus, delivered on each member's own world link)"""
    out = []
    st = gv.Steps()
    x = X[12]
    acc = onboarding(st, 0, x, 1, "hunter")
    st.add(0, "req", gv.req(105, {0: 0}), x)
    st.add(0, "join", "", x)
    st.steps[-1]["activity"] = 44                         # Rumble (normalised; not an Iron Banner playlist)
    st.add(0, "tick", "", x)                              # the forced family-0 push (None -> normalised)
    for result, tier in (("win", "full"), ("loss", "partial"), ("draw", "floor")):
        st.add(0, "crucible_reward", "", x)
        st.steps[-1]["fields"] = {"result": result, "mode": "rumble", "tier": tier}
    st.add(0, "leave", "", x)
    st.add(0, "tick", "", x)                              # normalised -> None
    st.add(0, "tick", "", x)                              # nothing changed
    out.append(("prod_x6_crucible", {"ws_loot_seed": 4242, "xdr_fr2_seed": 99}, None, st.steps))

    st = gv.Steps()
    xa, xb = X[13], X[14]
    acc_a = onboarding(st, 0, xa, 1, "hunter")
    acc_b = onboarding(st, 1, xb, 0, "titan")
    ca, cb = gv.gen_char_id(acc_a, 0), gv.gen_char_id(acc_b, 0)
    ev = {"character_ids": [ca, cb], "players": [xa, xb], "raid": "CHAMBER OF FLIES", "phase": "crota", "boss": "Crota"}
    st.add(0, "emit", "", xa)
    st.steps[-1].update(topic="raid_complete", fields=ev)  # session 0's tick delivers to its own character
    st.add(1, "tick", "", xb)                             # the other member's link
    st.add(1, "tick", "", xb)                             # delivered once
    st.add(0, "emit", "", xa)
    st.steps[-1].update(topic="raid_complete", fields=dict(ev, character_ids=[ca]))   # already: nothing
    give(st, 1, xb)                                       # a save (the tower quest state the bounty tick made after the delivery's save)
    out.append(("prod_x6_raid_first", {}, None, st.steps))

    # NF-LOOT: two Nightfall completions of a fireteam of two (the first of the week: legendary 100 %, exotic 50 %; then 10 % / 5 %)
    st = gv.Steps()
    xa, xb = X[10], X[11]
    acc_a = onboarding(st, 0, xa, 2, "warlock")
    acc_b = onboarding(st, 1, xb, 1, "hunter")
    ca, cb = gv.gen_char_id(acc_a, 0), gv.gen_char_id(acc_b, 0)
    ev = {"character_ids": [ca, cb], "row": 10, "scenario": "cosmo_portal_1", "beat": "lr_end_post", "host_id": 77}
    for _ in range(2):          # (a third: X6-6's open finding, a 3rd heavy engram's family-4 character object differs)
        st.add(0, "emit", "", xa)
        st.steps[-1].update(topic="nightfall_complete", fields=ev)
        st.add(1, "tick", "", xb)
        st.add(1, "tick", "", xb)
    give(st, 0, xa)
    give(st, 1, xb)
    nf = {"xdr_nightfall_loot": {"enabled": True, "reset": "weekly", "first": {"legendary": 100.0, "exotic": 50.0},
                                 "later": {"legendary": 60.0, "exotic": 40.0}, "seed": 5}, "xdr_fr2_seed": 99, "ws_loot_seed": 4242}
    out.append(("prod_x6_nightfall", nf, None, st.steps))

    # D1-4: (a) the activity record rewritten at every join (index -1 when the launch named none), (b) a worn custom item's boost
    # expiry fixed when its gear block is first built (custom_items.boosts' setdefault)
    st = gv.Steps()
    x = X[15]
    acc = onboarding(st, 0, x, 1, "hunter")
    st.add(0, "join", "", x)
    st.steps[-1]["activity"] = 40
    st.add(0, "leave", "", x)
    st.add(0, "join", "", x)
    st.steps[-1]["activity"] = -1
    give(st, 0, x)
    st.steps[-1]["custom"] = [[938, "admin_cloak"]]
    st.add(0, "sub", gv.sub(0, acc), x)                  # the peer gear block: the boost's expiry fixed now
    st.add(0, "req", gv.req(206, {0: 3, 8: acc}), x)
    give(st, 0, x)                                        # a save
    # RAID-CH1: a chain the console never took leaves the record chained; the next chain is refused until the mark is cleared
    st.add(0, "join", "", x)
    st.steps[-1]["activity"] = 40
    st.add(0, "chain", "", x)
    st.steps[-1]["activity"] = 41
    st.add(0, "chain", "", x)
    st.steps[-1]["activity"] = 186
    st.add(0, "rechain", "", x)
    st.add(0, "chain", "", x)
    st.steps[-1]["activity"] = 186
    give(st, 0, x)
    out.append(("prod_x6_state", {}, None, st.steps))
    return out


def _moon_reset(now, hour=17, days=None):
    """moon_loot_x360 daily_reset (days=None) / weekly_reset (Tuesday)"""
    import datetime
    dt = datetime.datetime.fromtimestamp(now, datetime.timezone.utc)
    if days is None:
        r = dt.replace(hour=hour, minute=0, second=0, microsecond=0)
        if r > dt:
            r -= datetime.timedelta(days=1)
    else:
        r = dt.replace(hour=hour, minute=0, second=0, microsecond=0) - datetime.timedelta(days=(dt.weekday() - 1) % 7)
        if r > dt:
            r -= datetime.timedelta(days=7)
    return int(r.timestamp())


def x6b_scenarios():
    """X6b: moon_loot_x360's world half - the pays X5's instance publishes ("moon_loot_pay" {character_id, kind, slot, tables, beat,
    state}: the record after the instance applied the Python's limits) against the Python's own pay_node / pay_chest / golden / elite
    on the character: nodes, a chest, a small chest, a golden chest, an elite kill, then a node after the daily reset (yesterday's chests open)"""
    out = []
    st = gv.Steps()
    x = X[12]
    acc = onboarding(st, 0, x, 1, "hunter")
    cid = gv.gen_char_id(acc, 0)
    rec = {}
    pays = [("node", "75F178C1/4/0", ["moon_spinmetal_node"], "moon_loot_node", 1.5),
            ("node", "75F178C1/4/1", ["moon_spinmetal_node"], "moon_loot_node", 1.5),
            ("chest", "E914AED7/4/3", ["moon_chest"], "moon_loot_chest", 1.5),
            ("chest_mc", "E914AED7/4/0", ["moon_chest_mc"], "moon_loot_chest", 1.5),
            ("golden", "moon_patrols_1:pos:10,-20,30", ["moon_gold_chest", "moon_gold_chest_spin"], "moon_loot_golden", 1.5),
            ("elite", None, ["moon_elite_spinmetal"], "moon_loot_elite", 1.5),
            ("node", "75F178C1/4/0", ["moon_spinmetal_node"], "moon_loot_node", 86400.0)]
    for kind, slot, tables, beat, dt in pays:
        st.add(0, "emit", "", x, dt=dt)
        now = st.steps[-1]["t"]
        if kind != "elite":
            day = _moon_reset(now)
            if rec.get("day") != day:
                rec.update(day=day, nodes=0, chests=0)
            rec.setdefault("opened", {})
            rec.setdefault("gold", {})
            rec["opened"] = {k: v for k, v in rec["opened"].items() if v == day}
            if kind == "node":
                rec["nodes"] += 1
            elif kind == "golden":
                rec["gold"][slot] = _moon_reset(now, days=7)
            else:
                rec["chests"] += 1
                rec["opened"][slot] = day
        st.steps[-1].update(topic="moon_loot_pay", fields={"character_id": cid, "kind": kind, "slot": slot, "tables": tables,
                                                           "beat": beat, "state": json.loads(json.dumps(rec)) if rec else None})
    give(st, 0, x)
    out.append(("prod_x6b_moon_loot", {"ws_loot_seed": 4242, "xdr_fr2_seed": 99}, None, st.steps))
    # wall_x360 complete: the first clear of the day (clear + daily engram), a second clear (clear only), a clear after the daily reset
    st = gv.Steps()
    x = X[9]
    acc = onboarding(st, 0, x, 0, "titan")
    cid = gv.gen_char_id(acc, 0)
    ev = {"character_id": cid, "account_id": acc, "area": "wall", "clear_table": "wall_clear", "daily_table": "wall_daily_engram",
          "daily_hour": 17, "beat": "wall_complete", "reward_notice": None}
    for dt in (1.5, 600.0, 86400.0):
        st.add(0, "emit", "", x, dt=dt)
        st.steps[-1].update(topic="wall_complete", fields=ev)
    give(st, 0, x)
    out.append(("prod_x6b_wall", {"ws_loot_seed": 4242, "xdr_fr2_seed": 99}, None, st.steps))

    # instance_beacon_x360 grant_flags on a fresh character, in a composition where nothing else gives them (story progress, no
    # account B list): character 39 / 41 and account B 12 at state 2 in the flags sent
    st = gv.Steps()
    x = X[8]
    onboarding(st, 0, x, 2, "warlock")
    out.append(("prod_x6b_grants", {"xdr_earth_progress": "story", "ws_account_unlocks_b": {}}, None, st.steps))

    # control.py's character commands (X7's control dir -> sandbox_character): give a stack, give instanced items, xp, level, wxp,
    # abilities, and refusals (bad words, quantity 0)
    st = gv.Steps()
    x = X[7]
    onboarding(st, 0, x, 1, "hunter")
    for cmd, args in (("give", ["1642", "7"]), ("give", ["1432"]), ("give", ["1432", "2"]), ("xp", ["5000"]), ("level", ["8"]),
                      ("wxp", ["300"]), ("abilities", ["1", "2", "3:53722F50", "-1", "4"]), ("give", ["1432", "x"]),
                      ("give", ["1642", "0"]), ("xp", ["-99999999"])):
        st.add(0, "command", "", x)
        st.steps[-1].update(cmd=cmd, args=args)
    give(st, 0, x)
    out.append(("prod_x6b_commands", {}, None, st.steps))

    # the loot cave's per-character cap (fr7_cave grant_table / count_drops, PF8 stream mode with cap 1): stream kills until the
    # cap swaps the table to the cold one; the first capped roll of the period publishes cave_window
    st = gv.Steps()
    x = X[6]
    onboarding(st, 0, x, 0, "titan")
    for _ in range(30):
        st.add(0, "loot", "", x, events=[{"source": "table", "table": "cosmo_cave_stream", "beat": "cave_kill"}])
    give(st, 0, x)
    stream = {"enabled": True, "scenario": "cosmo_patrols_1", "bubble": 0, "squads": {}, "period_s": 1800, "table": "cosmo_cave_stream",
              "cold": "fr2:cosmo:standard", "cap": 1}
    out.append(("prod_x6b_cave", {"ws_loot_seed": 4242, "xdr_fr2_seed": 99, "xdr_cosmo_cave_stream": stream}, None, st.steps))
    return out


def x8_scenarios():
    """X8 (C-X6b-1): m4_earth_x360's mission completion on the character + EC9 activity_complete: a strike bounty held (673 The Harder
    They Fall, offer 226), a strike completion (new: recorded, activity_complete -> the bounty + econ_income's strike rows), the same row
    again (not new: nothing on the bus), a story mission (act_), a hard row, then the tick (bounty progress) and a 105 (the flags push)"""
    out = []
    st = gv.Steps()
    x = X[5]
    acc = onboarding(st, 0, x, 1, "hunter")
    cid = gv.gen_char_id(acc, 0)
    st.add(0, "req", gv.req(105, {0: 0}), x)
    give(st, 0, x, stacks=[(899, 5000)])
    buy(st, 0, x, 8, 226)
    st.add(0, "tick", "", x)
    for row, scen, name, beat in ((128, "cosmo_portal_1@cosmo#2", "The Devils' Lair", "lr_end"),
                                  (128, "cosmo_portal_1", "The Devils' Lair", "lr_end"),
                                  (126, "act_cosmo_m2_dome_c", "A Guardian Rises", "m2_done"),
                                  (129, "cosmo_portal_1", "The Devils' Lair", "lr_end"),
                                  (300, "moon_raid_1", None, "end")):
        st.add(0, "m4", "", x)
        st.steps[-1]["fields"] = {"character_id": cid, "row": row, "activity": row, "mission": name, "beat": beat, "scenario": scen}
        st.add(0, "tick", "", x)
    st.add(0, "req", gv.req(105, {0: 0}), x)
    out.append(("prod_x8_m4", {"xdr_fr2_seed": 8, "ws_loot_seed": 88}, None, st.steps))
    st = gv.Steps()
    x = X[4]
    acc = onboarding(st, 0, x, 0, "titan")
    cid = gv.gen_char_id(acc, 0)
    st.add(0, "req", gv.req(105, {0: 0}), x)
    st.add(0, "m4", "", x)
    st.steps[-1]["fields"] = {"character_id": cid, "row": 128, "activity": 128, "mission": "The Devils' Lair", "beat": "lr_end",
                              "scenario": "cosmo_portal_1"}
    st.add(0, "req", gv.req(105, {0: 0}), x)
    # ENTER-1 (X1e): a fireteam / relaunch chain after a launch the console never took: the record's chain mark is reset first
    # (instance_fireteam _reset_chained) - a second chain without the reset is refused, with it the chain goes out again
    st2 = gv.Steps()
    x2 = X[13]
    onboarding(st2, 0, x2, 2, "warlock")
    st2.add(0, "req", gv.req(105, {0: 0}), x2)
    st2.add(0, "join", "", x2)
    st2.steps[-1]["activity"] = 40
    for op in ("chain", "chain", "rechain_ft", "chain", "rechain_ft", "rechain_ft", "chain"):
        st2.add(0, op, "", x2)
        if op == "chain":
            st2.steps[-1]["activity"] = 186
        else:
            st2.steps[-1]["serial"] = "pt5d:enter:186:1"
    give(st2, 0, x2)
    out.append(("prod_x8_rechain", {}, None, st2.steps))
    # X6-6 / C-X6b-4: THREE Nightfall completions (a third heavy engram on one character), otherwise prod_x6_nightfall
    st3 = gv.Steps()
    xa, xb = X[10], X[11]
    acc_a = onboarding(st3, 0, xa, 2, "warlock")
    acc_b = onboarding(st3, 1, xb, 1, "hunter")
    ca, cb = gv.gen_char_id(acc_a, 0), gv.gen_char_id(acc_b, 0)
    ev = {"character_ids": [ca, cb], "row": 10, "scenario": "cosmo_portal_1", "beat": "lr_end_post", "host_id": 77}
    for _ in range(3):
        st3.add(0, "emit", "", xa)
        st3.steps[-1].update(topic="nightfall_complete", fields=ev)
        st3.add(1, "tick", "", xb)
        st3.add(1, "tick", "", xb)
    give(st3, 0, xa)
    give(st3, 1, xb)
    nf = {"xdr_nightfall_loot": {"enabled": True, "reset": "weekly", "first": {"legendary": 100.0, "exotic": 50.0},
                                 "later": {"legendary": 60.0, "exotic": 40.0}, "seed": 5}, "xdr_fr2_seed": 99, "ws_loot_seed": 4242}
    out.append(("prod_x8_nightfall3", nf, None, st3.steps))
    out.append(("prod_x8_m4_story", {"xdr_fr2_seed": 8, "ws_loot_seed": 88, "xdr_earth_progress": "story"}, None, st.steps))
    return out


def y10_scenarios():
    """Y10 (AUDIT_A1 #1, #2): the loot cave's kill tables (fr7_cave's loot.Config.squad_table wrapper: PF8 stream squads roll the
    stream table under the cap, then the cold one; CAVE-E1's wave squads roll the event's kill table while keyed; other squads keep
    their FR2 table) and the events' reward groups (EngineEnv.reward: one table per group)"""
    out = []
    st = gv.Steps()
    x = X[3]
    acc = onboarding(st, 0, x, 1, "hunter")
    cid = gv.gen_char_id(acc, 0)
    st.add(0, "req", gv.req(105, {0: 0}), x)

    def kill(slot, n, table="fr2:cosmo:standard", unit="hive_thrall"):
        nonce = {"serial": 3000 + n, "kind": 1, "id": cid}
        st.add(0, "loot", "", x, events=[{"source": "squad_kill", "slot": slot, "count": 1, "alive": 1, "was": 2, "nonce": nonce,
                                          "fr2_table": table, "fr2_label": unit}])
    n = 0
    for slot in (["34E80EED", 1, 15], ["34E80EED", 1, 17], ["D7F68DA0", 1, 35]) * 3:     # two stream squads, one not
        kill(slot, n)
        n += 1
    st.add(0, "cave_keys", "", x)
    st.steps[-1].update(squads=["34E80EED/1/21", "D2C22DCF/1/18"], table="cosmo_cave_event", ttl_s=100000.0)
    for slot in (["D2C22DCF", 1, 18], ["34E80EED", 1, 21], ["34E80EED", 1, 15]) * 3:
        kill(slot, n)
        n += 1
    st.add(0, "cave_drop", "", x)
    st.steps[-1].update(squads=["D2C22DCF/1/18"])
    kill(["D2C22DCF", 1, 18], n)
    kill(["34E80EED", 1, 21], n + 1)
    st.add(0, "tick", "", x)
    st.add(0, "req", gv.req(505, {}), x)
    stream = {"enabled": True, "scenario": "cosmo_patrols_1", "bubble": 0, "period_s": 1800, "table": "cosmo_cave_stream",
              "cold": "fr2:cosmo:standard", "cap": 1, "respawn": {"after": "wipe", "seconds": 5},
              "squads": {"34E80EED/1/15": [2, 2, 1], "34E80EED/1/17": {"cells": [1, 3], "objective": "34E80EED/3/16", "task": 0, "i54": 1},
                         "34E80EED/1/19": [0]}}
    event = {"enabled": True, "kill_table": "cosmo_cave_event"}
    out.append(("prod_y10_cave", {"ws_loot_seed": 1010, "xdr_fr2_seed": 10, "xdr_cosmo_cave_stream": stream, "xdr_cosmo_cave_event": event},
                None, st.steps))

    st = gv.Steps()
    x = X[2]
    acc = onboarding(st, 0, x, 2, "warlock")
    cid = gv.gen_char_id(acc, 0)
    st.add(0, "req", gv.req(105, {0: 0}), x)
    for tables, rolls, tag in (([["moon_chest"], ["fr2:cosmo_event", "event_complete", "squad_kill"]], 1, "infil:compound:complete"),
                               ([["nope", "squad_kill"], ["fr2:cosmo_event", "event_complete"]], 2, "chain:gold"),
                               (["fr2:cosmo_event", "squad_kill"], 2, "cosmo:defend:silver"),
                               ([["nope"], ["event_complete"]], 0, "chain:none"),
                               ([["nope"], ["also_nope"]], 1, "chain:unknown")):
        st.add(0, "emit", "", x, topic="defend_reward", fields={"character_id": cid, "tables": tables, "rolls": rolls, "tag": tag})
    st.add(0, "req", gv.req(505, {}), x)
    out.append(("prod_y10_reward", {"ws_loot_seed": 2020, "xdr_fr2_seed": 20}, None, st.steps))
    return out


def z2_scenarios():
    """Z2 (research/playtest/pt_20261028/NOTES_RAIDLOOT_STG.md): the squad tables of the sandbox document's bubble "loot" maps
    (sandbox.ws_overrides: sandbox_raid.json's raid_* tables, sandbox_roam.json's cosmo_boss_*) beat FR2's kill table (cosmo_roam
    own_tables), and with ah_loot_share a "boss" table is rolled by every member (activityhost _loot_share, run on a stand-in engine).
    A fireteam of two (hunter + titan): Sardok, Phogoth, a prince, Crota, a raid add (the titan in the same bubble, then elsewhere), a
    fodder squad without a table of its own (shared in the bubble), an area boss of the Cosmodrome."""
    out = []
    st = gv.Steps()
    xa, xb = X[6], X[7]
    acc_a = onboarding(st, 0, xa, 1, "hunter")
    acc_b = onboarding(st, 1, xb, 0, "titan")
    ca, cb = gv.gen_char_id(acc_a, 0), gv.gen_char_id(acc_b, 0)
    st.add(0, "req", gv.req(105, {0: 0}), xa)
    st.add(1, "req", gv.req(105, {0: 0}), xb)
    n = [0]

    def kill(slot, alive, was, b_bubble, label, table="fr2:cosmo:standard"):
        nonce = {"serial": 5000 + n[0], "kind": 1, "id": ca}
        n[0] += 1
        share = {"share_to": [[cb, b_bubble]], "share_bubble": 8}
        evs = [dict({"source": "squad_kill", "slot": slot, "count": 1, "alive": alive, "was": was, "nonce": nonce,
                     "fr2_table": table, "fr2_label": label}, **share)]
        if alive == 0:
            evs.append(dict({"source": "squad_wiped", "slot": slot, "alive": 0, "was": was}, **share))
        st.add(0, "loot", "", xa, events=evs)
        st.add(1, "tick", "", xb)                     # the titan's shared copies
    kill(["879F48FA", 1, 26], 0, 1, 8, "hive_knight_boss")          # Sardok: raid_sardok
    kill(["879F48FA", 1, 9], 2, 3, 8, "hive_thrall")                # a raid add, the titan in the same bubble: raid_adds, shared
    kill(["879F48FA", 1, 10], 1, 3, 9, "hive_acolyte")              # a raid add, the titan elsewhere: not shared
    kill(["7AE7A451", 1, 4], 0, 1, 3, "hive_ogre_boss")             # Phogoth: raid_phogoth (boss: the whole instance)
    kill(["7AE7A451", 1, 12], 0, 2, 8, "hive_thrall")               # a raid add wiped
    kill(["502EF696", 1, 42], 0, 1, 8, "hive_knight_boss")          # a prince: raid_princes
    kill(["502EF696", 1, 35], 0, 1, 2, "hive_knight_boss")          # Crota: raid_crota
    kill(["2045EDED", 1, 7], 0, 1, 8, "fallen_captain_boss")        # a Cosmodrome area boss: cosmo_boss_lookout
    kill(["D7F68DA0", 1, 35], 1, 3, 8, "fallen_dreg")               # fodder without a table of its own: the FR2 table, shared
    st.add(0, "tick", "", xa)
    st.add(1, "tick", "", xb)
    st.add(0, "req", gv.req(505, {}), xa)
    st.add(1, "req", gv.req(505, {}), xb)
    out.append(("prod_z2_raid_loot", {"ws_loot_seed": 2828, "xdr_fr2_seed": 28}, None, st.steps))
    return out


def bounty_scenarios():
    """X2b: bounties under prod's stack: accept (901 at row 8), progress from host events (post) and world events (emit: tower_x360's
    bridge), completed tokens, turn-ins (disc and custom rewards, the reward item, econ_income's bounty_turn_in), abandon (402), the
    exotic quest (missive start, a counter step, a hand-in, a lost step restored by the tower tick), a contract (zone_enter)"""
    out = []
    st = gv.Steps()
    x = X[3]
    acc = onboarding(st, 0, x, 1, "hunter")
    cid = gv.gen_char_id(acc, 0)
    st.add(0, "req", gv.req(105, {0: 0}), x)
    give(st, 0, x, stacks=[(899, 5000)])
    for offer in (211, 214, 131, 178, 240, 138, 211):          # the 6th: bucket full; the last: already in the bag
        buy(st, 0, x, 8, offer)
    st.add(0, "tick", "", x)
    for _ in range(3):
        post(st, 0, x, {"kind": "pvp_match", "won": True, "mode": "control"})
    for _ in range(10):
        post(st, 0, x, {"kind": "pve_kill", "race": "fallen", "unit": "fallen_captain", "major": True, "precision": False})
    for _ in range(4):
        post(st, 0, x, {"kind": "pve_kill", "race": "hive", "unit": "hive_thrall", "major": False, "precision": True})
    post(st, 0, x, {"kind": "player_death", "pvp": False, "killer_ai": True})
    post(st, 0, x, {"kind": "no_such_kind"})
    st.add(0, "tick", "", x)
    st.add(0, "emit", "", x, topic="boss_kill", fields={"character_id": cid, "boss": "moluk", "area": "steppes", "scenario": "cosmo_patrols_1"})
    st.add(0, "emit", "", x, topic="public_event", fields={"character_ids": [cid], "id": "defend", "scenario": "venus_patrol", "bubble": 3,
                                                           "result": "complete", "tier": "gold", "area": "x", "beat": "pe_end"})
    st.add(0, "tick", "", x)
    for offer in (32, 87, 67, 113, 30):                        # turn-ins (598, 703, 2538, 730) and one not held
        buy(st, 0, x, 8, offer)
    st.add(0, "tick", "", x)
    st.add(0, "abandon", "", x)
    st.steps[-1]["index"] = 658
    # the exotic quest: level 20, the class missive, its start, the counter step, the hand-in, the next step abandoned and restored
    give(st, 0, x, items=[1432], xp=3_000_000)
    buy(st, 0, x, 8, 11)
    for _ in range(5):
        post(st, 0, x, {"kind": "pvp_match", "won": True})
    st.add(0, "tick", "", x)
    buy(st, 0, x, 8, 12)
    st.add(0, "tick", "", x)
    st.add(0, "abandon", "", x)
    st.steps[-1]["index"] = 1453
    st.add(0, "tick", "", x, dt=6.0)
    # a contract: the zone's job comes with entering it
    st.add(0, "emit", "", x, topic="zone_enter", fields={"character_id": cid, "zone": 2})
    st.add(0, "tick", "", x, dt=6.0)
    st.add(0, "req", gv.req(505, {}), x)
    st.add(0, "close", "", x)
    out.append(("prod_bounty", {"xdr_fr2_seed": 3, "ws_loot_seed": 33}, None, st.steps))
    # missive_drop (chance 100: its dice are unseeded on prod; plain tables: the boss tables have cosmo_roam wrappers not ported yet): withheld below level 20, once per table within once_s, then given
    st = gv.Steps()
    x = X[11]
    acc = onboarding(st, 0, x, 2, "warlock")
    st.add(0, "req", gv.req(105, {0: 0}), x)
    boss = [{"source": "table", "table": "econ_inc_d3_cosmo_area_boss", "beat": "boss"}]
    st.add(0, "loot", "", x, events=boss)
    give(st, 0, x, xp=3_000_000)
    st.add(0, "loot", "", x, events=boss)
    st.add(0, "loot", "", x, events=boss, dt=700.0)
    st.add(0, "loot", "", x, events=[{"source": "table", "table": "econ_inc_d5_venus_event", "beat": "boss"}])
    st.add(0, "req", gv.req(505, {}), x)
    # cosmo_roam's boss tables (guaranteed / boss_legend first kill / chance / bonus engrams), the missive on the same tables
    st2 = gv.Steps()
    x2 = X[10]
    onboarding(st2, 0, x2, 0, "titan")
    st2.add(0, "req", gv.req(105, {0: 0}), x2)
    for table in ("cosmo_boss_array", "cosmo_boss_array", "cosmo_boss_crota", "cosmo_boss_array", "cosmo_boss_dome_c",
                  "raid_crota", "raid_phogoth", "raid_sardok", "raid_crota"):        # (the raid tables: raid_gear materials)
        st2.add(0, "loot", "", x2, events=[{"source": "table", "table": table, "beat": "boss"}])
    st2.add(0, "req", gv.req(505, {}), x2)
    out.append(("prod_boss", {"xdr_fr2_seed": 6, "ws_loot_seed": 66}, None, st2.steps))
    out.append(("prod_missive", {"xdr_fr2_seed": 4, "ws_loot_seed": 44,
                                 "xdr_missive_drop": {"chance": 100, "tables": ["econ_inc_d3_cosmo_area_boss", "econ_inc_d5_venus_event"], "once_s": 600}},
                None, st.steps))
    return out


def main():
    settings = json.load(open(os.environ["PY_REF_SETTINGS"]))
    only = set(sys.argv[1:])
    vectors = []
    for name, overrides, state, steps in scenarios():
        if only and name not in only:
            continue
        cfg = dict(settings, **overrides)
        scenario = {"cfg": cfg, "state": state, "steps": steps, "handlers": True}
        p = subprocess.run([sys.executable, os.path.join(HERE, "py_ref.py"), "-"], input=json.dumps(scenario),
                           capture_output=True, text=True, timeout=600)
        if p.returncode != 0:
            print(p.stderr[-4000:], file=sys.stderr)
            raise SystemExit(f"{name}: py_ref failed ({p.returncode})")
        result = json.loads(p.stdout)
        scenario = {"cfg": overrides, "state": state, "steps": steps}       # the settings are stored once, below
        vectors.append({"name": name, "scenario": scenario, "result": result})
        n_out = sum(len(s["outs"] or []) for s in result["steps"])
        print(f"{name}: {len(steps)} steps, {n_out} outs", file=sys.stderr)
    dst = os.path.join(os.environ["PY_REF_OUT"], "py_vectors_prod.json.gz")
    with gzip.open(dst, "wt", encoding="utf-8") as f:
        json.dump({"settings": settings, "vectors": vectors}, f)
    print(dst, file=sys.stderr)


if __name__ == "__main__":
    main()
