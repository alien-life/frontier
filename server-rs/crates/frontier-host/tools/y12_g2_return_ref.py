#!/usr/bin/env python3
"""Y12 (AUDIT_A1 G2, PORTED-UNTESTED row "instance_x360 `_cfg` wrapper `_return_cfg`: the next patrol launch starts at the return zone
(DEFAULT return_zones wall/crota/array) or the gateway bubble, RETURN_TTL 180 s"): reference run of the REAL instance_x360.py's
`config` (the settings over DEFAULTS), `_return_cfg` and `_return_zone`. A return is armed as instance_fireteam_x360 `_return_one` ->
`_arm_return` leaves it (STATE["pending"][player] = {gateway: the area's gateway, area, t}); then a launch of `row` at `age` seconds
after the arm runs `_return_cfg` on a fake Engine. Recorded per case: the cfg it returns (ah_start_bubble, ah_start_zone), whether the
pending return is still there, and the `instance` line's "return" value. Writes tests/data/y12_g2_return.json; tests/y12_g2_return.rs
replays the cases through frontier_host::area::{AreaCfg, AreaLayer::arrival}.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g2_return_ref.py"""
import importlib.util
import json
import os
import sys
import types

HERE = os.path.dirname(os.path.abspath(__file__))
XD = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g2_return.json")
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("y12_instance_x360", os.path.join(XD, "server", "handlers", "instance_x360.py"))
ix = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ix)


class Clock:
    t = 1000.0


ix.STATE["clock"] = lambda: Clock.t
ix._player = lambda e: e.player
ix.STATE["on_place"] = None
LOG = []
ix.STATE["log"] = lambda note, **kw: LOG.append(dict(kw, _note=note))

# the settings' xdr_instance variants (return_zones only: every other key is the layer's DEFAULTS)
SETTINGS = {
    "defaults": {},
    "override_crota_only": {"return_zones": {"crota": {"bubble": 7, "zone": "D8D69CF0"}}},
    "zone_without_bubble": {"return_zones": {"crota": {"zone": "D8D69CF0"}}},
    "zone_not_hex": {"return_zones": {"crota": {"bubble": 10, "zone": "nothex"}}},
    "zone_as_number": {"return_zones": {"crota": {"bubble": 10, "zone": 123}}},
    "bubble_as_string": {"return_zones": {"crota": {"bubble": "10", "zone": "D8D69CF0"}}},
    "empty_object": {"return_zones": {}},
    "not_an_object": {"return_zones": []},
}
# (area, gateway) as the fleet arms them (STATE["areas"][area]["gateway"]); "nowhere" = an area return_zones does not name
AREAS = [("wall", 4), ("crota", 9), ("array", 9), ("rasputin", 15), ("nowhere", 13)]
# (launch row, seconds after the arm)
LAUNCHES = [(40, 5.0), (40, 179.9), (40, 180.5), (346, 5.0)]


class Engine:
    def __init__(self, player, row):
        self.player = player
        self.manager = {"activity_index": row}


def main():
    cases = []
    n = 0
    for sname, raw in SETTINGS.items():
        cfg = ix.config({"xdr_instance": raw})
        for area, gw in AREAS:
            for row, age in LAUNCHES:
                n += 1
                ix.STATE["cfg"] = cfg
                ix.STATE["pending"].clear()
                LOG.clear()
                player = "0009F100%08X" % n
                Clock.t = 1000.0
                ix.STATE["pending"][player] = {"gateway": gw, "exit": None, "how": "coarse", "area": area, "t": Clock.t, "consumed": False,
                                               "anchor": None}
                Clock.t += age
                base = {"ah_x": 1}
                try:
                    out = ix._return_cfg(Engine(player, row), base)
                    err = None
                except Exception as exc:  # noqa: BLE001 - the live wrapper logs it and keeps the launch's own cfg
                    out, err = base, "%s" % type(exc).__name__
                ret = [r.get("return") for r in LOG if r.get("_note") == "instance" and "return" in r]
                cases.append({"settings": sname, "area": area, "gateway": gw, "row": row, "age": age,
                              "start_bubble": out.get("ah_start_bubble"), "start_zone": out.get("ah_start_zone"),
                              "pending_left": player in ix.STATE["pending"], "return": ret[0] if ret else None, "error": err})
    with open(OUT, "w") as f:
        json.dump({"module": "instance_x360.py", "return_ttl_s": ix.RETURN_TTL_S, "patrol_row": ix.PATROL_ROW,
                   "default_return_zones": ix.DEFAULTS["return_zones"], "settings": SETTINGS, "cases": cases}, f, indent=0)
    print("y12_g2_return: %d cases -> %s" % (len(cases), os.path.relpath(OUT)))


if __name__ == "__main__":
    main()
