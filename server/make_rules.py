#!/usr/bin/env python3
"""XeniaDestiny server overlay: derive the 360 rule table from destiny_re's, read-only.

    make_rules.py --base <destiny_re/server/rules.json> --patch rules_patch_x360.json
                  [--settings settings_x360.txt] --out <rules_x360.json>

The output goes next to the base rules (inside the per-run snapshot of destiny_re/server), so
every relative handler path ("handlers/signon.py:handle") resolves exactly as in destiny_re.

rules_patch_x360.json:
  {"rules": {"<rule name>": {"match": {...merged...}, "settings": {...merged...}, "enabled": bool,
                             "handler": "<path:func, replaces the base handler>"}},
   "add": [ <whole rules appended at the end> ],
   "insert_first": [ <whole rules put before every base rule> ]}
A patch that names a rule the base no longer has is an error (exit 2), so a renamed rule in
destiny_re shows up here instead of drifting silently.

settings_x360.txt: one RULE.KEY=JSON per line (same form as destiny_re/play/server_settings.txt);
blank lines and lines starting with # are ignored. Applied after the patch.
RULE.KEY+=JSON (XeniaDestiny, 2026-10-10) merges instead of replacing, so several settings layers can add to one table: a
dict is merged into the current dict (shallow: a key of the new dict replaces that entry), a list is appended to the
current list (items already present are skipped); with no current value it is set. Any other combination is an error (exit 2).
"""
import argparse
import json
import sys


def merge_value(cur, add, where):
    """RULE.KEY+=JSON: dict into dict (shallow: a key of the new dict replaces the old entry), list onto list (no duplicates);
    anything else is an error."""
    if isinstance(cur, dict) and isinstance(add, dict):
        return dict(cur, **add)
    if isinstance(cur, list) and isinstance(add, list):
        return cur + [v for v in add if v not in cur]
    print(f"make_rules: {where} cannot merge {type(add).__name__} into {type(cur).__name__}", file=sys.stderr)
    sys.exit(2)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--patch", required=True)
    ap.add_argument("--settings")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    with open(a.base, encoding="utf-8") as f:
        rules = json.load(f)
    with open(a.patch, encoding="utf-8") as f:
        patch = json.load(f)
    by_name = {r.get("name"): r for r in rules.get("rules", [])}
    applied = []
    for name, ch in (patch.get("rules") or {}).items():
        if name.startswith("_"):
            continue
        r = by_name.get(name)
        if r is None:
            print(f"make_rules: base has no rule named {name!r}", file=sys.stderr)
            sys.exit(2)
        if "match" in ch:
            r.setdefault("match", {}).update(ch["match"])
        if "settings" in ch:
            r.setdefault("settings", {}).update(ch["settings"])
        if "enabled" in ch:
            r["enabled"] = ch["enabled"]
        if "handler" in ch:  # e.g. an overlay wrapper at /rpcs3/XeniaDestiny/server/handlers/...
            r["handler"] = ch["handler"]
        applied.append(name)
    rules["rules"] = list(patch.get("insert_first") or []) + rules.get("rules", []) + list(patch.get("add") or [])
    n_set = 0
    if a.settings:
        with open(a.settings, encoding="utf-8") as f:
            for ln, line in enumerate(f, 1):
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                key, _, val = line.partition("=")
                key = key.strip()
                merge = key.endswith("+")
                if merge:
                    key = key[:-1].rstrip()
                rule, _, skey = key.partition(".")
                r = next((x for x in rules["rules"] if x.get("name") == rule), None)
                if r is None or not skey:
                    print(f"make_rules: {a.settings}:{ln}: no rule {rule!r} (or no key)", file=sys.stderr)
                    sys.exit(2)
                try:
                    value = json.loads(val)
                except ValueError:
                    # XeniaDestiny: the fallback of sre_server's --rule-set (destiny_re/server/sre_server/__main__.py),
                    # so destiny_re/play/*.txt lines mean here what they mean on the PS3: a value that is not JSON
                    # (server_settings.txt's 'ws_activity_record_auto=true   # enabled by ...') becomes the raw string.
                    value = val.strip()
                    print(f"make_rules: {a.settings}:{ln}: {rule}.{skey} is not JSON, kept as the string {value!r}",
                          file=sys.stderr)
                cur = r.setdefault("settings", {}).get(skey)
                if merge and cur is not None:
                    value = merge_value(cur, value, f"{a.settings}:{ln}: {rule}.{skey}+=")
                r["settings"][skey] = value
                n_set += 1
    rules["_xenia_overlay"] = {"base": a.base, "patched_rules": applied, "settings_lines": n_set}
    with open(a.out, "w", encoding="utf-8") as f:
        json.dump(rules, f, indent=1)
    print(f"make_rules: {len(rules['rules'])} rules, patched {applied}, {n_set} settings -> {a.out}")


if __name__ == "__main__":
    main()
