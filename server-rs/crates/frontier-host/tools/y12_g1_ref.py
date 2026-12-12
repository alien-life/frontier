#!/usr/bin/env python3
"""Y12 (staging push, AUDIT_A1 G1 PORTED-UNTESTED rows): reference run of three pieces of XeniaDestiny/server/handlers/instance_beacon_x360.py
over the fakes of server/tests/test_moon_raid.py with the real world file (server/instances/moon_beacons.json), the real areas
(server/scenarios_roam/areas.json) and the staging instance settings (settings_aws.txt l.675 / l.1017 / l.1356):

  A. RAID2-S `raid_respawn` (the Engine._respawn_policy wrapper): per raid phase, every add / the boss / a non-add, live / cleared / not placed,
     before and after the phase is done; outside a raid scenario; the phase's adds as `_raid_adds` parsed them.
  B. OW `end_clear_due`: the default (setting absent) and three custom settings, for the areas array / crota / rasputin: nothing before
     delay_s after the boss's end, then (area, bubbles, actor); end_clear_tick once per instance.
  C. NETOPS-2 (`raid_netops` on, a fake netops module): Crota's shield (raid_shield_tick: armed / exposed on a sword hit or a health drop
     after rearm_s / immune again after window_s / released when the boss is gone or slain; the netops layer off -> shield_off), Phogoth's
     clones on the health trigger (_trigger_health: the watch, a non-local death ignored, the crossing, the refusal's grace then the timer
     fallback, an ended watch re-asked) and the missed window's kill_then_restart (_wipe_kill_then_restart).

Writes tests/data/y12_g1_ref.json; tests/y12_g1_parity.rs replays it through frontier_host::{raid, area} and frontier-features' script.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g1_ref.py"""
import importlib.util
import json
import os
import sys
import types

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
SRV = os.path.join(XD, "server")
TESTS = os.path.join(SRV, "tests")
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g1_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, TESTS)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


TMR = load("xdr_y12g1_tmr", os.path.join(TESTS, "test_moon_raid.py"))
IX = load("xdr_y12g1_ix", os.path.join(SRV, "handlers", "instance_x360.py"))
BAE = load("xdr_boss_actor_end", os.path.join(SRV, "handlers", "boss_actor_end.py"))
sys.modules["xdr_boss_actor_end"] = BAE

# the staging instance layer (settings_aws.txt l.675, the doppelgangers l.1017, the wall l.1356); areas_file -> the real file
STAGING_INSTANCE = {
    "patrol": "cosmo_patrols_1", "areas": ["array", "crota", "rasputin"], "areas_file": os.path.join(SRV, "scenarios_roam", "areas.json"),
    "boss_slain": True, "boss_s": 20.0, "boss_notice_delay_s": 4.0, "respawn_inside": True, "auto_leave_s": 30.0,
    "inside": {"dome_c": [9], "array": [8, 9], "crota": [10], "refinery": [13, 19], "rasputin": [17, 18, 19], "command": [4, 15, 19]},
    "boss_names": {"dome_c": "FALLEN CAPTAIN", "array": "FALLEN CAPTAIN", "crota": "OMNIGUL", "refinery": "HIVE KNIGHT", "rasputin": "ULTRA OGRE",
                   "command": "FALLEN SERVITOR"},
    "boss_actor_end": {"74D68DD5/1/48": ["74D68DD5/2/51", "74D68DD5/2/53", "74D68DD5/2/55", "74D68DD5/2/57", "74D68DD5/2/59"]},
    "own_sections": ["act_cosmo_m0_highway@wall"],
    "extra_areas": {"wall": {"name": "THE WALL", "scenario": "act_cosmo_m0_highway@wall", "row": 126, "start": 14, "land": 14, "gateway": 3,
                             "min_level": 3, "guard": False}},
}


def jl(v):
    return json.loads(json.dumps(v, default=lambda x: sorted(x) if isinstance(x, (set, frozenset)) else str(x)))


# ---- A. raid_respawn ---------------------------------------------------------------------------------------------------------------------
def part_a():
    mod, hub, fleet, sched, ns, E, queued = TMR.fresh()
    R = mod.STATE["raid_spec"]
    base = {"after": "wipe", "seconds": 60.0}            # what the fake host gives (test_moon_raid: `sandbox respawn on` / a bubble policy)
    phases, cases = [], []
    for ph in R["phases"]:
        adds = ph.get("adds")
        bundle = ph["boss"].split("/")[0]
        other = "%s/1/99" % bundle                        # a squad of the phase's scenario that is neither an add nor the boss
        phases.append({"id": ph["id"], "scenario": ph["scenario"], "boss": ph["boss"], "other": other,
                       "adds": sorted(adds["slots"]) if adds else [], "respawn_s": adds["respawn_s"] if adds else None})
        keys = (sorted(adds["slots"]) if adds else []) + [ph["boss"], other]
        for state in ("live", "cleared", "none", "done"):
            e = TMR.Link("RAID1", ph["scenario"], 8, cid=0x0200000000000111, row=ph["row"])
            placed = {}
            for k in keys:
                if state == "none":
                    continue
                info = {"bubble": 8}
                if state == "cleared":
                    info["cleared"] = True
                placed[mod._slot_key(k)] = info
            e.placed = placed
            if state == "done":
                e.__dict__.setdefault("xdr_raid_done", {})[ph["id"]] = 1.0
            for k in keys:
                pol = E._respawn_policy(e, {}, mod._slot_key(k))
                cases.append({"phase": ph["id"], "scenario": ph["scenario"], "state": state, "slot": k, "policy": jl(pol)})
    # outside a raid scenario: the host's own policy stands
    for scen in ("moon_patrols_1@moon", "cosmo_patrols_1"):
        e = TMR.Link("PATROL", scen, 2, cid=0x0200000000000112, row=41)
        e.placed = {mod._slot_key("80D5E323/1/5"): {"bubble": 2}}
        cases.append({"phase": None, "scenario": scen, "state": "live", "slot": "80D5E323/1/5",
                      "policy": jl(E._respawn_policy(e, {}, mod._slot_key("80D5E323/1/5")))})
    return {"base": base, "phases": phases, "cases": cases}


# ---- B. end_clear -----------------------------------------------------------------------------------------------------------------------
VARIANTS = {
    "default": None,                                           # the setting absent: DEFAULTS {crota, array, rasputin: delay_s 2}
    "custom": {"crota": {"delay_s": 5.0, "bubbles": [10, 11]}, "array": {"delay_s": 0.5}, "rasputin": {"enabled": False}},
    "empty": {},
    "nobubbles": {"rasputin": {"bubbles": []}, "array": {"delay_s": 3}, "crota": {"delay_s": 1.25, "enabled": True}},
}
AREA_SCEN = {"array": "act_cosmo_m4_dome_c@cosmo", "crota": "cosmo_portal_2@cosmo", "rasputin": "act_cosmo_m6_rasputin@cosmo"}


def part_b():
    out = {"instance": STAGING_INSTANCE, "variants": VARIANTS, "cases": []}
    icfg = IX.config({"xdr_instance": STAGING_INSTANCE})
    areas = IX._load_areas(icfg["areas_file"])
    areas.update(IX.extra_areas(icfg))
    plan = IX.plan(icfg, areas)
    ixns = types.SimpleNamespace(STATE={"plan": plan, "cfg": icfg})
    out["boss_slots"] = {k: plan["by_scenario"][v.split("@")[0]].get("boss_slot") for k, v in AREA_SCEN.items()}
    for vname, setting in VARIANTS.items():
        mod, hub, fleet, sched, ns, E, queued = TMR.fresh()
        mod.STATE["ix"] = ixns
        if setting is not None:
            mod.STATE["cfg"]["end_clear"] = json.loads(json.dumps(setting))
        else:
            mod.STATE["cfg"]["end_clear"] = json.loads(json.dumps(mod.DEFAULTS["end_clear"]))
        cleared = []

        class FakeSO:
            @staticmethod
            def clear_bubble(engine, cfg, log, bubble, source, block_beats=True):
                cleared.append([int(bubble), source])
                return {"squads": [], "actors": [], "blocked": []}
        sys.modules["xdr_squad_objectives"] = FakeSO
        for aid, scen in AREA_SCEN.items():
            e = TMR.Link("OW1", scen, 10, cid=0x0200000000000211, row=1)
            boss = plan["by_scenario"][scen.split("@")[0]]["boss_slot"]
            t_end = 500.0
            acts = BAE.actor_map(icfg.get("boss_actor_end")).get(boss) or []
            ends = {a: t_end for a in acts} if acts else {boss: t_end}
            e.__dict__["xdr_bae_ended"] = ends
            delay = None
            rec = {"variant": vname, "area": aid, "scenario": scen, "boss": boss, "ends": sorted(ends)}
            # the first moment due (a 5 ms grid around every candidate delay)
            due_at = None
            for ms in range(0, 10001, 5):
                d = mod.end_clear_due(e, {}, mono=t_end + ms / 1000.0)
                if d is not None:
                    due_at, delay = ms, jl(list(d))
                    break
            rec["due_ms"] = due_at
            rec["due"] = delay
            cleared.clear()
            mod.end_clear_tick(e, {}, mono=t_end + 20.0)
            mod.end_clear_tick(e, {}, mono=t_end + 21.0)
            rec["cleared"] = list(cleared)
            out["cases"].append(rec)
        sys.modules.pop("xdr_squad_objectives", None)
    return out


# ---- C. NETOPS-2 -------------------------------------------------------------------------------------------------------------------------
class FakeN:
    """netops_x360 as instance_beacon reads it: enabled / world_of_engine / watch / unwatch / hold (+ Hold.update) / release / unit_set / wipe"""

    def __init__(self, ops, members):
        self.ops, self.members, self.n, self.watches = ops, members, 0, []

    def enabled(self):
        return True

    def world_of_engine(self, engine):
        return "W"

    def watch(self, world, squad=None, thresholds=None, on_event=None, ttl_s=None, hits=False, hits_from=None):
        self.n += 1
        w = types.SimpleNamespace(id="w%d" % self.n, status="new", why=None, on_event=on_event,
                                  kind="shield" if hits else "health")
        self.watches.append(w)
        self.ops.append(["watch", squad, [round(float(x), 4) for x in thresholds], bool(hits), hits_from])
        return w

    def unwatch(self, w):
        self.ops.append(["unwatch", w.kind])

    def hold(self, world, squad=None, immune=None, targets=None, **kw):
        ops = self.ops

        class H:
            id = "h1"

            def update(self, immune=None):
                ops.append(["hold_update", bool(immune)])
        self.ops.append(["hold", squad, bool(immune), targets, list(kw.get("except") or [])])
        return H()

    def release(self, h):
        self.ops.append(["release"])

    def unit_set(self, world, squad=None, stagger=None, targets=None):
        self.ops.append(["stagger", squad])

    def wipe(self, world, why=None, callback=None):
        n = len(self.members())
        self.ops.append(["wipe", n])
        return {"sent": n}


def part_c():
    seqs = []

    def run(name, scenario, steps, netops_on=True):
        mod, hub, fleet, sched, ns, E, queued = TMR.fresh()
        T = TMR.now()
        T["now"] = 100.0
        mod.STATE["cfg"]["raid_netops"] = True
        M = TMR._mb()
        inst = M.Inst()
        a = TMR.Link("0009F10000000011", scenario, 8, account=11, cid=111, shared=inst)
        b = TMR.Link("0009F10000000012", scenario, 8, account=12, cid=112, shared=inst)
        for e in (a, b):
            inst.members.append(e)
        logs, ops, notices = [], [], []

        def log(note, **kw):
            n = note[len("instance_beacon_"):] if note.startswith("instance_beacon_") else note
            if n in ("raid_netops", "raid_clones"):
                logs.append([n, kw.get("what")])
            elif n == "raid_restart":
                logs.append([n, kw.get("what"), kw.get("by")])

        class Hub:
            def show_for(self, engine, nid, title, sub="", countdown_s=None, ttl_s=0.0, style="default", cls=None):
                notices.append([nid, countdown_s, False])
                return 1

            def cancel_for(self, engine, nid):
                notices.append([nid, None, True])
                return 1

            def player_for_engine(self, engine):
                return engine.player
        mod.STATE.update(hub=Hub(), log=log, queue=lambda c: None, queue_host=lambda c: None)
        N = FakeN(ops, lambda: [e for e in inst.members if not e.left])
        if netops_on:
            sys.modules["xdr_raid_netops"] = N
        else:
            sys.modules["xdr_raid_netops"] = types.SimpleNamespace(enabled=lambda: False)
        ph = mod._raid_phase_of(a, {})
        out = []
        for s in steps:
            op = s["op"]
            T["now"] = s.get("t", T["now"])
            del logs[:], ops[:], notices[:]
            ans = None
            if op == "place":
                info = {"bubble": 8, "gen": s["gen"]}
                for e in inst.members:
                    e.placed = {mod._slot_key(ph["boss"]): info}
            elif op == "tick":
                if ph.get("shield"):
                    ans = mod.raid_shield_tick(a, {}, now=T["now"])
                else:
                    ans = mod.raid_clones_tick(a, {}, now=T["now"])
            elif op == "event":
                w = N.watches[-1] if N.watches else None
                if w is not None and w.on_event is not None:
                    w.on_event(dict(s["ev"]))
            elif op == "status":
                N.watches[-1].status = s["status"]
            elif op == "done":
                inst.__dict__.setdefault("xdr_raid_done", {})[ph["id"]] = T["now"]
            else:
                raise ValueError(op)
            out.append({"step": s, "answer": ans, "logs": list(logs), "ops": jl(list(ops)), "notices": jl(list(notices))})
        sys.modules.pop("xdr_raid_netops", None)
        seqs.append({"name": name, "scenario": scenario, "netops": netops_on, "steps": out})

    CROTA = "act_moon_m4_uppercitadel"
    run("shield", CROTA, [
        {"op": "tick", "t": 100.0},
        {"op": "place", "gen": 3},
        {"op": "tick", "t": 100.0},
        {"op": "event", "t": 100.5, "ev": {"kind": "hit", "type": 1}},
        {"op": "tick", "t": 101.0},
        {"op": "event", "t": 101.5, "ev": {"kind": "hit", "type": 4, "attacker_xuid": "0009F10000000002"}},
        {"op": "tick", "t": 102.0},
        {"op": "event", "t": 103.0, "ev": {"kind": "hit", "type": 4}},
        {"op": "tick", "t": 110.0},
        {"op": "tick", "t": 114.5},
        {"op": "event", "t": 115.0, "ev": {"kind": "health", "fraction": 0.8, "crossed": 0.8}},
        {"op": "tick", "t": 115.2},
        {"op": "event", "t": 116.5, "ev": {"kind": "health", "fraction": 0.75, "crossed": 0.75}},
        {"op": "tick", "t": 116.6},
        {"op": "tick", "t": 128.7},
        {"op": "place", "gen": 4},
        {"op": "tick", "t": 130.0},
        {"op": "tick", "t": 131.0},
        {"op": "done", "t": 140.0},
        {"op": "tick", "t": 140.0},
        {"op": "tick", "t": 141.0},
    ])
    run("shield_layer_off", CROTA, [
        {"op": "place", "gen": 1},
        {"op": "tick", "t": 100.0},
        {"op": "tick", "t": 101.0},
        {"op": "done", "t": 110.0},
        {"op": "tick", "t": 110.0},
    ], netops_on=False)
    P2 = "moon_portal_2"
    run("clones_health", P2, [
        {"op": "place", "gen": 1},
        {"op": "tick", "t": 100.0},
        {"op": "tick", "t": 101.0},
        {"op": "event", "t": 101.2, "ev": {"kind": "death", "local": False}},
        {"op": "event", "t": 101.4, "ev": {"kind": "health", "fraction": 0.49, "crossed": 0.5}},
        {"op": "tick", "t": 102.0},
        {"op": "tick", "t": 150.0},
        {"op": "tick", "t": 193.0},
        {"op": "tick", "t": 194.0},
    ])
    run("clones_refused_grace", P2, [
        {"op": "place", "gen": 1},
        {"op": "tick", "t": 100.0},
        {"op": "tick", "t": 101.0},
        {"op": "status", "status": "refused"},
        {"op": "tick", "t": 105.0},
        {"op": "tick", "t": 112.0},
        {"op": "tick", "t": 113.0},
        {"op": "tick", "t": 160.0},
    ])
    run("clones_watch_ended", P2, [
        {"op": "place", "gen": 1},
        {"op": "tick", "t": 100.0},
        {"op": "tick", "t": 101.0},
        {"op": "status", "status": "ended"},
        {"op": "tick", "t": 102.0},
        {"op": "event", "t": 102.5, "ev": {"kind": "death"}},
        {"op": "tick", "t": 103.0},
    ])
    run("clones_layer_off", P2, [
        {"op": "place", "gen": 1},
        {"op": "tick", "t": 100.0},
        {"op": "tick", "t": 120.0},
        {"op": "tick", "t": 160.0},
        {"op": "tick", "t": 250.0},
    ], netops_on=False)
    return seqs


# ---- D. raid_respawn on phases the staging world file does not have (latent forms) --------------------------------------------------------------
def part_d():
    """a phase without "adds" and a phase whose adds give no respawn_s: _raid_adds over the raw phase, raid_respawn over the parsed spec"""
    mod, hub, fleet, sched, ns, E, queued = TMR.fresh()
    raw = {"raid": {"phases": [
        {"id": "noadds", "label": "X", "scenario": "act_moon_m6_reactor", "row": 177, "boss": "879F48FA/1/26", "boss_name": "SARDOK"},
        {"id": "nosecs", "label": "Y", "scenario": "moon_portal_2", "row": 176, "boss": "7AE7A451/1/4", "boss_name": "PHOGOTH",
         "adds": {"slots": ["7AE7A451/1/12"]}}]}}
    out = {"world": raw, "adds": {}, "cases": []}
    for ph in raw["raid"]["phases"]:
        a = mod._raid_adds(ph)
        out["adds"][ph["id"]] = None if a is None else {"slots": sorted(a["slots"]), "respawn_s": a["respawn_s"]}
    R = mod.STATE["raid_spec"]
    saved = R["phases"]
    R["phases"] = [dict(saved[0], adds=None), dict(saved[1], adds={"slots": {"7AE7A451/1/12"}, "respawn_s": out["adds"]["nosecs"]["respawn_s"]})]
    for ph, keys in ((R["phases"][0], ["879F48FA/1/20", "879F48FA/1/26"]), (R["phases"][1], ["7AE7A451/1/12", "7AE7A451/1/4"])):
        e = TMR.Link("RAID1", ph["scenario"], 8, cid=0x0200000000000111, row=ph["row"])
        e.placed = {mod._slot_key(k): {"bubble": 8} for k in keys}
        for k in keys:
            out["cases"].append({"phase": ph["id"], "scenario": ph["scenario"], "slot": k, "policy": jl(E._respawn_policy(e, {}, mod._slot_key(k)))})
    R["phases"] = saved
    return out


def main():
    doc = {"latent": part_d(), "respawn": part_a(), "end_clear": part_b(), "netops": part_c()}
    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, sort_keys=True)
    print("y12_g1_ref: respawn %d cases, end_clear %d cases, netops %d sequences -> %s" % (
        len(doc["respawn"]["cases"]), len(doc["end_clear"]["cases"]), len(doc["netops"]), os.path.relpath(OUT)))


if __name__ == "__main__":
    main()
