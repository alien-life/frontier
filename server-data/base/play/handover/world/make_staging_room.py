#!/usr/bin/env python3
"""make_staging_room.py [--check]   (World agent, 2026-10-04; H71, orchestrator decision on R192 (3))

Writes play/handover/world/sandbox_patrol_staging.json from the current play file play/sandbox_patrol.json:
the same file with ROOM in it. The client keeps at most 40 squad units alive (F714 / F715 / F716), so each patrol
bubble's arrival population is cut to at most 30 units (worst case of its random draws), and the 10 free places
are used for:
  * bubble 7: a CARRIER 25 s after each arrival (form carrier_b7 = F708's carrier17, verified with room in F715:
    the skiff D7F68DA0/2/19 flies in on path 56/167, squad 17 [2,4,2] drops from it, the skiff leaves on 56/169).
    Squad 17 is taken out of 7's arrival placement for it;
  * bubble 7: an AMBUSH on the area trigger the World agent walked into (F711: ED3C5B0A/29/174, volume
    ED3C5B0A/58/235 at about (-70, -700)); only that trigger is armed (a row in 7's section), and squads 21 / 39
    (left out of the arrival placement for it) come with one unit per cell 2 s after the incident.
  * every bubble keeps a scenario-level "unit_budget": 30 as the server's guard (F714; drawn squads are left out
    first). Walkers stay in 12 (beat walker_b12), the Hive in 19 (hive_b19), bubble 2's Walker beat as before.
The pick counts below are the only population change; kinds and fixed squads are untouched.
Rollback: play/handover/world/sandbox_patrol_pre_h71.json (the play file this was made from).
Needs the server switches ah_beat_rows_as_sent=true (else a bubble with random draws gets two draws, F714 bug A)
and ah_on_leave_held_only=true (F714 bug B)."""
import copy
import hashlib
import json
import os
import random
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
RE = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))
PLAY = os.path.join(HERE, "sandbox_patrol_pre_h71.json")     # the play file before H71 (2026-10-04, 252924e06071f8e3)
OUT = os.path.join(HERE, "sandbox_patrol_staging.json")
SC = "cosmo_patrols_1"
BUDGET = 30

# bubble -> {index of the squad entry in the play file's section: new pick}; None = remove the entry
PICKS = {
    "0": {0: 8, 2: 5},                  # 43 -> 27: 8 of 20 one-cell, 2 of 4 [1,1], 5 of 14 [1,1,1]
    "6": {9: 1, 10: 1, 11: 0},          # 79 -> 29: fixed 23, 1 of 2, 1 of 3 [1,1], 1 of 14 [1,1,1], 0 of 6 six-cell
    "11": {10: 1, 12: 1, 13: 0},        # 64 -> 29: fixed 25, 1 of 5, 1 of 7 [1,1,1], 0 of 6 six-cell
}
B7 = "D7F68DA0"


def ref(t, i):
    return {"0x0": 0xD7F68DA0, "0x4": t, "0x6": i}


def k3(path, node, flag):
    return {"kind": 3, "condition": 0, "command": {"0x0": ref(56, path), "0x8": node, "0xC": flag}, "wait": {}}


def carrier_form():
    arrive = {"0x0": 1, "0x4": 0, "0x8": {"0x8": [k3(167, 0, 1), k3(167, 1, 1)]}}
    depart = {"0x0": 2, "0x4": 0, "0x8": {"0x8": [k3(169, 0, 0), k3(169, 1, 0)]}}
    drop = {"0x0": {"0x0": 1, "0x4": [ref(1, 17)]}, "0x44": 1}

    def actor(cmd, with_drop=False):
        v = {"0x0": 1, "0x4": 0, "0x5": 0, "0x6": 1, "0x90": cmd}
        if with_drop:
            v["0x8A0"] = drop
        return {"slot": B7 + "/2/19", "auth": "80800868", "value": v}

    def sq17(hold):
        return {"select": B7 + "/1/17", "objective": B7 + "/3/20", "units": [2, 4, 2], "generation": 5, "i54": 1,
                "task": 1, "hold": hold}
    first = {"squads": [{"select": B7 + "/1/18", "units": [0], "generation": 5}],
             "objectives": [{"slot": B7 + "/3/20", "tasks": [2, 2], "n": 2}],
             "rows": [actor(arrive)],
             "_what": "F708 / F715: carrier squad 18 and the skiff (actor 2/19) on path 56/167"}
    # the steps are separate forms with their own bubble beats: a form's "then" steps fire once per session only
    # (run 20261004T212234Z: on re-entry the carrier came without its drop), see CARRIER_STEPS
    return {"carrier_b7": {SC: {"7": first}},
            "carrier_b7_drop": {SC: {"7": {"squads": [sq17(3)], "rows": [actor(arrive, True)],
                                           "_what": "squad 17 [2,4,2] in the carrier with the skiff's drop list"}}},
            "carrier_b7_release": {SC: {"7": {"squads": [sq17(2)], "_what": "squad 17 released"}}},
            "carrier_b7_depart": {SC: {"7": {"rows": [actor(depart, True)], "_what": "the skiff leaves on 56/169"}}}}


CARRIER_STEPS = (("carrier_b7", 25.0), ("carrier_b7_drop", 35.0), ("carrier_b7_release", 38.6), ("carrier_b7_depart", 47.0))


def ambush_form():
    return {SC: {"7": {"squads": [{"select": [B7 + "/1/21", B7 + "/1/39"], "units": [1, 1, 1, 1], "generation": 3}],
                       "_what": "ambush on trigger ED3C5B0A/29/174: squads 21 and 39 (not in the arrival placement), "
                                "one unit per cell, 8 units"}}}


def units_of(entry):
    u = entry.get("units")
    return sum(u) if isinstance(u, list) else (u if isinstance(u, int) else 1)


# ---- the public event (bubble 7, bundle ED3C5B0A) ------------------------------------------------------------------
# 1.00's ED3C5B0A holds three event blocks of the same shape (slot list of bubble 7, run 20261004T172818Z):
#   A: player objective 32/0, sequences 5/1-16 and 5/51-58, squads 1/17, 1/28, 1/39 (six cells each, AI objectives
#      3/19, 3/30, 3/41, objects 4/18-50), carrier squad 1/59 with actor 2/60;
#   B: objective 32/61, sequences 5/62-77, 5/112-119, squads 1/78, 1/89, 1/100, carrier 1/120 + actor 2/121;
#   C: objective 32/122, sequences 5/123-139, 5/165-171, carrier 1/140 + actor 2/141, squads 1/142, 1/153;
#   then the 11 triggers 29/172-182 and the volumes / paths. [I] Three public events of the Steppes; which is which is
#   for the HUD to tell (the objective's title shows at state 3, F366). The V230 captures never ran one (F623).
# Block A as three waves. The HUD objective (Auth 0x80802A1B, all members optional and applied as a delta):
#   state 1 (the description's "new objective" event: F366 saw the mission's banner on the first state 1), then 3
#   (title on the HUD); +0x34 the total and +0x30 the waves done (the strike's wave counter, F576); +0xC / +0x10 a
#   timer (sub_356638 / sub_B31120 / sub_B31238, read): value = clamp(base + (now - start) * rate, min, max),
#   remaining = total - (value - base), in clock units of the objective's sensor ([I] the activity clock, 10 per s).
EV_OBJ = "ED3C5B0A/32/0"
# each wave is drawn from the three blocks' squads of that wave (F729: blocks B and C announce the same event; their
# squads stand elsewhere: wave-1 candidates at about (75, -650), (-47, -605), and 1/142; wave 2 (-64, -674), (-40, -673),
# (26, -602); wave 3 (-17, -691), (46, -655)), so the event's fights move around the Steppes from visit to visit
EV_WAVES = (("ED3C5B0A/1/17", "ED3C5B0A/1/78", "ED3C5B0A/1/142"),
            ("ED3C5B0A/1/28", "ED3C5B0A/1/89", "ED3C5B0A/1/153"),
            ("ED3C5B0A/1/39", "ED3C5B0A/1/100"))
EV_SECONDS = 300
EV_START = 60.0                 # seconds after the arrival in 7


def ev_row(value):
    return {"slot": EV_OBJ, "auth": "80802A1B", "value": value}


def ev_wave(i, generation=3):
    return {"select": list(EV_WAVES[i]), "units": [1, 1, 1, 1, 1, 1], "generation": generation, "pick": 1}


def event_forms():
    """Every objective row is the WHOLE objective: the client replaces the Auth image with each row (members not
    sent fall back to their defaults: run 20261004T222326Z, F729), so state, the player mask (per-player objective:
    the local player is a participant only through it), the counter and the timer go into every row."""
    ticks = EV_SECONDS * 10

    def timer(start):
        return {"0x0": 1, "0x4": 0, "0x8": ticks, "0xC": 0, "0x10": ticks, "0x14": start, "0x18": 1.0}

    def obj(state, done, start=None):
        v = {"0x0": state, "0x2C0": -1, "0x30": done, "0x34": 3, "0xC": 0}
        if start is not None and EV_TIMER:     # the countdown keeps its start only where the row's time is known
            v["0xC"], v["0x10"] = 1, timer(start)
        return ev_row(v)
    f = lambda sec: {SC: {"7": sec}}
    return {
        "pe_start": f({"rows": [obj(1, 0, "$time"),
                                {"slot": "ED3C5B0A/5/1", "builder": "sequence", "args": {"start": "$time", "serial": 1}}],
                       "squads": [ev_wave(0)],
                       "_what": "public event start: HUD objective 32/0 at state 1 ('EVENT INCOMING'), mask -1 (the local "
                                "player a participant), 0 of 3%s, sequence 5/1, wave 1 (one of 1/17, 1/78, 1/142, six "
                                "units)" % (", a 300 s timer" if EV_TIMER else "")}),
        "pe_show": f({"rows": [obj(3, 0, EV_START_FACT)],
                      "_what": "the event current: state 3 (title, counter)%s" % (
                          ", the same timer (its start is pe_start's)" if EV_TIMER else "")}),
        "pe_wave2": f({"rows": [obj(3, 1, EV_START_FACT)], "squads": [ev_wave(1)],
                       "_what": "wave 1 down: 1 of 3, wave 2 (one of 1/28, 1/89, 1/153)"}),
        "pe_wave3": f({"rows": [obj(3, 2, EV_START_FACT)], "squads": [ev_wave(2)], "_what": "wave 2 down: 2 of 3, wave 3 (one of 1/39, 1/100)"}),
        "pe_done": f({"rows": [obj(3, 3, EV_START_FACT)], "_what": "wave 3 down: 3 of 3"}),
        "pe_end": f({"rows": [ev_row({"0x0": 0, "0xC": 0})], "_what": "the event's objective off the HUD"}),
        "pe_seq_probe": f({"rows": [{"slot": "ED3C5B0A/5/%d" % i, "builder": "sequence",
                                     "args": {"start": "$time", "serial": 2}} for i in (2, 3, 4, 5)],
                           "_what": "test only: sequences 5/2-5 of block A (what they show or say)"}),
    }


PE_SHOW_DELAY = 4.0
# The HUD countdown: pe_start's row starts it at "$time" (re-stamped at every firing since R201), and every later row
# names the same start with "$beat_time:pe_start" (R201), so the countdown runs on across the event's rows.
EV_TIMER = True
EV_START_FACT = "$beat_time:pe_start"


def event_beats():
    full = lambda n: "sandbox:%s:%s" % (SC, n)
    return [
        {"name": "pe_start", "on": {"event": "bubble", "bubble": 7}, "delay": EV_START, "form": "pe_start", "bubble": 7,
         "once": False, "note": "the Steppes public event, 60 s after each arrival in 7"},
        {"name": "pe_show", "on": {"event": "beat", "name": full("pe_start")}, "delay": PE_SHOW_DELAY, "form": "pe_show",
         "bubble": 7, "once": False},
        {"name": "pe_wave2", "on": [{"event": "squad_wiped", "slot": w} for w in EV_WAVES[0]], "delay": 6.0,
         "form": "pe_wave2", "bubble": 7, "once": False},
        {"name": "pe_wave3", "on": [{"event": "squad_wiped", "slot": w} for w in EV_WAVES[1]], "delay": 6.0,
         "form": "pe_wave3", "bubble": 7, "once": False},
        {"name": "pe_done", "on": [{"event": "squad_wiped", "slot": w} for w in EV_WAVES[2]], "delay": 2.0,
         "form": "pe_done", "bubble": 7, "once": False},
        {"name": "pe_end", "on": [{"event": "beat", "name": full("pe_done"), "delay": 8.0},
                                  {"event": "beat", "name": full("pe_start"), "delay": EV_SECONDS + 2.0}],
         "form": "pe_end", "bubble": 7, "once": False, "note": "event over: done, or the timer ran out"},
    ]


# ---- patrol missions (bundle 2C634236, global; F730) -------------------------------------------------------------------
# 1.00's patrol scenario holds the Cosmodrome's patrol missions as player objectives 2C634236/32/12-110 (titles read on the
# HUD, F730; types from Destinypedia: kill 12-13, item 14-55, VIP 57-64, survey 65-82, scan 84-110), objective 32/0
# "MISSIONS AVAILABLE", ten world objects 4/2-11 ([I] the beacons; V230's 0EC11855/4/1-11 were hidden while a mission ran
# and shown again after it) and scan targets 4/67-97. Two missions are built for the Steppes:
#   COSMODROME CORDON (32/12, kill): a target squad (D7F68DA0/1/25, six units) named at +0x38; done when it is wiped;
#   SOUTHSIDE HOLDING (32/68, survey): area trigger ED3C5B0A/29/177 armed for it ([I] near the landing: the V230 player
#     entered it 21 s after arriving); done when the client reports it.
# A mission starts on a beacon's "interaction" incident naming a beacon slot ([I]: the pickup incident is not yet seen
# in a 1.00 run), and CORDON also 20 s after the public event is over. Each row is the whole objective (F729).
PM = "2C634236"
PM_BEACONS = ["%s/4/%d" % (PM, i) for i in range(2, 12)]
PM_TARGET = B7 + "/1/25"
PM_TRIGGER = "ED3C5B0A/29/177"
PM_REWARD = "kill_captain"      # [I] a placeholder until the mitm-watcher's completion-reward hook (R row) is agreed


def pm_obj(index, state, target=None):
    v = {"0x0": state, "0x2C0": -1}
    if target:
        v["0x38"] = "$slot:" + target
    return {"slot": "%s/32/%d" % (PM, index), "auth": "80802A1B", "value": v}


# Beacons (F733 / R204): a world object takes its placement from +8 at creation; +8 = the local player's player-sensor
# slot (the type-12 slot the server binds the player to: the sensor dump's first, 4786C0E0/12/5) puts it at the player.
# The other beacons keep their own placement variants (about 500 m north of the landing). Generations are "$time" so
# every arrival, hide and show is a fresh object (a one-shot beacon used before works again; a lower generation would
# be ignored).
PM_PLAYER_SENSOR = "4786C0E0/12/5"


def beacon_row(slot, exists, at_player=False):
    return {"slot": slot, "auth": "808007D9", "value": {"0x0": "$time", "0x4": 1 if exists else 0,
                                                        "0x8": "$slot:" + PM_PLAYER_SENSOR if at_player else "$noslot",
                                                        "0x10": {"0x0": 0}}}


def beacons(exists):
    return [beacon_row(b, exists, at_player=(i == 0)) for i, b in enumerate(PM_BEACONS)]


def patrol_arrival_rows():
    return [pm_obj(0, 3)] + beacons(True)


def patrol_forms():
    f = lambda sec: {SC: {"7": sec}}
    return {
        "pm_cordon_start": f({"rows": [pm_obj(0, 0), pm_obj(12, 3, PM_TARGET)] + beacons(False),
                              "squads": [{"select": PM_TARGET, "units": [2, 2, 2], "generation": 7}],
                              "_what": "COSMODROME CORDON: the target squad 1/25 (six units), progress from its kills"}),
        "pm_cordon_done": f({"rows": [pm_obj(12, 4, PM_TARGET)], "_what": "COSMODROME CORDON complete"}),
        "pm_cordon_end": f({"rows": [pm_obj(12, 0), pm_obj(0, 3)] + beacons(True), "_what": "back to MISSIONS AVAILABLE, beacons back"}),
        "pm_south_start": f({"rows": [pm_obj(0, 0), pm_obj(68, 3)] + beacons(False) + [
                                      {"slot": PM_TRIGGER, "auth": "80800463", "value": {"0x0": 1, "0x4": "$time"}}],
                             "_what": "SOUTHSIDE HOLDING: area trigger 29/177 armed"}),
        "pm_south_done": f({"rows": [pm_obj(68, 4), {"slot": PM_TRIGGER, "auth": "80800463", "value": {"0x0": 0, "0x4": 0}}],
                            "_what": "SOUTHSIDE HOLDING complete; the trigger disarmed"}),
        "pm_south_end": f({"rows": [pm_obj(68, 0), pm_obj(0, 3)] + beacons(True), "_what": "back to MISSIONS AVAILABLE, beacons back"}),
    }


def patrol_beats():
    full = lambda n: "sandbox:%s:%s" % (SC, n)
    half = len(PM_BEACONS) // 2
    return [
        # the pickup incident carries no slot reference (F733): key on its integer list ("interaction" = 1259, [I])
        {"name": "pm_pickup_cordon", "on": {"event": "incident", "match": "interaction"}, "delay": 1.0,
         "form": "pm_cordon_start", "bubble": 7, "once": False, "note": "[I] a beacon used (interaction) -> CORDON"},
        {"name": "pm_after_cordon", "on": {"event": "beat", "name": full("pm_cordon_end")}, "delay": 10.0,
         "form": "pm_south_start", "bubble": 7, "once": False, "note": "SOUTHSIDE HOLDING after CORDON"},
        {"name": "pm_after_event", "on": {"event": "beat", "name": full("pe_end")}, "delay": 20.0, "form": "pm_cordon_start",
         "bubble": 7, "once": False, "note": "a patrol mission after the public event"},
        {"name": "pm_cordon_done", "on": {"event": "squad_wiped", "slot": PM_TARGET}, "delay": 2.0, "form": "pm_cordon_done",
         "bubble": 7, "once": False, "loot": PM_REWARD},
        {"name": "pm_cordon_end", "on": {"event": "beat", "name": full("pm_cordon_done")}, "delay": 6.0,
         "form": "pm_cordon_end", "bubble": 7, "once": False},
        {"name": "pm_south_done", "on": {"event": "incident", "match": "trigger", "slot": PM_TRIGGER}, "delay": 1.0,
         "form": "pm_south_done", "bubble": 7, "once": False, "loot": PM_REWARD},
        {"name": "pm_south_end", "on": {"event": "beat", "name": full("pm_south_done")}, "delay": 6.0,
         "form": "pm_south_end", "bubble": 7, "once": False},
    ]


# ---- walk into the Rocketyard's trigger, start the Devils' Lair (F731) ---------------------------------------------------
# The patrol's Rocketyard (bubble 20: the strike's start bubble, same bundles F447F610 / 3D2FA81A) has one player trigger,
# 3D2FA81A/29/84 ([I] its volume is the Lair approach; where it stands is for a live read). It is armed on arrival in 20,
# and its incident fires beat lair_entry, whose "chain" asks the server to send the player into The Devils' Lair
# (activity 234, the strike's director launch index, F552 / F577) the way `sandbox_ctl chain 234` does (R178 / H61:
# the activity record {234, done} after its reward progressions, then Lifetime 8; with the patch "Chain: launch the
# activity the server marks done" orbit launches 234). The "chain" beat key is requested from the mitm-watcher (R203);
# until it exists the beat sends nothing. The strike's own population (play/sandbox_strike.json's cosmo_portal_1
# section, its forms and index map) is merged in, so the chained strike is populated under the patrol's sandbox file.
LAIR_TRIGGER = "3D2FA81A/29/84"
LAIR_ACTIVITY = 234
STRIKE = os.path.join(RE, "play", "sandbox_strike.json")


def add_strike(d):
    strike = json.load(open(STRIKE))
    d["scenarios"]["cosmo_portal_1"] = copy.deepcopy(strike["scenarios"]["cosmo_portal_1"])
    for name, per in strike.get("forms", {}).items():
        if "cosmo_portal_1" in per:
            d["forms"].setdefault(name, {})["cosmo_portal_1"] = copy.deepcopy(per["cosmo_portal_1"])
    d.setdefault("index_map", {}).update(strike.get("index_map") or {})


def lair_beats():
    return [{"name": "lair_entry", "on": {"event": "incident", "match": "trigger", "slot": LAIR_TRIGGER}, "delay": 1.0,
             "bubble": 20, "once": False, "chain": {"activity": LAIR_ACTIVITY, "seconds": 2},
             "note": "walking into the Rocketyard's trigger sends the player into The Devils' Lair (needs the 'chain' beat "
                     "key, R203, and the client patch 'Chain: launch the activity the server marks done')"}]


# ---- patrol missions in the other bubbles (F732) -----------------------------------------------------------------------
# One of each type outside the Steppes, by Destinypedia's area for the mission (research/refs/sandbox/destinypedia_Patrol
# .wiki) and the bubble numbers of F420 (12 = The Divide, 3 = The Breach, 13 = Dock 13, [I]). Each starts 25 s after
# an arrival in its bubble (a beacon pickup in 1.00 is not known yet), its rows are the whole objective (F729), and it
# ends with a completion beat that rolls PM_REWARD (until the reward hook of R202 is named) and puts MISSIONS AVAILABLE
# back. Kill / VIP: a target squad named at +0x38 (HUD progress from its kills), done when it is wiped. Survey / scan:
# an area trigger of the bubble armed for it, done when the client reports it ([I] a scan in the live game is an
# interaction with a scan point; the trigger stands in for it). Arriving in any bubble clears all of them first.
MISSIONS = [
    {"name": "pm_sweep", "obj": 13, "bubble": 12, "kind": "kill", "title": "SWEEP AND CLEAR",
     "target": "EB6A66ED/1/27", "units": [3, 3], "generation": 9, "own_squad": True},   # Dregs (80CD0147)
    {"name": "pm_ants", "obj": 78, "bubble": 12, "kind": "reach", "title": "LIKE A BUNCH OF ANTS",
     "trigger": "7C2845CF/29/129", "after": "pm_sweep"},                    # The Divide's survey, after the kill mission
    {"name": "pm_goodfight", "obj": 60, "bubble": 3, "kind": "kill", "title": "FIGHT THE GOOD FIGHT",
     "target": "4E11EC55/1/2", "units": [5], "generation": 9, "own_squad": True},   # the Breach's crew of five
    {"name": "pm_touchy", "obj": 110, "bubble": 13, "kind": "reach", "title": "TOUCHY LITTLE THINGS",
     "trigger": "7556A7BB/29/9"},                                            # Dock 13's scan
]
PM_START_DELAY = 25.0
PM_ALL_OBJECTIVES = sorted({12, 68} | {m["obj"] for m in MISSIONS})
PM_BUBBLES = [0, 2, 3, 4, 6, 7, 8, 9, 11, 12, 13, 19, 20]


def more_mission_forms():
    f = lambda b, sec: {SC: {str(b): sec}}
    out = {"pm_reset": f(7, {"rows": [pm_obj(n, 0) for n in PM_ALL_OBJECTIVES] + [pm_obj(0, 3)],
                             "_what": "every patrol mission off, MISSIONS AVAILABLE on (at each arrival)"})}
    for m in MISSIONS:
        b = m["bubble"]
        if m["kind"] == "kill":
            start = {"rows": [pm_obj(0, 0), pm_obj(m["obj"], 3, m["target"])],
                     "squads": [{"select": m["target"], "units": m["units"], "generation": m["generation"]}]}
            done = {"rows": [pm_obj(m["obj"], 4, m["target"])]}
        else:
            start = {"rows": [pm_obj(0, 0), pm_obj(m["obj"], 3),
                              {"slot": m["trigger"], "auth": "80800463", "value": {"0x0": 1, "0x4": "$time"}}]}
            done = {"rows": [pm_obj(m["obj"], 4), {"slot": m["trigger"], "auth": "80800463", "value": {"0x0": 0, "0x4": 0}}]}
        start["_what"] = "%s (32/%d): start" % (m["title"], m["obj"])
        done["_what"] = "%s complete" % m["title"]
        out[m["name"] + "_start"] = f(b, start)
        out[m["name"] + "_done"] = f(b, done)
        out[m["name"] + "_end"] = f(b, {"rows": [pm_obj(m["obj"], 0), pm_obj(0, 3)], "_what": "back to MISSIONS AVAILABLE"})
    return out


def more_mission_beats():
    full = lambda n: "sandbox:%s:%s" % (SC, n)
    out = [{"name": "pm_reset", "on": [{"event": "bubble", "bubble": b} for b in PM_BUBBLES], "delay": 0.5,
            "form": "pm_reset", "bubble": 7, "once": False, "note": "a patrol mission belongs to its bubble"}]
    for m in MISSIONS:
        n, b = m["name"], m["bubble"]
        on = ({"event": "beat", "name": full(m["after"] + "_end"), "delay": 10.0} if m.get("after")
              else {"event": "bubble", "bubble": b})
        out.append({"name": n + "_start", "on": on, "delay": PM_START_DELAY, "form": n + "_start", "bubble": b,
                    "once": False, "note": "%s, %s" % (m["title"], m["kind"])})
        done_on = ({"event": "squad_wiped", "slot": m["target"]} if m["kind"] == "kill"
                   else {"event": "incident", "match": "trigger", "slot": m["trigger"]})
        out.append({"name": n + "_done", "on": done_on, "delay": 2.0, "form": n + "_done", "bubble": b, "once": False,
                    "loot": PM_REWARD})
        out.append({"name": n + "_end", "on": {"event": "beat", "name": full(n + "_done")}, "delay": 6.0,
                    "form": n + "_end", "bubble": b, "once": False})
    return out


# ---- the Divide's public event: the Fallen Walker (bubble 12, bundle 7C2845CF; F733) ------------------------------------
# 7C2845CF has the event shape of ED3C5B0A (slot list of bubble 12): three blocks A (0-42), B (43-85), C (86-128), each
# with a player objective (32/0, 32/43, 32/86), sequences, a type-24 slot, six squads - the Walker (1/19, 1/62, 1/105;
# kind 80CCB8F5), two carriers (80CCB857) with actor slots between them, an 80CCB82B, a Dreg and a two-cell Vandal or
# Dreg squad - one AI objective and world objects; then the six triggers 29/129-138 and per block a type-37 boss slot
# (37/131, /135, /139; Auth 0x80802213 {s31 counter, slot reference}) and a type-33 filter. Block A is built: HUD
# objective 32/0 (whole rows, mask -1, an 8-minute countdown by "$beat_time"), sequence 5/1, the Walker 1/19 with
# 1/25 and the escorts 1/26 (one Dreg) and 1/27 (two Vandal cells, [2, 2]); done when the Walker's squad is wiped.
# The boss bar is NOT in the play beats: in the strike the type-37 row named the ACTOR after the Walker's squad
# (634863C2/37/20 -> 2/4, F574 / F700), here that is actor 7C2845CF/2/20, whose character is not identified; the test
# form "pw_bossbar" (actor 2/20 spawned, 37/131 {1, actor 2/20}) is for a run to decide.
WE = "7C2845CF"
WE_OBJ = WE + "/32/0"
WE_WALKER = WE + "/1/19"
WE_SECONDS = 480
WE_START = 45.0                 # as the old walker_b12 beat


def walker_event_forms():
    ticks = WE_SECONDS * 10

    def obj(state, done, start):
        v = {"0x0": state, "0x2C0": -1, "0x30": done, "0x34": 1, "0xC": 1,
             "0x10": {"0x0": 1, "0x4": 0, "0x8": ticks, "0xC": 0, "0x10": ticks, "0x14": start, "0x18": 1.0}}
        return {"slot": WE_OBJ, "auth": "80802A1B", "value": v}
    f = lambda sec: {SC: {"12": sec}}
    start = "$beat_time:pw_start"
    return {
        "pw_start": f({"rows": [obj(1, 0, "$time"),
                                {"slot": WE + "/5/1", "builder": "sequence", "args": {"start": "$time", "serial": 1}}],
                       "squads": [{"select": [WE_WALKER, WE + "/1/25", WE + "/1/26"], "units": [1], "generation": 5},
                                  {"select": WE + "/1/27", "units": [2, 2], "generation": 5}],
                       "_what": "the Walker event: HUD objective 32/0 at state 1 with an 8-minute countdown and 0 of 1, "
                                "sequence 5/1, the Walker 1/19 with 1/25 and escorts 1/26, 1/27 (7 units)"}),
        "pw_show": f({"rows": [obj(3, 0, start)], "_what": "the event current: state 3"}),
        "pw_done": f({"rows": [obj(3, 1, start)], "_what": "the Walker down: 1 of 1"}),
        "pw_end": f({"rows": [{"slot": WE_OBJ, "auth": "80802A1B", "value": {"0x0": 0, "0xC": 0}}],
                     "_what": "the event's objective off the HUD"}),
        "pw_bossbar": f({"rows": [{"slot": WE + "/2/20", "builder": "actor",
                                   "args": {"spawn": True, "generation": 1, "hold": 0, "mode": 0}},
                                  {"slot": WE + "/37/131", "auth": "80802213", "value": {"0x0": 1, "0x4": "$slot:%s/2/20" % WE}}],
                         "_what": "TEST: the strike's boss-bar pattern on block A (actor 2/20 and type-37 131)"}),
    }


def walker_event_beats():
    full = lambda n: "sandbox:%s:%s" % (SC, n)
    return [
        {"name": "pw_start", "on": {"event": "bubble", "bubble": 12}, "delay": WE_START, "form": "pw_start", "bubble": 12,
         "once": False, "note": "the Divide's public event, the Fallen Walker, 45 s after each arrival in 12"},
        {"name": "pw_show", "on": {"event": "beat", "name": full("pw_start")}, "delay": 4.0, "form": "pw_show",
         "bubble": 12, "once": False},
        {"name": "pw_done", "on": {"event": "squad_wiped", "slot": WE_WALKER}, "delay": 2.0, "form": "pw_done",
         "bubble": 12, "once": False, "loot": "kill_boss"},
        {"name": "pw_end", "on": [{"event": "beat", "name": full("pw_done"), "delay": 8.0},
                                  {"event": "beat", "name": full("pw_start"), "delay": WE_SECONDS + 2.0}],
         "form": "pw_end", "bubble": 12, "once": False, "note": "event over: the Walker down, or the timer ran out"},
    ]


def worst_case(section):
    """the most units the section's arrival placement can ask (the k largest of each draw)"""
    tot = 0
    for e in section.get("squads") or []:
        sel = e["select"] if isinstance(e["select"], list) else [e["select"]]
        k = e.get("pick")
        n = len(sel) if k is None else min(len(sel), int(k))
        tot += n * units_of(e)
    return tot


def build():
    src = json.load(open(PLAY))
    d = copy.deepcopy(src)
    sc = d["scenarios"][SC]
    sc["unit_budget"] = BUDGET
    for b, changes in PICKS.items():
        sq = sc["bubbles"][b]["squads"]
        for i, k in changes.items():
            sq[i]["pick"] = k
    b7 = sc["bubbles"]["7"]
    keep = []
    for e in b7["squads"]:
        sel = e["select"] if isinstance(e["select"], list) else [e["select"]]
        if sel == [B7 + "/1/17"]:
            continue                                    # squad 17 comes by carrier
        if sorted(sel) == sorted([B7 + "/1/21", B7 + "/1/39"]):
            continue                                    # 21 / 39 are the ambush
        if len(sel) == 4 and all(s.startswith(B7 + "/1/") for s in sel):
            e = dict(e, pick=2)                         # 29/31/37/45 [1,1]: 2 of 4
        if sorted(sel) == sorted([B7 + "/1/25", B7 + "/1/33"]):
            e = {k: v for k, v in e.items() if k != "pick"}
            e["select"] = B7 + "/1/33"                  # 33 [1,1,1]; 25 is the patrol mission's target (PM_TARGET)
        if all(s.startswith("ED3C5B0A/1/") for s in sel):
            continue                                    # the public event's own squads (EVENT) are not ambient
        keep.append(e)
    b7["squads"] = keep
    b7["objectives"] = [o for o in b7.get("objectives", []) if o.get("slot") != B7 + "/3/20"]
    b7["rows"] = [{"slot": "ED3C5B0A/29/174", "auth": "80800463", "value": {"0x0": 1, "0x4": 0}},    # arm only the trigger of volume 58/235 (F711)
                  {"slot": EV_OBJ, "auth": "80802A1B", "value": {"0x0": 0, "0xC": 0}}]           # no event objective on arrival
    b7["rows"] += patrol_arrival_rows()
    b7["_what"] = ("H71 room: 35, 43 fixed, 2 of 4 [1,1], 33 [1,1,1] = 13 units on arrival; squad 17 by carrier "
                   "(beats carrier_b7*, +9), squads 21 / 39 by ambush (beat ambush_b7, +8), the public event's waves "
                   "(beats pe_*, +6 each)")
    d["forms"].update(carrier_form())
    d["forms"]["ambush_b7"] = ambush_form()
    names = {n for n, _d in CARRIER_STEPS} | {"ambush_b7"}
    sc["beats"] = [bt for bt in sc["beats"] if bt.get("name") not in names]
    for n, delay in CARRIER_STEPS:
        sc["beats"].append({"name": n, "on": {"event": "bubble", "bubble": 7}, "delay": delay, "form": n, "bubble": 7,
                            "once": False, "note": "dropship in 7, step at +%.1f s after each arrival (F715, H71)" % delay})
    sc["beats"].append({"name": "ambush_b7", "on": {"event": "incident", "match": "trigger", "slot": "ED3C5B0A/29/174"},
                        "delay": 2.0, "form": "ambush_b7", "bubble": 7, "once": False,
                        "note": "area trigger ED3C5B0A/29/174 (volume 58/235, F711) places squads 21 and 39"})
    d["forms"].update(event_forms())
    d["forms"].update(patrol_forms())
    d["forms"].update(more_mission_forms())
    for m in MISSIONS:                                   # a target squad comes with its mission, not on arrival
        if m.get("own_squad"):
            sec = sc["bubbles"][str(m["bubble"])]
            sec["squads"] = [e for e in sec["squads"] if e.get("select") != m["target"]]
    add_strike(d)
    sc["bubbles"]["20"].setdefault("rows", [])
    sc["bubbles"]["20"]["rows"] = [r for r in sc["bubbles"]["20"]["rows"] if r.get("slot") != LAIR_TRIGGER] + [
        {"slot": LAIR_TRIGGER, "auth": "80800463", "value": {"0x0": 1, "0x4": 0}}]
    d["forms"].update(walker_event_forms())
    extra = event_beats() + patrol_beats() + lair_beats() + more_mission_beats() + walker_event_beats()
    names = {bt["name"] for bt in extra} | {"walker_b12"}      # the Divide's Walker now comes as its public event
    sc["beats"] = [bt for bt in sc["beats"] if bt.get("name") not in names] + extra
    sha = hashlib.sha256(open(PLAY, "rb").read()).hexdigest()[:16]
    d["_comment"] = [
        "World agent 2026-10-04 - STAGING for H71 (written by play/handover/world/make_staging_room.py from "
        "play/sandbox_patrol.json %s): the play file with room. Arrival populations at most 30 units per bubble "
        "(F716: the client keeps 40 alive), a carrier in bubble 7 25 s after each arrival, an ambush on area trigger "
        "ED3C5B0A/29/174, and the Steppes public event (bundle ED3C5B0A, block A: HUD objective 32/0, waves 1/17, "
        "1/28, 1/39) 60 s after each arrival. Needs ah_beat_rows_as_sent=true and ah_on_leave_held_only=true (F714)." % sha] + (
        src.get("_comment") or [])[1:]
    return d


def check(doc):
    sys.path.insert(0, os.path.join(RE, "server"))
    sys.path.insert(0, os.path.join(RE, "tools"))
    from sre_server import sandbox, activityhost  # noqa: E402
    import actor_commands  # noqa: E402
    import ws_codec  # noqa: E402
    mod, host = activityhost.ref()
    codec = actor_commands.Codec()
    cfg = {"ah_sandbox_file": OUT}
    loaded, problems = sandbox.load(cfg)
    ok = not problems
    if problems:
        print("load problems:", problems)

    def ik(v):
        if isinstance(v, dict):
            return {(int(k, 0) if isinstance(k, str) and k.startswith("0x") else k): ik(x) for k, x in v.items()}
        return [ik(x) for x in v] if isinstance(v, list) else v

    def encode(rows, label):
        bad = 0
        for r in rows:
            if r.get("builder"):
                continue
            val = activityhost._subst(r["value"], {"time": 1000, "beat_time:pe_start": 990, "beat_time:pw_start": 990})
            try:
                img, fl = codec.from_value(int(r["auth"], 16), val)
                codec.encode_image(int(r["auth"], 16), img, fl, ws_codec.BitWriter())
            except Exception as exc:  # noqa: BLE001
                bad += 1
                print("  %s: %s does not encode: %s" % (label, r["slot"], exc))
        return bad

    sc = loaded["scenarios"][SC]
    for b in sorted(sc["bubbles"], key=int):
        path = os.path.join(HERE, "scenarios", "a40", "sensors_b%s.json" % b)
        slots = json.load(open(path))["slots"] if os.path.exists(path) else []
        draws = []
        for seed in range(40):
            rows, notes, placed = sandbox.placement_rows(host, mod, loaded, cfg, SC, int(b), slots, rng=random.Random(seed))
            draws.append(sum(sum(p["counts"]) for p in placed.values()))
        bad = encode(rows, "bubble %s" % b)
        wc = worst_case(sc["bubbles"][b])
        print("bubble %2s: worst case %2d units (file), drawn %d-%d over 40 draws, %d not encodable%s" % (
            b, wc, min(draws), max(draws), bad, ("; notes: " + "; ".join(n for n in notes if "budget" in n)) if notes else ""))
        ok = ok and not bad and max(draws) <= BUDGET
    slots7 = json.load(open(os.path.join(HERE, "scenarios", "a40", "sensors_b7.json")))["slots"]
    for form in [n for n, _d in CARRIER_STEPS] + ["ambush_b7"] + sorted(event_forms()) + sorted(patrol_forms()) \
            + sorted(more_mission_forms()) + sorted(walker_event_forms()):
        for b, sec in loaded["forms"][form][SC].items():
            path = os.path.join(HERE, "scenarios", "a40", "sensors_b%s.json" % b)
            slots_b = json.load(open(path))["slots"]
            steps = [sec] + list(sec.get("then") or [])
            bad = 0
            for i, st in enumerate(steps):
                rows, notes, _p = sandbox.placement_rows(host, mod, loaded, cfg, SC, int(b), slots_b, section=st)
                bad += encode(rows, "%s step %d" % (form, i))
                wanted = len(st.get("rows") or []) + len(st.get("squads") or []) + len(st.get("objectives") or [])
                if len(rows) < wanted:              # a row dropped (strict_slots: the slot is not in the bubble's list)
                    bad += 1
                    print("  %s step %d (bubble %s): %d rows built of %d; notes %s" % (form, i, b, len(rows), wanted, notes))
            print("form %s (bubble %s): %d steps, %d not encodable" % (form, b, len(steps), bad))
        ok = ok and not bad
    return ok


def main():
    doc = build()
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(json.dumps(doc, indent=1) + "\n")
    print("wrote", OUT, hashlib.sha256(open(OUT, "rb").read()).hexdigest()[:16])
    if "--check" in sys.argv:
        return 0 if check(doc) else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
