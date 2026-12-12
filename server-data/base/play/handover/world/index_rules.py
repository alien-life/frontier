#!/usr/bin/env python3
"""
index_rules.py - V230 capture slot index -> 1.00 slot index, per bundle (World agent, 2026-10-04).

    python3 index_rules.py V230_TYPES.json SENSORS_b*.json...

V230_TYPES.json = {"<bundle>": {"<index>": <slot type>, ...}} (every slot a capture's rows name, snapshot or delta).
The 1.00 side is the union of the slot lists given (tools/sensor_dump.py output: "slots" with bundle / index / type).
For each bundle present on both sides the script walks the V230 indices in order and keeps an offset `add` such that
1.00 index (i + add) holds a slot of the same type; when it does not, it tries add + 1 .. + 4 and add - 1 .. - 4 and
keeps the smallest change that matches the most following slots.  Prints per bundle the rule in the sandbox file's
index_map form [[from, add], ...], the number of V230 slots checked / matched, and the V230 slots left unmatched.
Same method as research F453 (patrol bubble 7: D7F68DA0 [[16, 1]]) and F575 (strike: identity for 3 bundles).
"""
import json
import sys


def rules_for(v, n):
    vi = sorted(v)
    add, rules, matched, bad = 0, [], 0, []
    for k, i in enumerate(vi):
        t = v[i]
        if n.get(i + add) == t:
            matched += 1
            continue
        best = None
        for delta in (1, -1, 2, -2, 3, -3, 4, -4):
            a2 = add + delta
            if n.get(i + a2) != t:
                continue
            score = sum(1 for j in vi[k:k + 12] if n.get(j + a2) == v[j])
            if best is None or score > best[0]:
                best = (score, a2)
        if best and best[0] >= 2:
            add = best[1]
            rules.append([i, add])
            matched += 1
        elif (i + add) not in n:
            bad.append((i, t, "1.00 list lacks %d" % (i + add)))
        else:
            bad.append((i, t, "1.00 %d is type %s" % (i + add, n.get(i + add))))
    return rules, matched, len(vi), bad


def main(argv):
    if len(argv) < 3:
        sys.exit(__doc__)
    v230 = {b: {int(i): t for i, t in d.items()} for b, d in json.load(open(argv[1])).items()}
    n100 = {}
    for f in argv[2:]:
        for s in json.load(open(f)).get("slots") or []:
            n100.setdefault(s["bundle"], {})[s["index"]] = s["type"]
    out = {}
    for b in sorted(set(v230) & set(n100)):
        rules, m, total, bad = rules_for(v230[b], n100[b])
        out[b] = rules
        print("%s: rule %s  matched %d / %d V230 slots%s" % (b, json.dumps(rules), m, total,
              ("; unmatched " + "; ".join("%d(type %d): %s" % x for x in bad[:8])) if bad else ""))
    print("index_map:", json.dumps(out))


if __name__ == "__main__":
    main(sys.argv)
