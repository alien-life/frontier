#!/usr/bin/env python3
"""Y12 (AUDIT_A1 PORTED-UNTESTED rows of frontier-world, staging push): reference vectors of the Python WorldServer + the XeniaDestiny
handler stack under STAGING's composed settings -> tests/data/y12_vectors_staging.json.gz, replayed by tests/y12_world_parity.rs.

Rows: econ_vendor refusal / NEED / component notices (:230, :161, :406-437), postmaster "first" (LOST ITEMS before the vault) and
"claim" (405 from vendor 21), m4_earth progress (unlock flags "all" / a list, m4_complete record), cosmo_roam's catalog (items_roam.json,
the default path when the named one is missing).

    server-rs/tools/capped.sh crates/frontier-world/tools/py_ref_prod.sh replay_runs/y12_ref \
        replay_runs/compose_staging/settings_staging.txt crates/frontier-world/tools/y12_vectors.py
    cp replay_runs/y12_ref/y12_vectors_staging.json.gz crates/frontier-world/tests/data/

One process per scenario (tools/y12_ref.py = py_ref.run + a recording notice hub + item references resolved at their step).
"""
import gzip
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import gen_vectors_prod as gp  # noqa: E402
gv = gp.gv

X = ["0009F1000000C1%02X" % i for i in range(16)]


def y1(msg, pick=0, bucket=None, bucket_of=None, index=None, **fields):
    spec = {"msg": msg, "pick": pick, "index": index, "fields": {hex(int(k[1:], 16)) if k.startswith("f") else k: v for k, v in fields.items()}}
    if bucket is not None:
        spec["bucket"] = bucket
    if bucket_of is not None:
        spec["bucket_of"] = bucket_of
    return (b"Y1:" + json.dumps(spec).encode()).hex()


def vendor_notices():
    """econ_vendor notices: NEED (Glimmer short, Spinmetal short), NOT AVAILABLE (component step not held, row 24, reserved, claimed,
    missive below 20), a quest component delivered (VB2), a refused claim-once second buy"""
    out = []
    for klass, label in ((1, "hunter"), (0, "titan")):
        st = gv.Steps()
        x = X[klass]
        gp.onboarding(st, 0, x, klass, label)
        st.add(0, "req", gv.req(105, {0: 0}), x)
        gp.give(st, 0, x, stacks=[(899, 3000)])
        gp.buy(st, 0, x, 13, 3)                  # 5,000 Glimmer: short -> NEED 5,000 GLIMMER (Glimmer sub)
        gp.give(st, 0, x, stacks=[(899, 22000), (1641, 10)])   # (under the 25,000 cap: no clamp)
        gp.buy(st, 0, x, 13, 5)                  # + 10 Spinmetal + 5 Helium: Spinmetal short -> the Moon sub
        gp.give(st, 0, x, stacks=[(1642, 4)])
        gp.buy(st, 0, x, 13, 10)                 # still short of Spinmetal (4 < 10)
        gp.give(st, 0, x, stacks=[(1642, 10)])
        gp.buy(st, 0, x, 13, 10)                 # bought
        gp.give(st, 0, x, stacks=[(903, 3)], items=[1446])
        gp.buy(st, 0, x, 6, 1)                   # Super Good Advice's module without its step: component refusal
        gp.buy(st, 0, x, 6, 0)                   # Bad Juju's frame with its step held: delivered (VB2 consume)
        gp.buy(st, 0, x, 6, 0)                   # again: the step is still held? (whatever the Python says)
        gp.buy(st, 0, x, 24, 0)                  # row 24: not sold
        gp.buy(st, 0, x, 7, 2)                   # Alchemist Cast: reserved
        gp.buy(st, 0, x, 26, 0)                  # Arm Yourself
        gp.buy(st, 0, x, 26, 0)                  # claimed
        gp.buy(st, 0, x, 8, 0)                   # a missive offer below level 20
        gp.buy(st, 0, x, 26, 16)                 # Invective's component, cost not held
        st.add(0, "tick", "", x)
        st.add(0, "req", gv.req(505, {}), x)
        st.add(0, "close", "", x)
        out.append(("y12_vendor_notices_" + label, {"xdr_fr2_seed": 12, "ws_loot_seed": 1212, "x2_test_decrypt_seed": 12},
                    None, st.steps))
    return out


def postmaster():
    """postmaster "first": engrams past a full bucket go to LOST ITEMS (20) before the vault; "claim": 405 from vendor 21 = the vault's
    move with the transfer map (back to the item's own bucket; refused while that bucket is full)"""
    out = []
    eng = 1947
    st = gv.Steps()
    x = X[4]
    gp.onboarding(st, 0, x, 2, "warlock")
    st.add(0, "req", gv.req(105, {0: 0}), x)
    for _ in range(2):
        gp.give(st, 0, x, items=[eng] * 11)                          # 10 slots in the engram's bucket, 12 over
    st.add(0, "req", y1(405, pick=0, bucket=20, f0=21), x)         # claim while the engram bucket is full: refused
    st.add(0, "req", y1(405, pick=0, bucket_of=eng, index=eng, f0=27), x)     # an engram into the vault: room in its bucket
    st.add(0, "req", y1(405, pick=0, bucket=20, f0=21), x)         # claim: back to its own bucket
    st.add(0, "req", y1(405, pick=1, bucket=20, f0=21), x)         # the bucket is full again: refused
    st.add(0, "req", y1(405, pick=0, bucket=20, f0=27), x)         # LOST ITEMS through the vault's row: whatever the Python says
    st.add(0, "req", y1(903, pick=0, bucket_of=eng, index=eng, f1C=13), x)    # sell one engram
    st.add(0, "req", y1(405, pick=0, bucket=20, f0=21), x)         # claim again
    gp.give(st, 0, x, items=[eng] * 3)                              # the overflow again
    st.add(0, "req", gv.req(505, {}), x)
    st.add(0, "close", "", x)
    out.append(("y12_postmaster", {"xdr_fr2_seed": 13, "ws_loot_seed": 1313}, None, st.steps))
    # postmaster without "first": the overflow goes to the vault; claim off: vendor 21 refused like any non-vault row
    off = {"xdr_postmaster": {"features": ["lost_items"], "vendor": 21, "lost_bucket": 20, "notice": True}}
    out.append(("y12_postmaster_nofirst", dict(off, xdr_fr2_seed=13, ws_loot_seed=1313), None, st.steps))
    return out


def m4(settings):
    """m4_earth progress: unlock flags under "all" (staging), a seed list and "story", m4_complete records, the 105 flags push. On
    staging instance_beacon's grant_flags (GRANT_CHARACTER 39 / 41) already sets what "all" adds, so the modes look alike there: the
    "_nogrant" variants turn grant_flags off to make the progress flags visible in the pushes."""
    out = []
    nogrant = {"xdr_instance_beacon": dict(settings.get("xdr_instance_beacon") or {}, grant_flags=False)}
    for name, mode, extra in (("all", None, {}), ("list", [126, 128], {}), ("story", "story", {}),
                              ("all_nogrant", None, nogrant), ("list_nogrant", [126, 128], nogrant), ("story_nogrant", "story", nogrant)):
        st = gv.Steps()
        x = X[6]
        acc = gp.onboarding(st, 0, x, 0, "titan")
        cid = gv.gen_char_id(acc, 0)
        st.add(0, "req", gv.req(105, {0: 0}), x)
        for row, scen, mission, beat in ((126, "act_cosmo_m2_dome_c", "A Guardian Rises", "m2_done"),
                                         (131, "act_cosmo_m3_breach", None, "end"),
                                         (126, "act_cosmo_m2_dome_c", "A Guardian Rises", "m2_done"),
                                         (148, "act_earth_m5_x", None, "end")):
            st.add(0, "m4", "", x)
            st.steps[-1]["fields"] = {"character_id": cid, "row": row, "activity": row, "mission": mission, "beat": beat, "scenario": scen}
            st.add(0, "req", gv.req(105, {0: 0}), x)
        st.add(0, "req", gv.req(505, {}), x)
        st.add(0, "close", "", x)
        st.add(1, "req", gv.login(x), x)
        st.add(1, "sub", gv.sub(4, acc), x)
        st.add(1, "req", gv.req(206, {0: 3, 8: acc}), x)
        st.add(1, "req", gv.req(504, {0: cid}), x)
        st.add(1, "req", gv.req(105, {0: 0}), x)
        cfg = dict(extra, xdr_fr2_seed=14, ws_loot_seed=1414)
        if mode is not None:
            cfg["xdr_earth_progress"] = mode
        out.append(("y12_m4_" + name, cfg, None, st.steps))
    return out


def catalog(settings):
    """cosmo_roam catalog: the named items file, a missing path (-> scenarios_roam/items_roam.json), no items key (nothing added)"""
    cosmo = dict(settings.get("xdr_cosmo") or {})
    missing = dict(cosmo, items="/rpcs3/XeniaDestiny/server/scenarios_roam/no_such_items_roam.json")
    nokey = {k: v for k, v in cosmo.items() if k != "items"}
    return [("y12_catalog_named", {}), ("y12_catalog_missing", {"xdr_cosmo": missing}), ("y12_catalog_nokey", {"xdr_cosmo": nokey})]


def call(scenario):
    p = subprocess.run([sys.executable, os.path.join(HERE, "y12_ref.py"), "-"], input=json.dumps(scenario), capture_output=True,
                       text=True, timeout=900)
    if p.returncode != 0:
        print(p.stderr[-4000:], file=sys.stderr)
        raise SystemExit("y12_ref failed (%d)" % p.returncode)
    return json.loads(p.stdout)


def main():
    settings = json.load(open(os.environ["PY_REF_SETTINGS"]))
    only = set(sys.argv[1:])
    vectors = []
    for name, overrides, state, steps in vendor_notices() + postmaster() + m4(settings):
        if only and name not in only:
            continue
        steps = json.loads(json.dumps(steps))
        result = call({"cfg": dict(settings, **overrides), "state": state, "steps": steps, "handlers": True})
        for i, h in result.pop("hex").items():
            steps[int(i)]["hex"] = h
        vectors.append({"name": name, "scenario": {"cfg": overrides, "state": state, "steps": steps}, "result": result})
        print("%s: %d steps, %d outs, %d notices" % (name, len(steps), sum(len(s["outs"] or []) for s in result["steps"]),
                                                     len(result["notices"])), file=sys.stderr)
    catalogs = []
    for name, overrides in catalog(settings):
        if only and name not in only:
            continue
        result = call({"cfg": dict(settings, **overrides), "y12_catalog": True})
        catalogs.append({"name": name, "cfg": overrides, "catalog": result["catalog"]})
        print("%s: %d p3 items" % (name, len(result["catalog"])), file=sys.stderr)
    dst = os.path.join(os.environ["PY_REF_OUT"], "y12_vectors_staging.json.gz")
    with gzip.open(dst, "wt", encoding="utf-8") as f:
        json.dump({"settings": settings, "vectors": vectors, "catalogs": catalogs}, f)
    print(dst, file=sys.stderr)


if __name__ == "__main__":
    main()
