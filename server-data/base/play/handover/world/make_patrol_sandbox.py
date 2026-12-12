#!/usr/bin/env python3
"""
make_patrol_sandbox.py - the patrol's per-bubble population as a sandbox file (World agent, 2026-10-04).

    python3 play/handover/world/make_patrol_sandbox.py [--check] [--out FILE]

Writes play/handover/world/sandbox_patrol_staging.json, a STAGING file: play sessions do not read it (play/sandbox_patrol.json
stays as it is until a 13-bubble walk passes with it, H55; it needs the working-tree server's R133 / R135 (3)).
Inputs, all in play/handover/:
  world/scenarios/a40/sensors_b<N>.json  the 1.00 slot lists (moved out of the play path by the orchestrator, F640)
  world/patrol_bubbles.json         per squad slot the unit kind and position read in run 20261004T025424Z (summarize.py)
  world/v230_patrol_forms.json      the live V230 hosts' start forms per bundle (capture slot numbers)
  world/v230_slot_types.json        the capture's slot types per bundle, for the index rules (index_rules.py)
Per bubble:
  * ground squads only: unit kinds 80CCB857 (Fallen carrier / skiff), 80CCB8F5 (Walker) and 80CCB82B (with the carriers
    in bubble 12) are left out, as are squads whose unit stood more than 25 above the bubble's median height (airborne)
    and squads no unit was read for (unknown kind);
  * a squad whose unit stood more than 8 below the bubble's median height sits in its staging cells (the live host
    released such squads with hold 2, research F454 / F455). Run 20261004T045359Z (bubble 7's /47, /49, /50, F636)
    showed that hold 2 does NOT bring them out: the units stay 10-14 below the ground the player stands on, unmoved and
    invisible (the radar still shows them); adding the AI objective and task makes them move, but still below ground,
    and both instances where that form was used left the activity at the next transfer (F637). So they are left out
    until a carrier or other release path is known (R135, F627);
  * squads the live host had in an instance's first snapshot (V230, mapped to 1.00 by an index rule that matched every
    capture slot of the bundle) are placed in that start form: their AI objective, the live cell counts, +0x54 / task,
    generation 1, the seed; their objectives get rows with every task byte and +0x18 = 1. With two or more of them in a
    bubble they form a group {"name": "start", "pick": share, "of": [...]} (R142, F649): each visit draws whole entries,
    the share being the live hosts' (seen / offered over that bubble's bundles with 2+ instances, else the pooled share);
  * every other ground squad: one unit per cell, no task (it holds its post); squads with the same cell count form one
    entry with "pick" (R135 (3), F638): a random subset at each placement, sized by the live hosts' start subsets
    (live_start_fraction: the share of start-form squads placed per instance in the bundles seen in 2+ instances);
  * "on_leave": "clear" for the scenario (R133, F635): a bubble's units are taken back when the player leaves it;
  * respawn 90 s after a wipe.
--check also runs every bubble's section through the server's own placement code (server/sre_server/sandbox.py with
tools/ah_ref.py) and encodes each squad row with the client's definitions.
"""
import collections
import json
import os
import re
import statistics
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
HANDOVER = os.path.dirname(HERE)
RE = os.path.dirname(os.path.dirname(HANDOVER))
OUT = os.path.join(HERE, "sandbox_patrol_staging.json")
SCENARIO = "cosmo_patrols_1"
VEHICLE_KINDS = {"80CCB857": "Fallen carrier / skiff (F511)", "80CCB8F5": "Walker (F577)", "80CCB82B": "with the carriers of bubble 12"}
AIR, STAGED = 25.0, 8.0
sys.path.insert(0, HERE)
import index_rules  # noqa: E402


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def clean_rules():
    """bundle -> rule, for bundles whose rule matched every capture slot (others: no start form is used)"""
    v230 = {b: {int(i): t for i, t in d.items()} for b, d in load(os.path.join(HERE, "v230_slot_types.json")).items()}
    n100 = {}
    for f in os.listdir(os.path.join(HERE, "scenarios", "a40")):
        if f.startswith("sensors_b") and f.endswith(".json"):
            for s in load(os.path.join(HERE, "scenarios", "a40", f)).get("slots") or []:
                n100.setdefault(s["bundle"], {})[s["index"]] = s["type"]
    out = {}
    for b in set(v230) & set(n100):
        rules, matched, total, bad = index_rules.rules_for(v230[b], n100[b])
        if matched == total and total:
            out[b] = rules
    return out


def mapped(index, rules):
    add = 0
    for frm, a in rules:
        if index >= frm:
            add = a
    return index + add


def live_start_fraction(forms):
    """Share of a bundle's start-form squads the live hosts placed per instance, pooled over the bundles seen in two or more
    instances (bubble 7: subsets of 1-2 of its 3, F454; bubble 6's A2F66E1A: 22 placements of 10 squads in 4 instances)."""
    placed = offered = 0
    for f in forms.values():
        if f.get("instances", 0) >= 2 and f.get("start"):
            placed += sum(int(x.get("seen", 0)) for x in f["start"].values())
            offered += f["instances"] * len(f["start"])
    return (placed / offered) if offered else 1.0, placed, offered


def build():
    bubbles = load(os.path.join(HERE, "patrol_bubbles.json"))
    forms = load(os.path.join(HERE, "v230_patrol_forms.json"))["bundles"]
    rules = clean_rules()
    frac, n_placed, n_offered = live_start_fraction(forms)
    sections, report = {}, {}
    for b in sorted(bubbles, key=int):
        sl = load(os.path.join(HERE, "scenarios", "a40", "sensors_b%s.json" % b))
        own, seen = [], set()
        for s in sl["slots"]:                 # one sensor can be listed under several registry slots: keep the first
            if s.get("bubble") == int(b) and s["type"] == 1 and (s["bundle"], s["index"]) not in seen:
                seen.add((s["bundle"], s["index"]))
                own.append(s)
        reads = bubbles[b]["squad_reads"]
        zs = [v["pos"][2] for v in reads.values() if v.get("pos") and v.get("kind") not in VEHICLE_KINDS]
        ground_z = statistics.median(zs) if zs else 0.0
        start_entries, objectives, plain, staged, left_out = [], {}, [], [], collections.Counter()
        for s in sorted(own, key=lambda s: (s["bundle"], s["index"])):
            key = "%s/1/%d" % (s["bundle"], s["index"])
            r = reads.get(key)
            if not r or not r.get("kind"):
                left_out["no unit read"] += 1
                continue
            if r["kind"] in VEHICLE_KINDS:
                left_out[r["kind"]] += 1
                continue
            z = (r.get("pos") or [0, 0, ground_z])[2]
            if z > ground_z + AIR:
                left_out["airborne"] += 1
                continue
            form = None
            bundle_forms = forms.get(s["bundle"], {}).get("start", {})
            if s["bundle"] in rules:
                for v_idx, f in bundle_forms.items():
                    if mapped(int(v_idx), rules[s["bundle"]]) == s["index"] and f.get("objective") is not None:
                        form = f
                        break
            if form is not None:
                obj = mapped(int(form["objective"]), rules[s["bundle"]])
                entry = {"select": key, "objective": "%s/3/%d" % (s["bundle"], obj), "units": form["cells"], "generation": 1,
                         "i54": form["i54"], "task": form["task"]}
                if z < ground_z - STAGED:
                    entry["hold"] = 2
                start_entries.append(entry)
                tasks = forms[s["bundle"]].get("ai_objective_tasks", {}).get(str(form["objective"]))
                n_tasks = max(tasks) if tasks else max(1, int(form["task"]) + 1)
                objectives["%s/3/%d" % (s["bundle"], obj)] = n_tasks
            elif z < ground_z - STAGED:
                staged.append(key)
            else:
                plain.append(key)
        if len(start_entries) >= 2:                       # R142 / F649: the live start subsets, whole entries drawn
            share, _p, _o = live_start_fraction({k: v for k, v in forms.items()
                                                 if k in {e["select"].split("/")[0] for e in start_entries}})
            if not _o:
                share = frac
            if share < 0.999:                             # (a pick of 1.0 would read as the integer 1: all stay in instead)
                squads = [{"name": "start", "pick": round(share, 3), "of": list(start_entries)}]
            else:
                squads = list(start_entries)
        else:
            squads = list(start_entries)
        by_cells = collections.defaultdict(list)          # one unit in EVERY cell of the squad (a bare [1] fills only the first)
        for k in plain:
            by_cells[max(1, int(reads[k].get("cells") or 1))].append(k)
        for n, keys in sorted(by_cells.items()):
            entry = {"select": keys, "units": [1] * n}
            if len(keys) >= 2:                            # R135 (3) "pick": a random subset at each placement, sized as the
                entry["pick"] = max(1, int(round(frac * len(keys))))   # live hosts' start subsets (live_start_fraction)
            squads.append(entry)
        if staged:                                        # F636: hold 2 leaves them under the ground, unseen, unmoving
            left_out["staged, stays underground (F636)"] += len(staged)
        if not squads:
            continue
        sec = {"squads": squads, "respawn": {"after": "wipe", "seconds": 90}, "delay": 3.0}
        if objectives:
            sec["objectives"] = [{"slot": k, "tasks": [1] * n, "n": 1} for k, n in sorted(objectives.items())]
        picked = sum(e.get("pick", len(e["select"]) if isinstance(e["select"], list) else 1) for e in squads if "of" not in e)
        group = next((e for e in squads if "of" in e), None)
        sec["_what"] = ("%d squads in the live start form%s, %d one unit per cell (%d placed per visit, drawn at random); left out: %s; kinds: %s"
                        % (len(start_entries), (" (group: a share %.3f drawn per visit)" % group["pick"]) if group else "",
                           len(plain), picked - (0 if group else len(start_entries)), dict(left_out) or "none",
                           dict(collections.Counter(reads[k]["kind"] for k in [e["select"] for e in start_entries] + plain))))
        sections[b] = sec
        report[b] = sec["_what"]
    forms = {}
    for b, sel, what in (("12", ["7C2845CF/1/19", "7C2845CF/1/25"], "the Divide's Walker (unit kind 80CCB8F5) with its 80CCB82B companion, placed directly on the ground, without the two carriers that bring it in the scenario"),
                         ("2", ["51F665BA/1/1"], "bubble 2's Walker (80CCB8F5), placed directly")):
        forms.setdefault("walker", {}).setdefault(SCENARIO, {})[b] = {"squads": [{"select": sel, "units": [1]}], "_what": what}
    hive = {}
    for b in sorted(bubbles, key=int):
        keys = [k for k, v in bubbles[b]["squad_reads"].items() if v.get("kind") in ("80CD02E8", "80CD030C", "80CD045D")]
        if keys:
            by_cells = collections.defaultdict(list)
            for k in sorted(keys):
                by_cells[max(1, int(bubbles[b]["squad_reads"][k].get("cells") or 1))].append(k)
            hive[b] = {"squads": [{"select": ks, "units": [2] * n} for n, ks in sorted(by_cells.items())],
                       "_what": "the Hive candidates of this bubble (unit kinds 80CD02E8 / 030C / 045D, F618), two units per cell"}
    if hive:
        forms["hive"] = {SCENARIO: hive}
    doc = {"_comment": [
        "World agent 2026-10-04 - STAGING, not read by play sessions: written by play/handover/world/make_patrol_sandbox.py (edit",
        "the script, not this file). Patrol Cosmodrome, every bubble with a 1.00 slot list: its ground squads, the live hosts'",
        "start form where the capture's bundle maps cleanly to 1.00, else one unit per cell; carriers, Walkers and airborne",
        "squads left out, and squads in staging cells (F636); ground squads drawn at random with \"pick\" (R135 (3)). Hive kinds (80CD02E8 / 030C /",
        "045D, FINDINGS F618) are in bubbles 0, 8, 19 and 20; 80CD030C is the Thrall (run 20261004T045359Z). \"on_leave\": \"clear\"",
        "(R133, F635) takes a bubble's units back when the player leaves it; without it held placements add up and the client",
        "abandons the activity (F619). R133 is in the working-tree server only until promoted: play this file from there."],
        "default_units": [1], "strict_slots": True, "forms": forms,
        "scenarios": {SCENARIO: {"on_leave": "clear", "bubbles": sections, "beats": [
            {"name": "walker_b2", "on": {"event": "bubble", "bubble": 2}, "delay": 20.0, "form": "walker", "bubble": 2, "once": False,
             "note": "composition the live game never ran: 20 s after the player enters bubble 2, its Walker is placed (strike-like encounter in patrol)"},
            {"name": "walker_b12", "on": {"event": "bubble", "bubble": 12}, "delay": 45.0, "form": "walker", "bubble": 12, "once": False,
             "note": "45 s after the player enters the Divide (bubble 12), one of its three Walker variants (7C2845CF/1/19) is placed"},
            {"name": "hive_b19", "on": {"event": "bubble", "bubble": 19}, "delay": 30.0, "form": "hive", "bubble": 19, "once": False,
             "repeat": 180.0,
             "note": "30 s after the player enters bubble 19, its Hive squads (80CD030C = Thrall, F636) are placed again with two units per cell (an ambush), then again every 180 s while the player stays (R135 (3) repeat; a composition, no live timing known)"}]}}}
    return doc, report


def check(doc):
    sys.path.insert(0, os.path.join(RE, "server"))
    sys.path.insert(0, os.path.join(RE, "tools"))
    from sre_server import sandbox, activityhost  # noqa: E402
    mod, host = activityhost.ref()
    import ws_codec  # noqa: E402
    codec = ws_codec.Codec()
    cfg = {"ah_sandbox_file": OUT}
    loaded, problems = sandbox.load(cfg)
    ok = not problems
    if problems:
        print("load problems:", problems)
    for b in sorted(loaded["scenarios"][SCENARIO]["bubbles"], key=int):
        slots = load(os.path.join(HERE, "scenarios", "a40", "sensors_b%s.json" % b))["slots"]
        rows, notes, placed = sandbox.placement_rows(host, mod, loaded, cfg, SCENARIO, int(b), slots)
        bad = 0
        for r in rows:
            val = r["value"]
            if isinstance(val, dict) and isinstance(val.get(0x48), str):
                val = dict(val)
                val[0x48] = int(val[0x48].split("+")[1])
            try:
                codec.encode_image(int(r["auth"], 16), codec.from_value(int(r["auth"], 16), val)[0])
            except Exception as exc:  # noqa: BLE001
                bad += 1
                if bad < 3:
                    print("  bubble %s row %s does not encode: %s" % (b, r["slot"], exc))
        squads = sum(1 for r in rows if r["slot"]["type"] == 1)
        print("bubble %2s: %3d rows (%d squads, %d objectives), %d not encodable%s" % (
            b, len(rows), squads, len(rows) - squads, bad, ("; notes: " + "; ".join(notes)) if notes else ""))
        ok = ok and not bad
    return ok


def main():
    global OUT
    if "--out" in sys.argv:                               # write elsewhere (e.g. while a run reads the staging file)
        OUT = os.path.abspath(sys.argv[sys.argv.index("--out") + 1])
    doc, report = build()
    text = json.dumps(doc, indent=1) + "\n"
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text)
    for b, what in report.items():
        print("b%-2s %s" % (b, what))
    print("pick fraction %.3f (%d of %d live start placements)" % live_start_fraction(load(os.path.join(HERE, "v230_patrol_forms.json"))["bundles"]))
    if "--check" in sys.argv:
        return 0 if check(doc) else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
