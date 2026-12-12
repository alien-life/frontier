#!/usr/bin/env python3
"""Y12 (AUDIT_A1 G2, PORTED-UNTESTED row "instance_fireteam_x360 leader_present (ENTER-1: a stranded member may leave alone)"): reference
run of the REAL `leader_present(link)` over tools/fleet_ref.py's fakes (activityhost INSTANCES with live members and pending launches,
worldserver.FIRETEAM_LEADERS). The beacon layer (instance_beacon_x360 `_stranded`, stranded_exit default true) enables a non-leader's
exit beacon exactly when leader_present is False. Situations, member "m" (account 802, leader 801) inside Omnigul's Will (row 346):
  together   - the leader is a live member of the same instance
  left       - the leader's link left the instance (kind 14)
  patrol     - the leader is in the patrol (row 40), another instance
  pending    - the leader's launch into m's instance is under way (asked for it, not joined yet)
  solo       - m has no fireteam (its own leader)
  leader     - the leader's own link
Writes tests/data/y12_g2_leader.json; tests/y12_g2_leader.rs builds the same situations on a real HostService with the beacon and fireteam
layers and reads the member's exit-beacon prompt.
Run: server-rs/tools/capped.sh python3 server-rs/crates/frontier-host/tools/y12_g2_leader_ref.py"""
import importlib.util
import json
import os
import sys
import types

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("y12_fleet_ref_l", os.path.join(HERE, "fleet_ref.py"))
fr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fr)
fm = fr.fm
OUT = os.path.join(HERE, "..", "tests", "data", "y12_g2_leader.json")

C = ["activity", 346]
P = ["activity", 40]


def case(name, links, leaders, insts, who="m"):
    fr.world(links, leaders, insts, cfg={"session_fireteam": True})
    return {"case": name, "link": who, "leader_present": bool(fm.leader_present(fr.LINKS[who]))}


def main():
    out = [
        case("together", {"lead": {"account": 801, "row": 346, "inst": C}, "m": {"account": 802, "row": 346, "inst": C}}, [[802, 801]], None),
        case("left", {"lead": {"account": 801, "row": 346, "inst": C, "left": True}, "m": {"account": 802, "row": 346, "inst": C}},
             [[802, 801]], None),
        case("patrol", {"lead": {"account": 801, "row": 40, "inst": P}, "m": {"account": 802, "row": 346, "inst": C}}, [[802, 801]], None),
        case("pending", {"m": {"account": 802, "row": 346, "inst": C}}, [[802, 801]], [[C, [801]]]),
        case("solo", {"m": {"account": 802, "row": 346, "inst": C}}, [], None),
        case("leader", {"lead": {"account": 801, "row": 346, "inst": C}, "m": {"account": 802, "row": 346, "inst": C}}, [[802, 801]], None,
             who="lead"),
    ]
    with open(OUT, "w") as f:
        json.dump({"module": "instance_fireteam_x360.py", "cases": out}, f, indent=0)
    print("y12_g2_leader:", out)


if __name__ == "__main__":
    main()
