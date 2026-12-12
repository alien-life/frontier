"""W1: extract the pre-world traffic of the pulled server logs into server-rs/corpus/connect/ (git-ignored: real players' data).

Streams every XeniaDestiny/server/state/aws_pull/*/server/server*.jsonl* (plain or .gz) through grep, keeps
  http.jsonl.gz         http_request / http_response lines + the signon / auth / manifest handler notes
  lobby.jsonl.gz        tcp_open / tcp_data / tcp_send / tcp_close of the lobby links (orig_port 1020 / 1021 / 3074) + dw_lobby_x360_* notes
  bap_message.jsonl.gz  bap_message notes of the messages describe() decodes (0x0A sampled 1 in 20)
Lines seen in several pulls (the rotated files overlap) are kept once (key: wall_us, seq, conn). Memory stays small: one line at
a time plus the keys of kept lines.

    CAP=6G server-rs/tools/capped.sh python3 -I tests/tools/extract_corpus.py <out dir>
"""
import glob
import gzip
import json
import os
import subprocess
import sys
import zlib

PULL = "/home/cats/Documents/Development/Destiny/XeniaDestiny/server/state/aws_pull"
OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
PATTERN = ('"event":"(http_request|http_response|tcp_open|tcp_data|tcp_send|tcp_close)"|'
           '"note":"(dw_lobby_x360_[a-z_]+|bap_message|signon_reply|signon_mm_slots|signon_request|manifest_served|manifest_request|dw_auth_reply|dw_auth_reply_x360|dw_auth_request)"')
DESCRIBED = {0x19, 0x12E, 0x0A, 0x12, 0x17, 0x10, 0xAB}

outs = {k: gzip.open(os.path.join(OUT, k + ".jsonl.gz"), "wt", compresslevel=6) for k in ("http", "lobby", "bap_message")}
seen = set()
counts = {k: 0 for k in outs}
files = sorted(glob.glob(os.path.join(PULL, "*", "server", "server*.jsonl*")))
for path in files:
    src = os.path.relpath(path, PULL)
    reader = "zcat" if path.endswith(".gz") else "cat"
    p = subprocess.Popen(f"{reader} '{path}' | grep -E '{PATTERN}'", shell=True, stdout=subprocess.PIPE, text=True, errors="replace")
    lobby_conns = set()          # per file: the conns whose tcp_open names a lobby port
    for line in p.stdout:
        try:
            d = json.loads(line)
        except ValueError:
            continue
        key = (d.get("wall_us"), d.get("seq"), d.get("conn"), d.get("event"))
        ev, note, conn = d.get("event"), d.get("note"), d.get("conn")
        kind = None
        if ev in ("http_request", "http_response") or (note or "").startswith(("signon_", "manifest_", "dw_auth_")):
            kind = "http"
        elif ev == "tcp_open" and d.get("orig_port") in (1020, 1021, 3074):
            lobby_conns.add(conn)
            kind = "lobby"
        elif ev in ("tcp_data", "tcp_send", "tcp_close") and conn in lobby_conns:
            kind = "lobby"
        elif (note or "").startswith("dw_lobby_x360_"):
            kind = "lobby"
        elif note == "bap_message" and d.get("msg") in DESCRIBED:
            if d.get("msg") == 0x0A and zlib.crc32(line.encode()) % 20:
                continue
            kind = "bap_message"
        if kind is None:
            continue
        h = hash(key)
        if h in seen:
            continue
        seen.add(h)
        d["_src"] = src
        outs[kind].write(json.dumps(d, separators=(",", ":")) + "\n")
        counts[kind] += 1
    p.wait()
    print(src, counts, flush=True)
for f in outs.values():
    f.close()
print("done", len(files), "files", counts)
