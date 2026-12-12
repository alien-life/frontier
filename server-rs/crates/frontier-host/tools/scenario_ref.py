#!/usr/bin/env python3
"""Reference table of the scenario every activity row resolves to (Y5, L1b runs/20261028T121554Z-pt8t1-l1brb3: row 346 on Rust went to
act_cosmo_m0_highway how=unknown, the Python to cosmo_portal_2@cosmo how=directory). Runs the Python's own resolution over composed
lane settings: destiny_re/server/sre_server/scenarios.choose with the wrappers bap_x360.handle lays over it, in its order -
m4_earth_x360 (xdr_earth_overlay "scenarios" + "variants": scenarios_earth/ and variants_earth.json by default), the xdr_handlers_early
slices (venus_launch_x360 standins, cosmo_roam_x360 xdr_cosmo.variants), pvp_x360 (xdr_pvp_overlay "scenarios"), then the
xdr_handlers slices (cosmo_objects_x360 patrol_bubbles) - and activityhost.scenario_for over Engine._cfg's composition (the name and
checksum the client is told). Every activity row of content/data/director_rows.json plus every row a variants table names.

Writes tests/data/scenario_ref.json: per composition the bap-gateway settings the resolution reads (container paths /rpcs3/ ->
"@ROOT@/", the checkout root) and per row {how, fallback, scenario, dir, variant, settings, told}. tests/scenario_ref.rs loads the
same settings into frontier_host::content::Content and compares row by row. A chain launch (ah_chain <row>) and a 0x06 launch both
resolve through this one choose (service.rs instance_for_launch / make_instance), so one table covers both.

Run (from the checkout root): XeniaDestiny/server-rs/tools/capped.sh python3 XeniaDestiny/server-rs/crates/frontier-host/tools/scenario_ref.py
[--compose <name>=<composed settings file> ...]   default: the L1b lanes' compositions below (server/composed/, untracked)."""
import argparse
import importlib.util
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
ROOT = os.path.dirname(XD)
RE = os.path.join(ROOT, "destiny_re")
HANDLERS = os.path.join(XD, "server", "handlers")
OUT = os.path.join(HERE, "..", "tests", "data", "scenario_ref.json")
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(RE, "server"))

# the L1b lanes' compositions (play_x360.sh writes them; untracked): staging's layers on the patrol (l1brb3, the 346 fault), the
# Moon / Hellmouth recipe with Venus on (l1brh2: venus standins + the Moon roots)
DEFAULT_COMPOSE = [
    ("l1brb3_staging_patrol", "server/composed/settings_patrol_play_p1586895_agent.txt"),
    ("l1brh2_moon", "server/composed/settings_patrol_play_p1532120_agent.txt"),
]
KEEP_PREFIX = ("ah_", "xdr_earth", "xdr_cosmo", "xdr_venus", "xdr_pvp", "xdr_handlers", "xdr_tower", "xdr_wall")

from sre_server import activityhost, control, loot, scenarios  # noqa: E402


def load(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def host_paths(v):
    if isinstance(v, str):
        return ROOT + "/" + v[len("/rpcs3/"):] if v.startswith("/rpcs3/") else v
    if isinstance(v, list):
        return [host_paths(x) for x in v]
    if isinstance(v, dict):
        return {k: host_paths(x) for k, x in v.items()}
    return v


def norm(v):
    """host paths -> @ROOT@ (both sides compare the normalized form)"""
    if isinstance(v, str):
        v = os.path.normpath(v) if v.startswith(ROOT + "/") else v
        return "@ROOT@/" + v[len(ROOT) + 1:] if v.startswith(ROOT + "/") else v
    if isinstance(v, (list, tuple)):
        return [norm(x) for x in v]
    if isinstance(v, dict):
        return {str(k): norm(x) for k, x in v.items()}
    if isinstance(v, set):
        return sorted(norm(x) for x in v)
    return v


def compose_bap(settings_file):
    with tempfile.TemporaryDirectory() as td:
        out = os.path.join(td, "rules.json")
        subprocess.run([sys.executable, os.path.join(XD, "server", "make_rules.py"), "--base", os.path.join(RE, "server", "rules.json"),
                        "--patch", os.path.join(XD, "server", "rules_patch_x360.json"), "--settings", settings_file, "--out", out],
                       check=True, stdout=subprocess.DEVNULL)
        rules = json.load(open(out, encoding="utf-8"))
    bap = next(r for r in rules["rules"] if r.get("name") == "bap-gateway")
    return host_paths(bap.get("settings") or {})


def fresh_modules():
    """a clean scenarios module state per composition: the handlers wrap module attributes once per process"""
    for name in list(sys.modules):
        if name.startswith("xdr_ref_"):
            del sys.modules[name]
    for attr in ("scan", "_table", "choose"):
        f = getattr(scenarios, attr)
        while hasattr(f, "orig"):
            f = f.orig
        setattr(scenarios, attr, f)
    scenarios._CACHE.clear()
    scenarios._TABLES.clear()


TOWER = {}


def install(s):
    """bap_x360.handle's order: _earth_overlay, xdr_handlers_early, _pvp_overlay, xdr_handlers (only the scenario wrappers)"""
    log = lambda *a, **k: None  # noqa: E731
    installed = []
    earth = s.get("xdr_earth_overlay")
    if earth:
        feats = [f for f in (earth if isinstance(earth, list) else [earth]) if f in ("scenarios", "variants")]
        m = load(os.path.join(HANDLERS, "m4_earth_x360.py"), "xdr_ref_m4_earth")
        m.install(feats, s, log)
        installed.append(("m4_earth_x360", feats))
    for name in s.get("xdr_handlers_early") or []:
        if name == "venus_launch_x360.py":
            load(os.path.join(HANDLERS, name), "xdr_ref_venus").install(s, log, {})
            installed.append((name, None))
        elif name == "cosmo_roam_x360.py":
            m = load(os.path.join(HANDLERS, name), "xdr_ref_cosmo_roam")
            cfg = s.get("xdr_cosmo")
            if isinstance(cfg, dict) and "variants" in (cfg.get("features") or []):
                # only the variants feature (the others wrap the engine, not scenarios); install() would set the same STATE
                full = dict(cfg, **(s.get("xdr_cosmo_extra") or {})) if isinstance(s.get("xdr_cosmo_extra"), dict) else dict(cfg)
                m.STATE["cfg"] = full
                m.STATE["features"].add("variants")
                m._install_variants()
                installed.append((name, ["variants"]))
    pvp = s.get("xdr_pvp_overlay")
    if pvp and "scenarios" in pvp:
        m = load(os.path.join(HANDLERS, "pvp_x360.py"), "xdr_ref_pvp")
        m.install(["scenarios"], s, log)
        installed.append(("pvp_x360", ["scenarios"]))
    TOWER["mod"] = None
    for name in s.get("xdr_handlers") or []:
        if name == "tower_x360.py":
            TOWER["mod"] = load(os.path.join(HANDLERS, name), "xdr_ref_tower")
        if name == "cosmo_objects_x360.py":
            m = load(os.path.join(HANDLERS, name), "xdr_ref_cosmo_objects")
            cfg = s.get("xdr_cosmo_objects")
            if isinstance(cfg, dict) and "patrol_bubbles" in (cfg.get("features") or []):
                m.install(dict(s, xdr_cosmo_objects=dict(cfg, features=["patrol_bubbles"])), log, {})
                installed.append((name, ["patrol_bubbles"]))
    return installed


def engine_cfg(s):
    """Engine._cfg's filter of the rule settings (what choose sees)"""
    out = dict(activityhost.DEFAULTS)
    out.update(control.DEFAULTS)
    out.update({k: v for k, v in s.items() if k in activityhost.DEFAULTS or k == "ws_mission_end" or k in loot.SETTINGS
                or k in control.SETTINGS})
    return out


def zone_hex(z):
    """ah_start_zone (a hex string or an int) as 0x%08X, None when unset"""
    if z is None or z == "":
        return None
    return "0x%08X" % (int(z, 16) if isinstance(z, str) else int(z))


def row_of(s, index, raw=None):
    out = engine_cfg(raw if raw is not None else s)
    c = scenarios.choose(out, index)
    for key, value in c["settings"].items():
        if key == "ah_script_file" and c["how"] == "directory" and value is None:
            continue
        out[key] = value
    if c["how"] == "directory" and "ah_script_file" not in c["settings"]:
        out["ah_script_file"] = None
    told, problem = activityhost.scenario_for(out)
    zone = out.get("ah_start_zone")
    if zone is None and TOWER.get("mod") is not None:
        # tower_x360 _install_start_zone (Engine._start_zone): the Tower's start bubble names xdr_tower_start_zone
        zone = TOWER["mod"].tower_start_zone(s, out)
    sc = c.get("scenario")
    return {
        "how": c["how"],
        "fallback": bool(c.get("fallback")),
        "scenario": [sc["dir_name"], sc["name"]] if sc else None,
        "dir": norm(c.get("dir")),
        "variant": norm(c.get("variant")),
        "settings": norm(c["settings"]),
        "told": {"name": told["name"], "checksum": "0x%08X" % (told.get("checksum") or 0),
                 "start_bubble": int(out.get("ah_start_bubble") or 0), "start_zone": zone_hex(zone),
                 "bubbles": len(told["states"])},
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--compose", action="append", default=[], help="name=settings file (relative to XeniaDestiny)")
    a = ap.parse_args()
    pairs = [tuple(x.split("=", 1)) for x in a.compose] or DEFAULT_COMPOSE
    rows_doc = json.load(open(os.path.join(XD, "content", "data", "director_rows.json"), encoding="utf-8"))["rows"]
    doc = {"_about": __doc__.split("\n\n")[0] + " GENERATED by crates/frontier-host/tools/scenario_ref.py: do not edit; regenerate.",
           "compositions": []}
    for name, path in pairs:
        fresh_modules()
        s = compose_bap(os.path.join(XD, path))
        installed = install(s)
        idx = {int(k) for k in rows_doc}
        idx |= {int(k) for k in scenarios._table(engine_cfg(s)) if str(k).lstrip("-").isdigit()}
        rows = {str(i): row_of(s, i) for i in sorted(idx)}
        for r in rows.values():
            if r["how"] == "unknown" and r["variant"] is None:
                # the plain unknown launch (the built-in name, checksum 0, the rule root's a<row>): its formulaic settings left out
                # (tests/scenario_ref.rs compares the keys a row has)
                del r["settings"]
        # the Wall (wall_x360 _cfg -> with_variant): row 126 with its variant / boss variant over the table, keys "126/wall", "126/wall_boss"
        wall = load(os.path.join(HANDLERS, "wall_x360.py"), "xdr_ref_wall")
        wcfg = wall.config_of(s)
        if wcfg is not None:
            for tag, boss in (("wall", False), ("wall_boss", True)):
                rows["%d/%s" % (wcfg["row"], tag)] = row_of(s, int(wcfg["row"]), wall.with_variant(s, wcfg, boss))
        kept = {k: norm(v) for k, v in s.items() if k.startswith(KEEP_PREFIX)}
        how = {}
        for r in rows.values():
            how[r["how"]] = how.get(r["how"], 0) + 1
        print(f"{name}: {len(rows)} rows {how} wrappers {installed}")
        doc["compositions"].append({"name": name, "source": path, "installed": installed, "settings": kept, "rows": rows})
    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=None, sort_keys=True, separators=(",", ":"))
        f.write("\n")
    print(f"-> {os.path.normpath(OUT)} ({os.path.getsize(OUT)} B)")


if __name__ == "__main__":
    main()
