#!/usr/bin/env python3
"""Strip game item/bounty/vendor/shader display names and descriptive comments
from Frontier data tables while preserving every numeric index, hash, grid,
slot, and serde-required structure needed by frontier-server.
"""
import glob
import json
import os

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))

TARGET_FILES = [
    "server-data/base/server/bounties.json",
    "server-data/base/server/bounty_objectives.json",
    "server-data/base/server/client_error_reasons.json",
    "server-data/base/server/custom_items.json",
    "server-data/base/server/customization.json",
    "server-data/base/server/loot_tables.json",
    "server-data/base/server/perk_index.json",
    "server-data/base/server/shader_dyes.json",
    "server-data/base/server/stat_tables.json",
    "server-data/base/server/talent_grids.json",
    "server-data/base/server/vendors_disc.json",
    "server-data/base/play/handover/arsenal_perks.json",
    "server-data/base/play/handover/vendors_live.json",
    "server/tower/custom_bounties.json",
]

EXTRA_GLOBS = [
    "server/vault/*.json",
    "server/moon_loot/*.json",
    "server/moon_raid_loot/*.json",
    "server/nightfall/*.json",
    "server/scenarios_roam/*.json",
]

TEXT_KEYS = {"name", "description", "display_name", "flavor", "title", "vendor_name", "objective_text", "subtitle"}
DROP_COMMENT_KEYS = {"_comment", "_comments", "_note", "note"}


def scrub_obj(obj, parent_key=None, idx_hint=None):
    if isinstance(obj, list):
        return [scrub_obj(v, parent_key=parent_key, idx_hint=i) for i, v in enumerate(obj)]
    if isinstance(obj, dict):
        eid = obj.get("index", obj.get("id", obj.get("hash", idx_hint)))
        out = {}
        for k, v in obj.items():
            if k in DROP_COMMENT_KEYS:
                continue
            if k == "perk_names" and isinstance(v, list):
                out[k] = [f"perk_{i}" for i in range(len(v))]
                continue
            if k in TEXT_KEYS and isinstance(v, str):
                if k == "name":
                    out[k] = f"item_{eid}" if eid is not None else ""
                else:
                    out[k] = ""
                continue
            out[k] = scrub_obj(v, parent_key=k, idx_hint=k)
        return out
    return obj


def process_file(path):
    with open(path, encoding="utf-8") as f:
        data = json.load(f)

    rel = os.path.relpath(path, REPO)
    if rel == "server-data/base/server/client_error_reasons.json" and isinstance(data.get("reasons"), dict):
        data["reasons"] = {k: f"reason_{k}" for k in data["reasons"]}
        data.pop("_source", None)
    else:
        data = scrub_obj(data)

    with open(path, "w", encoding="utf-8") as f:
        json.dump(data, f, indent=1)
        f.write("\n")


def main():
    seen = set()
    paths = [os.path.join(REPO, p) for p in TARGET_FILES]
    for pattern in EXTRA_GLOBS:
        paths.extend(glob.glob(os.path.join(REPO, pattern)))

    count = 0
    for p in sorted(paths):
        if p in seen or not os.path.isfile(p):
            continue
        seen.add(p)
        bn = os.path.basename(p)
        if bn.startswith("sandbox_") or bn.startswith("sensors_") or bn.startswith("frag_"):
            continue
        process_file(p)
        count += 1
    print(f"strip_names: scrubbed {count} JSON data files under {REPO}")


if __name__ == "__main__":
    main()
