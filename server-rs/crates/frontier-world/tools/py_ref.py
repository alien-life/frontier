#!/usr/bin/env python3
"""Reference runs of the Python WorldServer (destiny_re/server/sre_server/worldserver.Engine) for frontier-world's parity tests.

Reads a scenario (JSON, argv[1] or stdin), drives one Engine per session exactly as handlers/bap.py does (on_request for BAP
0x0A, on_subscribe for 0x0C / 0x0E, on_close), with a fake clock, and prints the result as JSON:

    scenario = {"cfg": {ws_* settings, as the bap-gateway rule's settings},
                "state": an accounts document ({"accounts": [...]}) or null,
                "steps": [{"session": 0, "identity": "0009F10000000002" | null, "t": unix seconds,
                           "op": "req" | "sub" | "unsub" | "close", "id": BAP message id, "hex": payload}]}
    result   = {"steps": [{"outs": [[bap msg, id, status or null, payload hex]], "notes": [[note, {fields}]]}],
                "state": the state file after the last step (null when nothing was saved)}

The state lives in a temp directory (ws_persist on, ws_state_file there); the user's state files are never touched. Times:
time.time() returns the step's "t" (account / character created, selected_t, profile_t, the 503 server time unless
ws_server_time is fixed). Run with /tmp/uc_venv/bin/python under server-rs/tools/capped.sh.
"""
import json
import os
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", "..", "..", "..", ".."))     # .../Destiny
sys.path.insert(0, os.path.join(REPO, "destiny_re", "server"))

CLOCK = [1_800_000_000.0]
time.time = lambda: CLOCK[0]

from sre_server import gamestate, worldserver as ws  # noqa: E402

BAP = [None]                                # the loaded bap_x360 overlay (X8: its _EARTH["mod"] = m4_earth_x360)
SINK = [lambda name, /, **fields: None]     # the current step's log (handlers keep the log function they were installed with)


def install_handlers(settings):
    """X2: the XeniaDestiny handler stack exactly as handlers/bap_x360.handle installs it before every request (same order: content,
    M5, Earth, FR3, xdr_handlers_early, Crucible, FR5, FR2, FR7, xdr_handlers), with `settings` = the bap-gateway rule's settings.
    Only inside py_ref_prod.sh's bubblewrap view (/rpcs3 = the repo read-only, the server tree and its state per run): handlers
    write state files under destiny_re/server/state. -> the loaded overlay module."""
    import importlib.util
    path = os.path.join(REPO, "XeniaDestiny", "server", "handlers", "bap_x360.py")
    spec = importlib.util.spec_from_file_location("xdr_ref_bap_x360", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    class Req:
        pass
    req = Req()
    req.settings = settings
    req.log = lambda name, /, **fields: SINK[0](name, **fields)
    # Y10: the gateway installs the stack before EVERY request; from the second pass on cosmo_roam's own_tables `due` wrapper is the
    # outermost (its install re-wraps it over FR2's kind_loot, which the first pass installs after it). Two passes = the state the
    # server is in after its first request (with one, own_tables never stripped an FR2 table here).
    for _ in range(2):
        mod._content_overlay(req)
        mod._m5_objectives_overlay(req)
        mod._earth_overlay(req)
        mod._fr3_world(req)
        mod._slice_handlers(req, "xdr_handlers_early")
        mod._pvp_overlay(req)
        mod._fr5_fair(req)
        mod._fr2_economy(req)
        mod._fr7_cave(req)
        mod._slice_handlers(req, "xdr_handlers")
    return mod


def _moon_pay(eng, cfg, f, log):
    """X6b: pay_node / pay_chest / incident's golden branch / on_kill's elite post for the step's pay, then the gateway's _loot_tick"""
    ml = next((m for n, m in list(sys.modules.items()) if n.endswith("moon_loot_x360") and hasattr(m, "pay_node")), None)
    if ml is None:      # not in this composition's handler list: the module itself
        import importlib.util
        spec = importlib.util.spec_from_file_location("xdr_ref_moon_loot_x360",
                                                      os.path.join(REPO, "XeniaDestiny", "server", "handlers", "moon_loot_x360.py"))
        ml = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(ml)
        sys.modules["xdr_ref_moon_loot_x360"] = ml
    from sre_server import loot
    char = eng.conn.character
    mcfg = ml.config(cfg.get("xdr_moon_loot"))
    kind, slot = f["kind"], f.get("slot")
    if kind == "elite":
        loot.post(char["id"], {"source": "table", "table": mcfg["elite"]["table"], "beat": "moon_loot_elite"})
    else:
        st = ml.char_state(char, mcfg)
        if kind == "node":
            b, t, i = slot.split("/")
            ml.pay_node(eng, mcfg, char, (int(b, 16), int(t), int(i)), st, [])
        elif kind in ("chest", "chest_mc"):
            b, t, i = slot.split("/")
            ml.pay_chest(eng, mcfg, char, (int(b, 16), int(t), int(i)), kind, st, [])
        elif kind == "golden":
            week = ml.weekly_reset(ml._now(), mcfg.get("reset_hour_utc", 17))
            if st["gold"].get(slot) != week:
                st["gold"][slot] = week
                for t in mcfg["golden"].get("tables") or []:
                    ml._post(char, t, "moon_loot_golden")
    return eng._loot_tick(eng._cfg(cfg), log)


def _wall_complete(eng, cfg, f, log):
    import importlib.util
    from sre_server import loot
    wl = next((m for n, m in list(sys.modules.items()) if n.endswith("wall_x360") and hasattr(m, "rewards_for")), None)
    if wl is None:
        spec = importlib.util.spec_from_file_location("xdr_ref_wall_x360", os.path.join(REPO, "XeniaDestiny", "server", "handlers", "wall_x360.py"))
        wl = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(wl)
    wcfg = wl.config_of(cfg) or wl.config_of({"xdr_wall": {}})
    char = eng.conn.character
    r = wl.rewards_for(char, now=CLOCK[0], cfg=wcfg)
    for t in r["tables"]:
        loot.post(char["id"], {"source": "table", "table": t, "beat": "wall_complete"})
    return eng._loot_tick(eng._cfg(cfg), log)


def _share(cfg, owner, ev):
    """Z2: the event as activityhost.Engine._loot_share returns it (with "share" when somebody else rolls it), run on a stand-in
    engine whose instance holds the owner and ev["share_to"]'s members (all live, each in its bubble)"""
    import threading
    import types
    from sre_server import activityhost as ah
    ev = dict(ev)
    others = ev.pop("share_to")
    bubble = ev.pop("share_bubble", None)
    members = [types.SimpleNamespace(character={"id": int(owner)}, inst_bubble=bubble, left=False)]
    members += [types.SimpleNamespace(character={"id": int(c)}, inst_bubble=b, left=False) for c, b in others]
    fake = types.SimpleNamespace(instance=types.SimpleNamespace(lock=threading.Lock(), live=lambda: members), inst_bubble=bubble)
    fake._loot_share_members = lambda scope, bubble=None, exclude=(): ah.Engine._loot_share_members(fake, scope, bubble, exclude)
    fake._loot_share_bubble = lambda o: ah.Engine._loot_share_bubble(fake, o)
    out, _to = ah.Engine._loot_share(fake, cfg, owner, ev, slot=ev.get("slot"), bubble=bubble)
    return out


def _fr7():
    """the fr7_cave module the handler stack installed (its EVENT / STATE are the ones loot.Config.squad_table reads)"""
    return next(m for n, m in list(sys.modules.items()) if hasattr(m, "_event_keys") and hasattr(m, "grant_table"))


def _defend_reward(eng, cfg, f, log):
    import importlib.util
    D = next((m for n, m in list(sys.modules.items()) if hasattr(m, "EngineEnv") and hasattr(m, "overlay_send")), None)
    if D is None:
        spec = importlib.util.spec_from_file_location("xdr_ref_cosmo_defend_x360",
                                                      os.path.join(REPO, "XeniaDestiny", "server", "handlers", "cosmo_defend_x360.py"))
        D = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(D)
        sys.modules["xdr_ref_cosmo_defend_x360"] = D
    env = D.EngineEnv.__new__(D.EngineEnv)
    env.cfg = eng._cfg(cfg)
    env.log = lambda **kw: log("cosmo_defend", **kw)
    paid = D.EngineEnv.reward(env, int(f["character_id"]), f["tables"], int(f["rolls"]), f["tag"])
    log("y10_paid", paid=paid)
    return eng._loot_tick(eng._cfg(cfg), log)


def run(scenario):
    tmp = tempfile.mkdtemp(prefix="frontier_world_ref_")
    state_path = os.path.join(tmp, "accounts.json")
    if scenario.get("state") is not None:
        with open(state_path, "w", encoding="utf-8") as f:
            json.dump(scenario["state"], f, indent=1)
    cfg = dict(scenario.get("cfg") or {})
    cfg["ws_persist"] = True
    cfg["ws_state_file"] = state_path
    gamestate.STORE.clear()
    gamestate.STORE._path = None
    ws.FIRETEAM_LEADERS.clear()
    ws.FIRETEAM_SET_BY.clear()
    from sre_server import loot
    loot._RNG.clear()
    loot._PENDING.clear()
    engines = {}
    result = []
    install_notes = []
    if cfg.get("x2_test_decrypt_seed") is not None:
        # X2b test hook: items.random_source (a decrypt's dice, unseeded on prod) seeded afresh for every purchase
        import random
        from sre_server import items as _items
        _seed = cfg["x2_test_decrypt_seed"]
        _items.random_source = lambda: random.Random(_seed)
    if scenario.get("handlers"):
        CLOCK[0] = float(scenario["steps"][0].get("t", CLOCK[0])) if scenario["steps"] else CLOCK[0]
        SINK[0] = lambda name, /, **fields: install_notes.append([name, {k: v for k, v in fields.items() if v is not None}])
        BAP[0] = install_handlers(cfg)
    for step in scenario["steps"]:
        CLOCK[0] = float(step.get("t", CLOCK[0]))
        notes = []

        def log(name, /, **fields):
            notes.append([name, {k: v for k, v in fields.items() if v is not None}])
        SINK[0] = log

        key = step.get("session", 0)
        if key not in engines:
            engines[key] = ws.Engine(identity=step.get("identity"))
        eng = engines[key]
        op = step["op"]
        payload = bytes.fromhex(step.get("hex", ""))
        if op == "req":
            outs = eng.on_request(step["id"], payload, cfg, log)
        elif op in ("sub", "unsub"):
            outs = eng.on_subscribe(0x0C if op == "sub" else 0x0E, step["id"], payload, cfg, log)
        elif op == "loot":
            # the host link's loot.post for this session's character, then the gateway's _loot_tick (worldserver)
            from sre_server import loot
            for ev in step.get("events") or []:
                if "share_to" in ev:
                    # Z2: activityhost's own SP4 _loot_share decision (ah_loot_share, the squad's table through sandbox.ws_overrides)
                    # for a shared instance whose other members are share_to [[character id, bubble], ...] and the kill in share_bubble
                    ev = _share(cfg, eng.conn.character["id"], ev)
                loot.post(eng.conn.character["id"], ev)
            outs = eng._loot_tick(eng._cfg(cfg), log)
        elif op == "emit" and step["topic"] == "moon_loot_pay":
            # X6b: moon_loot_x360's own payout on this session's character (the Python had no split: the instance's incident / on_kill
            # called these on the character directly) - Rust gets the same pay as X5's instance publishes it
            outs = _moon_pay(eng, cfg, step["fields"], log)
        elif op == "command":
            # X6b: control.py's character command on this session's character (worldserver._command)
            outs = eng._command(eng._cfg(cfg), log, {"cmd": step["cmd"], "args": [str(a) for a in step["args"]], "serial": "test",
                                                     "player": None})
        elif op == "emit" and step["topic"] == "wall_complete":
            # X6b: wall_x360 complete's per-member part (rewards_for on the character + the posts), then the gateway's _loot_tick
            outs = _wall_complete(eng, cfg, step["fields"], log)
        elif op == "m4":
            # X8: m4_earth_x360 record_members' per-member part on this session's character (record_completion, then completion_event
            # the first time: activity_complete on the bus -> tower_x360's bounty bridge + econ_income), the on_tick wrapper's pending ->
            # flags_dirty, then the gateway's _loot_tick
            m4 = BAP[0]._EARTH["mod"]
            f_ = step["fields"]
            cid_ = eng.conn.character["id"]
            if m4.record_completion(cid_, int(f_["row"]), f_.get("mission"), "beat %s" % f_["beat"]):
                m4.completion_event(cid_, f_.get("scenario"), int(f_["row"]), f_.get("mission"))
            if cid_ in m4.STATE["pending"]:
                m4.STATE["pending"].discard(cid_)
                eng.conn.flags_dirty = True
            outs = eng._loot_tick(eng._cfg(cfg), log)
        elif op == "emit" and step["topic"] == "defend_reward":
            # Y10: cosmo_defend_x360 / moon_infiltrate_x360 EngineEnv.reward for this session's character (the instance's reward call:
            # loot.post per table, CROTA-E1's groups one table each), then the gateway's _loot_tick
            outs = _defend_reward(eng, cfg, step["fields"], log)
        elif op in ("cave_keys", "cave_drop"):
            # Y10: fr7_cave CAVE-E1 _event_keys / _event_drop (CaveRunner._place / _finish: THE LOOT CAVE's wave squads)
            cv = _fr7()
            if op == "cave_keys":
                cv._event_keys(step["squads"], step["table"], float(step["ttl_s"]))
            else:
                cv._event_drop(step["squads"])
            outs = []
        elif op == "emit":
            # X2: a world event on the handlers' bus (xdr_events.emit: econ_income and the other consumers), then the gateway's _loot_tick
            sys.modules["xdr_events"].emit(step["topic"], **step["fields"])
            outs = eng._loot_tick(eng._cfg(cfg), log)
        elif op == "join":
            # activityhost's join of this character's host link: char["activity"] (a LIVE record of this process)
            char = eng.conn.character
            char["activity"] = {"index": int(step["activity"]), "joined": CLOCK[0], "done": False, "start_pushed": False, "due": None}
            gamestate.LIVE_ACTIVITY_RECORDS.add(id(char["activity"]))
            outs = []
        elif op == "join_tick":
            # X2: the join, then the gateway's tick of the activity record (ws_activity_record_auto, R131.1)
            char = eng.conn.character
            char["activity"] = {"index": int(step["activity"]), "joined": CLOCK[0], "done": False, "start_pushed": False, "due": None}
            gamestate.LIVE_ACTIVITY_RECORDS.add(id(char["activity"]))
            outs = eng._activity_record_tick(eng._cfg(cfg), log)
        elif op == "fireteam_tick":
            outs = eng._fireteam_tick(eng._cfg(cfg), log)
        elif op == "player_tick":
            outs = eng._player_tick(eng._cfg(cfg), log)
        elif op == "chain":
            outs = eng._command_chain(eng._cfg(cfg), log, {"cmd": "chain", "args": [str(step["activity"]), "noend"],
                                                           "serial": "test"})
        elif op == "give":
            # X2b: a fixture step: items into the session's character without a push (the wrapped items.add_stack / add_item, as a
            # loot grant would call them), then the state saved; "flags" sets stored character flags (char["unlocks"])
            from sre_server import items
            char, account = eng.conn.character, eng.conn.account
            catalog = eng._catalog(eng._cfg(cfg), log)
            for index, qty in step.get("stacks") or []:
                items.add_stack(account, char, catalog, index, qty, bucket=catalog.item(index).get("bucket"))
            for index in step.get("items") or []:
                items.add_item(account, char, catalog, index, equip_slot=catalog.item(index).get("equip_slot"))
            for index, name in step.get("custom") or []:       # X6: a worn custom item (R245)
                items.add_item(account, char, catalog, index, equip_slot=catalog.item(index).get("equip_slot"), equip=True, custom=name)
            for pos, val in (step.get("flags") or {}).items():
                char.setdefault("unlocks", {})[str(pos)] = val
            if step.get("xp") is not None:
                items.add_xp(char, catalog, int(step["xp"]))
            eng._save(log)
            outs = []
        elif op == "post":
            # X2b: a bounty event the activity host posts (bounties.post, through tower_x360's kill-context wrapper)
            from sre_server import bounties
            bounties.post(eng.conn.character["id"], step["event"])
            outs = []
        elif op == "abandon":
            # X2b: 402 on the held bounty of this index (the payload built here and stored: the Rust replays the same bytes)
            from sre_server import bounties, items
            st_ = items.state_of(eng.conn.character)
            slot_, entry_ = bounties._held_one(st_, bounties._data(), index=int(step["index"]))
            c_, _s, _w, msgs_ = ws.codec()      # (not gen_vectors: importing it would load this file again with its own clock)
            ref_ = {0: 1 if entry_[1] else 0, 8: int(entry_[1]), 0x10: int(step["index"])}
            payload = c_.encode_message(402, msgs_[402]["request"], {0: ref_, 0x18: 1}).hex()
            step["hex_used"] = payload
            outs = eng.on_request(step["id"], bytes.fromhex(payload), cfg, log)
        elif op == "tick":
            # X2b: the gateway's tick parts this server runs event-driven: _loot_tick (queued loot), _bounty_tick (+ tower_x360's)
            c2 = eng._cfg(cfg)
            outs = eng._loot_tick(c2, log) + eng._bounty_tick(c2, log)
        elif op == "leave":
            # X6: the host link left (activityhost's leave: the record closed and no longer live)
            act = eng.conn.character.get("activity") or {}
            act["closed"] = CLOCK[0]
            gamestate.LIVE_ACTIVITY_RECORDS.discard(id(act))
            eng._save(log)                  # (the Rust's MemberLeft saves the closed record)
            outs = []
        elif op == "crucible_reward":
            # X6: fr5_fairplay_x360's match-end posts for this session's character (its own _reward_plan with the loot file's tables as
            # `known`, then _post_rewards into loot), then the gateway's _loot_tick
            import importlib.util
            from sre_server import loot
            fair = sys.modules.get("xdr_fr5_fairplay_x360")
            if fair is None:
                spec_ = importlib.util.spec_from_file_location("x6_fair", os.path.join(REPO, "XeniaDestiny", "server", "handlers",
                                                                                      "fr5_fairplay_x360.py"))
                fair = importlib.util.module_from_spec(spec_)
                spec_.loader.exec_module(fair)
            rcfg = fair.rewards_config(cfg)
            cid_ = eng.conn.character["id"]
            known_ = set(loot.config_for(eng._cfg(cfg)).tables)
            plan_ = fair._reward_plan(rcfg, step["fields"]["mode"], {cid_: step["fields"]["result"]}, known_,
                                      {cid_: step["fields"]["tier"]})
            fair._post_rewards(loot, plan_, {"mode": step["fields"]["mode"]}, None, False)
            outs = eng._loot_tick(eng._cfg(cfg), log)
        elif op == "rechain_ft":
            # X8: instance_fireteam_x360 _reset_chained (ENTER-1: before a "pt5d:enter:" chain, at a relaunch "enter1:retry:" and at
            # launch_lost) on this character's live record
            import importlib.util
            ift = sys.modules.get("x8_instance_fireteam")
            if ift is None:
                spec_ = importlib.util.spec_from_file_location("x8_instance_fireteam", os.path.join(
                    REPO, "XeniaDestiny", "server", "handlers", "instance_fireteam_x360.py"))
                ift = importlib.util.module_from_spec(spec_)
                spec_.loader.exec_module(ift)
                sys.modules["x8_instance_fireteam"] = ift
            link_ = type("L", (), {})()
            link_.activity_record = eng.conn.character.get("activity")
            ift._reset_chained(link_)
            eng._save(log)
            outs = []
        elif op == "rechain":
            # X6: instance_beacon_x360 _reset_chained (RAID-CH1) on this character's live record, as the raid layer's launch runs it
            import importlib.util
            ib = sys.modules.get("x6_instance_beacon")
            if ib is None:
                spec_ = importlib.util.spec_from_file_location("x6_instance_beacon", os.path.join(
                    REPO, "XeniaDestiny", "server", "handlers", "instance_beacon_x360.py"))
                ib = importlib.util.module_from_spec(spec_)
                spec_.loader.exec_module(ib)
                sys.modules["x6_instance_beacon"] = ib
            link_ = type("L", (), {})()
            link_.activity_record, link_.character = eng.conn.character.get("activity"), eng.conn.character
            ib._reset_chained(link_, "launch", serial="beacon:enter:raid:186:1")
            eng._save(log)
            outs = []
        elif op == "close":
            outs = eng.on_close(cfg, log)
            engines.pop(key, None)
        else:
            raise SystemExit(f"unknown op {op}")
        result.append({**({"hex_used": step["hex_used"]} if "hex_used" in step else {}),
                       "outs": None if outs is None else [[o.msg, o.id, o.status, o.payload.hex()] for o in outs],
                       "notes": json.loads(json.dumps(notes, default=repr))})
    state = None
    if os.path.exists(state_path):
        with open(state_path, encoding="utf-8") as f:
            state = json.load(f)
    out = {"steps": result, "state": state}
    if scenario.get("handlers"):
        out["install_notes"] = json.loads(json.dumps(install_notes, default=repr))
    return out


def main():
    src = open(sys.argv[1], encoding="utf-8") if len(sys.argv) > 1 and sys.argv[1] != "-" else sys.stdin
    scenario = json.load(src)
    if isinstance(scenario, list):          # several scenarios: one result each, in order
        out = [run(s) for s in scenario]
    else:
        out = run(scenario)
    json.dump(out, sys.stdout)


if __name__ == "__main__":
    main()
