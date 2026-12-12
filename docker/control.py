#!/usr/bin/env python3
"""Frontier local control & dropzone server (stdlib only).

Local only: docker-compose.yml publishes it on 127.0.0.1, and every request must name a local host (the Host header), so a
web page cannot reach it through a DNS name it controls; a POST must also come from this page or a non-browser client and
carry the content type its route expects, so another site cannot post to it blind.

Runs on http://127.0.0.1:8360 inside the Docker Compose stack:
  - GET  /                         Drag-and-drop .iso setup page & live server status
  - GET  /api/launcher/connect     Auto-discovery for Frontier Launcher (gateway + cert pin)
  - GET  /api/launcher/status      Launcher online/status check (local: true)
  - POST /api/launcher/ticket      Passwordless local Ed25519 ticket signer (via frontier-gateway dev-ticket)
  - POST /api/manifest-from-headers Builds manifest_en_x360.pb from tiny client-read .pkg headers
  - POST /api/manifest             Accepts raw manifest_en_x360.pb directly (Content-Type: application/octet-stream)
"""
import base64
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DATA_DIR = os.environ.get("FRONTIER_DATA_DIR", "/data")
GW_DIR = os.path.join(DATA_DIR, "gw")
MANIFEST_PATH = os.path.join(DATA_DIR, "manifest", "manifest_en_x360.pb")
READY_PATH = os.path.join(DATA_DIR, "run", "server", "ready")
PUBLIC_HOST = os.environ.get("FRONTIER_PUBLIC_HOST", "127.0.0.1")
GATEWAY_PORT = int(os.environ.get("FRONTIER_GATEWAY_PORT", "18443"))
CONTROL_PORT = int(os.environ.get("FRONTIER_CONTROL_PORT", "8360"))
PUBLIC_CONTROL_PORT = int(os.environ.get("FRONTIER_PUBLIC_CONTROL_PORT", str(CONTROL_PORT)))
GATEWAY_BIN = os.environ.get("FRONTIER_GATEWAY_BIN", "/usr/local/bin/frontier-gateway")
MANIFEST_GUID = os.environ.get("FRONTIER_MANIFEST_GUID", "00000000-0000-4000-8000-000000000001")

# Load make_manifest.py helpers for byte-exact nanopb manifest generation
_mm_spec = importlib.util.spec_from_file_location("make_manifest", "/opt/frontier/tools/make_manifest.py")
mm = importlib.util.module_from_spec(_mm_spec)
_mm_spec.loader.exec_module(mm)
UNPATCHABLE_360 = {n.replace("ps3_", "360_", 1) for n in mm.UNPATCHABLE}


def read_text(path):
    try:
        with open(path, encoding="utf-8") as f:
            return f.read().strip()
    except OSError:
        return ""


def gateway_key():
    return read_text(os.path.join(GW_DIR, "gateway_key.txt"))


def manifest_info():
    if not os.path.isfile(MANIFEST_PATH):
        return {"ready": False, "entries": 0, "bytes": 0}
    try:
        data = open(MANIFEST_PATH, "rb").read()
        entries, guid, _ = mm.decode_manifest(data)
        return {"ready": len(entries) > 0, "entries": len(entries), "bytes": len(data), "guid": guid}
    except Exception as e:
        return {"ready": False, "entries": 0, "bytes": 0, "error": str(e)}


def write_manifest_atomic(data: bytes):
    entries, guid, _ = mm.decode_manifest(data)
    if len(entries) < 50:
        raise ValueError(f"manifest has only {len(entries)} entries (expected ~160)")
    os.makedirs(os.path.dirname(MANIFEST_PATH), exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(MANIFEST_PATH), prefix=".manifest.")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.chmod(tmp, 0o644)
        os.replace(tmp, MANIFEST_PATH)
    except Exception:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise
    return {"entries": len(entries), "bytes": len(data), "guid": guid}


def build_manifest_from_headers(packages: list, lang: str = "en") -> bytes:
    rows = []
    for item in packages:
        name = str(item.get("name", "")).lower()
        size = int(item.get("size", 0))
        hdr = base64.b64decode(item.get("header_b64", ""))
        if not name.endswith(".pkg") or len(hdr) < mm.HEADER_LEN:
            continue
        r = mm.parse_header(name, hdr, size)
        plat = int.from_bytes(hdr[2:4], "big")
        r["problems"] = [p for p in r["problems"] if not p.startswith("platform ")]
        if plat != 3:
            r["problems"].append(f"platform {plat} (expected 3 for Xbox 360)")
        r["unpatchable"] = r["name"] in UNPATCHABLE_360
        rows.append(r)
    rows.sort(key=lambda r: (r["package_id"], r["language"], r["file"]))
    chosen, _skipped = mm.select(rows, lang, [], [])
    if len(chosen) < 50:
        raise ValueError(f"only {len(chosen)} valid Xbox 360 packages found (is this a build 41375 Xbox 360 disc?)")
    blob = b"".join(
        mm.manifest_entry(mm.DEFAULT_CONTENT_ID, r["name"], r["package_id"], r["group_id"])
        for r in chosen
    ) + mm.lv(5, MANIFEST_GUID.encode("ascii"))
    return blob


def clean_gamertag(raw: str) -> str:
    s = re.sub(r"[^A-Za-z0-9 ._\\-]", "", (raw or "").strip())[:15].strip()
    return s if s else "Guardian"


def mint_local_ticket(gamertag: str, aid: int = 1):
    tag = clean_gamertag(gamertag)
    out = subprocess.check_output(
        [GATEWAY_BIN, "dev-ticket", "--state", GW_DIR, "--aid", str(aid), "--tag", tag],
        text=True,
        stderr=subprocess.PIPE,
        timeout=10,
    ).strip()
    ticket = out.splitlines()[-1].strip()
    xuid = f"0009F1{aid:010X}"
    vip = f"10.99.0.{(aid % 250) + 2}"
    return ticket, {"gamertag": tag, "xuid": xuid, "vip": vip}


HTML_PAGE = r"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>THE FRONTIER — Local Server</title>
<style>
  :root {
    color-scheme: dark;
    --bg: #0b0e14;
    --card: #131822;
    --panel: #0e121a;
    --border: #253044;
    --fg: #eef2f7;
    --muted: #93a1b7;
    --ok: #38c172;
    --warn: #f6ad55;
    --err: #fc8181;
    --acc: #63b3ed;
    --acc-bg: #1e3a5f;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0;
    font-family: system-ui, -apple-system, Segoe UI, Roboto, sans-serif;
    background: var(--bg);
    color: var(--fg);
    min-height: 100vh;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 28px 18px;
  }
  .wrap { width: 100%; max-width: 660px; display: flex; flex-direction: column; gap: 16px; }
  header { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
  h1 { margin: 0; font-size: 22px; letter-spacing: 0.16em; font-weight: 700; }
  .badge {
    font-size: 11px;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    padding: 4px 10px;
    border-radius: 999px;
    background: var(--panel);
    border: 1px solid var(--border);
    color: var(--muted);
  }
  .sub { margin: 6px 0 0; color: var(--muted); font-size: 14px; line-height: 1.5; }
  .card {
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 20px;
  }
  .card h2 {
    margin: 0 0 12px;
    font-size: 14px;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; }
  @media (max-width: 560px) { .grid { grid-template-columns: 1fr; } }
  .stat {
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 12px 14px;
  }
  .stat .k { font-size: 11px; text-transform: uppercase; letter-spacing: 0.08em; color: var(--muted); }
  .stat .v { margin-top: 6px; font-size: 15px; font-weight: 600; }
  .ok { color: var(--ok); }
  .warn { color: var(--warn); }
  .err { color: var(--err); }
  .cta-row { display: flex; gap: 10px; flex-wrap: wrap; margin: 14px 0 12px; }
  .btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 11px 18px;
    border-radius: 8px;
    font-size: 14px;
    font-weight: 600;
    text-decoration: none;
    cursor: pointer;
    border: 1px solid var(--border);
    background: var(--panel);
    color: var(--fg);
    transition: border-color .15s, background .15s;
  }
  .btn:hover { border-color: var(--acc); }
  .btn.primary {
    background: var(--acc-bg);
    border-color: var(--acc);
    color: #fff;
  }
  .btn.primary:hover { background: #264c7d; }
  .steps { margin: 10px 0 0; padding-left: 20px; color: var(--muted); font-size: 14px; line-height: 1.7; }
  .steps strong { color: var(--fg); }
  code {
    background: var(--panel);
    border: 1px solid var(--border);
    padding: 2px 6px;
    border-radius: 4px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    color: var(--fg);
  }
  .meta {
    margin-top: 14px;
    padding-top: 12px;
    border-top: 1px solid var(--border);
    display: flex;
    gap: 14px;
    flex-wrap: wrap;
    font-size: 12px;
    color: var(--muted);
  }
  details summary {
    cursor: pointer;
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
    list-style: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  details summary::-webkit-details-marker { display: none; }
  details summary::after { content: "+"; font-size: 16px; color: var(--muted); }
  details[open] summary::after { content: "−"; }
  .drop {
    margin-top: 14px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    border: 2px dashed var(--border);
    border-radius: 10px;
    padding: 28px 20px;
    text-align: center;
    cursor: pointer;
    background: var(--panel);
    transition: border-color .15s, background .15s;
  }
  .drop:hover, .drop.over { border-color: var(--acc); background: rgba(99, 179, 237, .08); }
  .drop strong { font-size: 15px; color: var(--fg); }
  .drop span { font-size: 13px; color: var(--muted); max-width: 480px; line-height: 1.45; }
  .log {
    margin-top: 12px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    color: var(--muted);
    white-space: pre-wrap;
  }
  input[type=file] { display: none; }
</style>
</head>
<body>
<div class="wrap">
  <div>
    <header>
      <h1>THE FRONTIER</h1>
      <span class="badge">Local Singleplayer Server</span>
    </header>
    <p class="sub">Your local server and gateway are running in Docker. Everything else &mdash; including the patched emulator &mdash; runs inside the single-file Frontier Launcher, which also starts and stops this server by itself.</p>
  </div>

  <div class="card">
    <h2>Server Status</h2>
    <div class="grid">
      <div class="stat"><div class="k">Game Server</div><div class="v" id="st-srv">Checking&hellip;</div></div>
      <div class="stat"><div class="k">Gateway</div><div class="v" id="st-gw">Checking&hellip;</div></div>
      <div class="stat"><div class="k">Disc Manifest</div><div class="v" id="st-man">Checking&hellip;</div></div>
    </div>
    <div class="meta">
      <span>Control API: <code id="ep-site">http://127.0.0.1:8360</code></span>
      <span>Gateway: <code id="ep-gw">127.0.0.1:18443</code></span>
    </div>
  </div>

  <div class="card">
    <h2>Play</h2>
    <p class="sub" style="margin-top:0">Run the all-in-one launcher (patched emulator included). From a source checkout, <code>play.bat</code> (Windows) or <code>./play.sh</code> (Linux) do it for you:</p>
    <div class="cta-row">
      <a class="btn primary" id="dl-primary" href="https://github.com/alien-life/frontier/releases/latest" target="_blank" rel="noopener">Download Frontier Launcher</a>
      <a class="btn" href="https://github.com/alien-life/frontier/releases" target="_blank" rel="noopener">All Releases</a>
    </div>
    <ol class="steps">
      <li>Open <strong>Frontier Launcher</strong> (all-in-one executable &mdash; no separate emulator download needed).</li>
      <li>Drag your Xbox 360 <code>.iso</code> into the launcher <strong>once</strong> &mdash; it automatically sends the 8 KB header manifest to this server.</li>
      <li>Pick a Gamertag and click <strong>Play</strong>.</li>
    </ol>
  </div>

  <div class="card">
    <details>
      <summary>Advanced: Preload disc manifest from browser (optional)</summary>
      <div class="drop" id="drop" role="button" tabindex="0">
        <input type="file" id="file" accept=".iso" />
        <strong>Drop your Xbox 360 .iso here or click to browse</strong>
        <span>Only needed if you want to initialize the server manifest before opening Frontier Launcher. Reads ~57 KB of package headers locally (~1s); your 8.7 GB ISO is never uploaded.</span>
      </div>
      <div class="log" id="log"></div>
    </details>
  </div>
</div>

<script>
const SECTOR = 2048;
const PARTITIONS = [0, 0xFD90000, 0x2080000, 0x18300000];
const MAGIC = "MICROSOFT*XBOX*MEDIA";

(function setPlatformButton() {
  const ua = navigator.userAgent || "";
  const btn = document.getElementById("dl-primary");
  if (/Windows/i.test(ua)) {
    btn.textContent = "Download Frontier Launcher (Windows .exe)";
    btn.href = "https://github.com/alien-life/frontier/releases/latest/download/frontier-launcher-windows-x64.exe";
  } else if (/Linux/i.test(ua)) {
    btn.textContent = "Download Frontier Launcher (Linux x64)";
    btn.href = "https://github.com/alien-life/frontier/releases/latest/download/frontier-launcher-linux-x64";
  }
})();

async function readSlice(file, off, len) {
  return new Uint8Array(await file.slice(off, off + len).arrayBuffer());
}
function strAscii(u8) { return new TextDecoder("ascii").decode(u8); }
function u16le(dv, o) { return dv.getUint16(o, true); }
function u32le(dv, o) { return dv.getUint32(o, true); }
function toB64(u8) {
  let s = "";
  for (let i = 0; i < u8.length; i++) s += String.fromCharCode(u8[i]);
  return btoa(s);
}

async function readDir(file, part, sec, size) {
  const buf = await readSlice(file, part + sec * SECTOR, size);
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const out = [];
  const seen = new Set();
  const stack = [0];
  while (stack.length) {
    const off = stack.pop();
    if (seen.has(off) || off + 14 > buf.length) continue;
    seen.add(off);
    const left = u16le(dv, off), right = u16le(dv, off + 2);
    if (left === 0xFFFF && right === 0xFFFF) continue;
    const nl = buf[off + 13];
    if (off + 14 + nl > buf.length) continue;
    out.push({
      name: strAscii(buf.subarray(off + 14, off + 14 + nl)),
      sector: u32le(dv, off + 4),
      size: u32le(dv, off + 8),
      dir: (buf[off + 12] & 0x10) !== 0,
    });
    if (left !== 0) stack.push(left * 4);
    if (right !== 0) stack.push(right * 4);
  }
  return out;
}

async function handleFile(file) {
  const log = document.getElementById("log");
  const say = (m) => { log.textContent = m; };
  try {
    say(`Scanning ${file.name} (${(file.size / 1e9).toFixed(2)} GB) locally...`);
    let part = null;
    for (const off of PARTITIONS) {
      if (off + 32 * SECTOR + MAGIC.length > file.size) continue;
      const m = await readSlice(file, off + 32 * SECTOR, MAGIC.length);
      if (strAscii(m) === MAGIC) { part = off; break; }
    }
    if (part === null) throw new Error("Not an Xbox 360 disc image (XDVDFS magic not found).");
    const vd = await readSlice(file, part + 32 * SECTOR, 0x20);
    const dv = new DataView(vd.buffer, vd.byteOffset, vd.byteLength);
    const root = await readDir(file, part, u32le(dv, 0x14), u32le(dv, 0x18));
    const pk = root.find(e => e.dir && e.name.toLowerCase() === "packages");
    if (!pk) throw new Error("No packages/ folder found on this disc image.");
    const entries = (await readDir(file, part, pk.sector, pk.size)).filter(e => !e.dir && e.name.toLowerCase().endsWith(".pkg"));
    say(`Reading headers from ${entries.length} packages...`);
    const packages = [];
    for (const e of entries) {
      const hdr = await readSlice(file, part + e.sector * SECTOR, 0x140);
      packages.push({ name: e.name, size: e.size, header_b64: toB64(hdr) });
    }
    say("Generating manifest on local server...");
    const res = await fetch("/api/manifest-from-headers", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ packages, lang: "en" }),
    });
    const data = await res.json();
    if (!res.ok || !data.ok) throw new Error(data.message || "Server rejected manifest.");
    say(`Done! Manifest ready (${data.entries} packages, ${data.bytes} bytes).`);
    refresh();
  } catch (err) {
    say(`Error: ${err.message}`);
  }
}

async function refresh() {
  try {
    const r = await fetch("/api/launcher/connect");
    const d = await r.json();
    const s = document.getElementById("st-srv");
    s.textContent = d.server_ready ? "Ready" : "Starting...";
    s.className = "v " + (d.server_ready ? "ok" : "warn");
    const g = document.getElementById("st-gw");
    g.textContent = d.gateway_key ? "Ready" : "Initializing...";
    g.className = "v " + (d.gateway_key ? "ok" : "warn");
    const m = document.getElementById("st-man");
    m.textContent = d.manifest_ready ? `Ready (${d.manifest_entries} pkgs)` : "Waiting for launcher";
    m.className = "v " + (d.manifest_ready ? "ok" : "warn");
    document.getElementById("ep-site").textContent = d.site;
    document.getElementById("ep-gw").textContent = d.gateway;
  } catch {}
}

const drop = document.getElementById("drop");
const inp = document.getElementById("file");
drop.addEventListener("click", () => inp.click());
drop.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); inp.click(); } });
drop.addEventListener("dragover", e => { e.preventDefault(); drop.classList.add("over"); });
drop.addEventListener("dragleave", () => drop.classList.remove("over"));
drop.addEventListener("drop", e => { e.preventDefault(); drop.classList.remove("over"); if (e.dataTransfer.files[0]) handleFile(e.dataTransfer.files[0]); });
inp.addEventListener("change", () => { if (inp.files[0]) handleFile(inp.files[0]); });

refresh();
setInterval(refresh, 4000);
</script>
</body>
</html>
"""


def host_name(value: str) -> str:
    """The host of a Host header or an Origin's authority, without the port, lower case ("[::1]:8360" -> "::1")."""
    h = (value or "").strip().lower()
    if h.startswith("["):
        return h[1:].split("]", 1)[0]
    return h.rsplit(":", 1)[0] if ":" in h else h


LOCAL_HOSTS = {"127.0.0.1", "localhost", "::1", host_name(PUBLIC_HOST)}


class Refused(Exception):
    def __init__(self, code: int, why: str):
        super().__init__(why)
        self.code, self.why = code, why


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stderr.write(f"control: {self.address_string()} {fmt % args}\n")

    def check_host(self):
        """Every request: the Host header names this machine (a DNS-rebinding page arrives with its own name)."""
        if host_name(self.headers.get("Host", "")) not in LOCAL_HOSTS:
            raise Refused(403, "this service answers on localhost only")

    def check_post(self, content_type: str):
        """A POST: not from another site (Origin / Sec-Fetch-Site), and with the content type the route expects. Both JSON and
        octet-stream make a browser ask first (a CORS preflight this service never answers), so a blind cross-site post fails."""
        origin = self.headers.get("Origin")
        if origin is not None:
            scheme, _, authority = origin.partition("://")
            if scheme not in ("http", "https") or host_name(authority) not in LOCAL_HOSTS:
                raise Refused(403, "cross-site requests are refused")
        if self.headers.get("Sec-Fetch-Site", "same-origin").strip().lower() not in ("same-origin", "none"):
            raise Refused(403, "cross-site requests are refused")
        got = self.headers.get("Content-Type", "").split(";", 1)[0].strip().lower()
        if got != content_type:
            raise Refused(415, f"Content-Type must be {content_type}")

    def send_json(self, code: int, obj: dict):
        body = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def read_json(self, max_bytes: int = 2 * 1024 * 1024):
        n = int(self.headers.get("Content-Length", "0"))
        if n <= 0 or n > max_bytes:
            raise ValueError("invalid body size")
        return json.loads(self.rfile.read(n).decode("utf-8"))

    def connect_payload(self):
        mi = manifest_info()
        return {
            "ok": True,
            "local": True,
            "api": 1,
            "min_launcher": "0.1.0",
            "site": f"http://{PUBLIC_HOST}:{PUBLIC_CONTROL_PORT}",
            "gateway": f"{PUBLIC_HOST}:{GATEWAY_PORT}",
            "gateway_key": gateway_key(),
            "server_ready": os.path.isfile(READY_PATH),
            "manifest_ready": mi["ready"],
            "manifest_entries": mi.get("entries", 0),
            "players": 0,
        }

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        try:
            self.check_host()
        except Refused as r:
            return self.send_json(r.code, {"ok": False, "code": "refused", "message": r.why})
        if path in ("/", "/index.html"):
            body = HTML_PAGE.encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif path in ("/api/launcher/connect", "/api/launcher/status"):
            self.send_json(200, self.connect_payload())
        elif path == "/health":
            self.send_json(200, {"ok": True})
        else:
            self.send_json(404, {"ok": False, "code": "not_found", "message": "not found"})

    def do_POST(self):
        path = self.path.split("?", 1)[0]
        try:
            self.check_host()
            if path == "/api/launcher/ticket":
                self.check_post("application/json")
                body = self.read_json(64 * 1024)
                tag = body.get("gamertag") or "Guardian"
                aid = int(body.get("aid") or 1)
                ticket, account = mint_local_ticket(tag, aid=aid)
                self.send_json(200, {"ok": True, "ticket": ticket, "account": account})
            elif path == "/api/manifest-from-headers":
                self.check_post("application/json")
                body = self.read_json(4 * 1024 * 1024)
                blob = build_manifest_from_headers(body.get("packages") or [], body.get("lang") or "en")
                info = write_manifest_atomic(blob)
                self.send_json(200, {"ok": True, **info})
            elif path == "/api/manifest":
                self.check_post("application/octet-stream")
                n = int(self.headers.get("Content-Length", "0"))
                if n <= 0 or n > 1024 * 1024:
                    raise ValueError("manifest must be <= 1 MB")
                info = write_manifest_atomic(self.rfile.read(n))
                self.send_json(200, {"ok": True, **info})
            else:
                self.send_json(404, {"ok": False, "code": "not_found", "message": "not found"})
        except Refused as r:
            self.send_json(r.code, {"ok": False, "code": "refused", "message": r.why})
        except Exception as e:
            self.send_json(400, {"ok": False, "code": "bad_request", "message": str(e)})


def main():
    srv = ThreadingHTTPServer(("0.0.0.0", CONTROL_PORT), Handler)
    sys.stderr.write(f"control: listening on http://0.0.0.0:{CONTROL_PORT}\n")
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
