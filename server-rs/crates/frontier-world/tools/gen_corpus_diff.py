#!/usr/bin/env python3
"""Request -> reply differential on REAL client requests: every unique WorldServer request of the ws corpus
(server-rs/corpus/ws/ws_corpus.jsonl.gz, W2's extract of the pulled prod / staging logs; git-ignored) is answered by the
Python worldserver.Engine after a prelude (login, family-4 subscribe, family 0, a character created and picked), one long
session per message number, at most --cap requests each. Writes server-rs/corpus/ws/v4_differential.json.gz (git-ignored:
real players' requests) = [{"name", "scenario", "result"}] in py_vectors' format; tests/parity_corpus.rs (ignored by
default) replays it into frontier_world::Session and compares every Out.

Per-session values are normalised by the scenario itself: one made-up XUID logs in (identity None, so any 503 platform id
is accepted, as on a server without a gateway), the server time is fixed, and every request runs on the same state.

    CAP=6G server-rs/tools/capped.sh /tmp/uc_venv/bin/python crates/frontier-world/tools/gen_corpus_diff.py [--cap 400]
"""
import argparse
import gzip
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import gen_vectors as gv  # noqa: E402
import py_ref  # noqa: E402

CORPUS = os.path.join(HERE, "..", "..", "..", "corpus", "ws")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cap", type=int, default=400)
    args = ap.parse_args()
    by_number = {}
    with gzip.open(os.path.join(CORPUS, "ws_corpus.jsonl.gz"), "rt") as f:      # streamed: the corpus is 39 MB compressed
        for line in f:
            d = json.loads(line)
            if d.get("kind") != "req":
                continue
            n = int(d["hex"][:4], 16)
            lst = by_number.setdefault(n, [])
            if len(lst) < args.cap:
                lst.append(d["hex"])
    X = "0009F1000000AB01"
    acc = gv.account_id_of(X)
    vectors = []
    for n in sorted(by_number):
        cfg = gv.base_cfg()
        cfg["ws_server_time"] = 1800000000
        st = gv.Steps()
        st.add(0, "req", gv.login(X))
        st.add(0, "sub", gv.sub(4, acc))
        st.add(0, "sub", gv.sub(0, acc))
        st.add(0, "req", gv.create(0, 1, 1, "corpus"))
        st.add(0, "req", gv.req(504, {0: gv.gen_char_id(acc, 0)}))
        for h in by_number[n]:
            st.add(0, "req", h)
        scenario = {"cfg": cfg, "state": None, "steps": st.steps}
        result = py_ref.run(json.loads(json.dumps(scenario)))
        result.pop("state", None)                           # (the differential compares the answers)
        vectors.append({"name": f"corpus_{n}", "scenario": scenario, "result": result})
        print(f"{n}: {len(by_number[n])} requests", file=sys.stderr)
    dst = os.path.join(CORPUS, "v4_differential.json.gz")
    with gzip.open(dst, "wt", encoding="utf-8") as f:
        json.dump(vectors, f)
    print(dst, file=sys.stderr)


if __name__ == "__main__":
    main()
