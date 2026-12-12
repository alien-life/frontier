#!/usr/bin/env python3
"""
make_manifest.py - build a content manifest for Destiny 1.00 (BLUS31181) that names the disc's own
"patchable" packages, so that connect state 0x11 registers them (game/CONNECT_STATES.md section 4.7,
REQUESTS R20).  Without such a list the game halts in state 0x12 with "The game disc cannot be read".

It reads only the first 0x140 bytes of every package, in place: either straight from the ISO image
(a small ISO9660/Joliet directory walk, nothing is extracted or copied) or from a directory that
holds .pkg files.  Standard library only.

    python3 tools/make_manifest.py --iso "firmware/Destiny (USA) (En,Fr,De,Es,It,Pt).iso" \
        --out server/data/manifest_en.pb --guid 00000000-0000-4000-8000-000000000001 \
        --url http://www1.signon.deadorbit.net/manifest/manifest_en.pb --timeouts 10000,30000,60000
    python3 tools/make_manifest.py --iso <iso> --list          # table of all packages, nothing written
    python3 tools/make_manifest.py --check <manifest.pb>       # decode a manifest written earlier

What the client does with it (read in the 1.00 EBOOT; see CONNECT_STATES.md for addresses):
  manifest = nanopb message, table 0x12A2E7D.  Only two members are produced here:
    3: repeated { 1: u32 content id, 2: string name, 3: u32 package id, 4: u64 group id }   (max 800)
       (the same 160 names, package ids and group ids are in the manifest Bungie's servers still
       served in 2016, research/MANIFEST_AND_SIGNON_SAMPLES.md section 4.2)
    5: string GUID (<= 36 chars) - must equal the GUID of the Engine Configuration (sign-on field 4.3,
       sub-message 1, field 3)
  State 0x11 registers every list-3 entry whose content id is not of type 0xB (top nibble); it takes
  the file-name part of `name` (directory and extension dropped) and the package layer opens
  "packages/<name>.pkg" below the game's USRDIR.  With the retail "strict" flag the header of that
  file must carry the same package id (u16 at +4) and the same group id (u64 at +8) as the entry,
  and ANY entry that fails to register halts the game with the same disc-read dialog.  Two packages
  with the same package id and group id cannot both be registered, so exactly one language variant
  of each localised package may be listed (--lang).  The three "*_unpatchable_0" packages are
  registered by the game itself at boot and must not be listed.

Package header fields used (big-endian): +0 u16 version (0x18), +2 u16 platform (4 = PS3),
+4 u16 package id, +8 u64 group id, +0x20 u16 patch level, +0x22 u16 language (0 = neutral,
1 en, 2 fr, 3 it, 4 de, 5 sp, 6 jpn, 7 pt), +0x13C u32 file size.
"""
import argparse
import json
import os
import struct
import sys

SECTOR = 2048
PKG_DIR = ("PS3_GAME", "USRDIR", "packages")
LANGS = {0: "-", 1: "en", 2: "fr", 3: "it", 4: "de", 5: "sp", 6: "jpn", 7: "pt"}
# registered by the game itself in connect state 2 (name table 0x175F320, prefix "ps3_")
UNPATCHABLE = ("ps3_client_bootstrap_unpatchable_0", "ps3_ui_startup_unpatchable_0", "ps3_ui_bootflow_unpatchable_0")
HEADER_LEN = 0x140
# list-3 field 1.  The client registers every entry whose id is not of type 0xB (top nibble) and
# treats type 0xD as content to download/install.  0xA0000001 is the id a real (2016, digital SKU)
# manifest gives to packages that are not part of a downloadable container
# (research/MANIFEST_AND_SIGNON_SAMPLES.md section 4.2); that manifest marks the disc-era packages
# 0xD00000BB because on the digital SKU they ARE downloaded content - not usable for a disc.
DEFAULT_CONTENT_ID = 0xA0000001


# ---------------------------------------------------------------- ISO9660 / Joliet, read-only

def _dir_records(f, lba, size):
    f.seek(lba * SECTOR)
    data = f.read(size)
    pos = 0
    while pos < len(data):
        n = data[pos]
        if n == 0:                                   # records do not cross sectors: skip the padding
            pos = (pos // SECTOR + 1) * SECTOR
            continue
        rec = data[pos:pos + n]
        pos += n
        ext_lba, ext_size = struct.unpack_from("<I", rec, 2)[0], struct.unpack_from("<I", rec, 10)[0]
        flags, name_len = rec[25], rec[32]
        yield rec[33:33 + name_len], ext_lba, ext_size, bool(flags & 2)


def _volume_root(f):
    """(root lba, root size, joliet?) - prefers the Joliet supplementary descriptor (long names)."""
    primary = joliet = None
    for i in range(16, 64):
        f.seek(i * SECTOR)
        d = f.read(SECTOR)
        if len(d) < SECTOR or d[1:6] != b"CD001":
            break
        if d[0] == 255:
            break
        root = (struct.unpack_from("<I", d, 156 + 2)[0], struct.unpack_from("<I", d, 156 + 10)[0])
        if d[0] == 1:
            primary = root
        elif d[0] == 2 and d[88:91] in (b"%/@", b"%/C", b"%/E"):
            joliet = root
    if joliet:
        return joliet + (True,)
    if primary:
        return primary + (False,)
    raise SystemExit("make_manifest: no ISO9660 volume descriptor found")


def iso_packages(path):
    """yield (file name, byte offset in the image, size) for every .pkg under PS3_GAME/USRDIR/packages"""
    with open(path, "rb") as f:
        lba, size, joliet = _volume_root(f)

        def decode(raw):
            if raw in (b"\x00", b"\x01"):
                return None
            s = raw.decode("utf-16-be") if joliet else raw.decode("ascii", "replace")
            return s.split(";")[0]

        for part in PKG_DIR:
            for raw, e_lba, e_size, is_dir in _dir_records(f, lba, size):
                name = decode(raw)
                if name and is_dir and name.upper() == part.upper():
                    lba, size = e_lba, e_size
                    break
            else:
                raise SystemExit("make_manifest: %s not found in the image" % "/".join(PKG_DIR))
        out = []
        for raw, e_lba, e_size, is_dir in _dir_records(f, lba, size):
            name = decode(raw)
            if name and not is_dir and name.lower().endswith(".pkg"):
                out.append((name.lower(), e_lba * SECTOR, e_size))
        return out


def read_headers(args):
    """list of dicts, one per package file"""
    rows = []
    if args.iso:
        files = iso_packages(args.iso)
        with open(args.iso, "rb") as f:
            for name, off, size in files:
                f.seek(off)
                rows.append(parse_header(name, f.read(HEADER_LEN), size))
    else:
        for name in sorted(os.listdir(args.dir)):
            if name.lower().endswith(".pkg"):
                p = os.path.join(args.dir, name)
                with open(p, "rb") as f:
                    rows.append(parse_header(name.lower(), f.read(HEADER_LEN), os.path.getsize(p)))
    rows.sort(key=lambda r: (r["package_id"], r["language"], r["file"]))
    return rows


def parse_header(name, h, file_size):
    if len(h) < HEADER_LEN:
        raise SystemExit("make_manifest: %s is shorter than a package header" % name)
    version, platform, package_id = struct.unpack_from(">HHH", h, 0)
    group_id = struct.unpack_from(">Q", h, 8)[0]
    patch, language = struct.unpack_from(">HH", h, 0x20)
    size_field = struct.unpack_from(">I", h, 0x13C)[0]
    base = name[:-4]
    problems = []
    if version != 0x18:
        problems.append("version 0x%X (client wants 0x18)" % version)
    if platform != 4:
        problems.append("platform %d (client wants 4)" % platform)
    if size_field != file_size:
        problems.append("header size 0x%X != file size 0x%X" % (size_field, file_size))
    if patch >= 0x10:
        problems.append("patch level %d (client wants < 16)" % patch)
    if not 0xA <= package_id <= 0xBFF:
        problems.append("package id 0x%X outside 0xA..0xBFF" % package_id)
    return {"file": name, "name": base, "package_id": package_id, "group_id": group_id, "patch": patch,
            "language": language, "size": file_size, "unpatchable": base in UNPATCHABLE, "problems": problems}


# ---------------------------------------------------------------- protobuf (the subset nanopb reads here)

def varint(v):
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        out.append(b | (0x80 if v else 0))
        if not v:
            return bytes(out)


def lv(field, data):
    return varint(field << 3 | 2) + varint(len(data)) + data


def vi(field, value):
    return varint(field << 3) + varint(value)


def manifest_entry(content_id, name, package_id, group_id):
    return lv(3, vi(1, content_id) + lv(2, name.encode("ascii")) + vi(3, package_id) + vi(4, group_id))


def engine_configuration(url, guid, timeouts=None):
    """the bytes of sign-on reply field 4.3: Engine Configuration {1: {2: url, 3: guid}} and, when
    asked for, {5: {7: Demonware connect ms, 8: BAP sign-in ms, 9: account login ms}} (default 10000
    each; the decoder resets every field that is not present to its default)"""
    blob = lv(1, lv(2, url.encode("ascii")) + lv(3, guid.encode("ascii")))
    if timeouts:
        blob += lv(5, b"".join(vi(f, ms) for f, ms in zip((7, 8, 9), timeouts)))
    return blob


def select(rows, lang, include, exclude):
    """the rows a manifest for `lang` should list, and the reasons for leaving the others out"""
    chosen, skipped = [], []
    want = [k for k, v in LANGS.items() if v == lang][0]
    seen = {}
    for r in rows:
        why = None
        if r["unpatchable"]:
            why = "registered by the game itself at boot"
        elif r["problems"]:
            why = "; ".join(r["problems"])
        elif r["language"] not in (0, want):
            why = "language %s" % LANGS.get(r["language"], r["language"])
        elif include and not any(s in r["name"] for s in include):
            why = "not selected by --only"
        elif exclude and any(s in r["name"] for s in exclude):
            why = "left out by --without"
        elif (r["package_id"], r["patch"]) in seen:
            why = "same package id and patch level as %s" % seen[(r["package_id"], r["patch"])]
        if why:
            skipped.append((r, why))
        else:
            seen[(r["package_id"], r["patch"])] = r["file"]
            chosen.append(r)
    return chosen, skipped


def decode_manifest(data):
    """minimal decoder for --check: returns (entries, guid, other top-level fields seen)"""
    def rd_varint(b, p):
        v = s = 0
        while True:
            c = b[p]
            p += 1
            v |= (c & 0x7F) << s
            s += 7
            if not c & 0x80:
                return v, p

    def fields(b):
        p = 0
        while p < len(b):
            key, p = rd_varint(b, p)
            if key & 7 == 0:
                v, p = rd_varint(b, p)
            elif key & 7 == 2:
                n, p = rd_varint(b, p)
                v, p = b[p:p + n], p + n
            else:
                raise ValueError("wire type %d not used by this message" % (key & 7))
            yield key >> 3, v

    entries, guid, other = [], None, {}
    for num, val in fields(data):
        if num == 3:
            e = dict(fields(val))
            entries.append({"content_id": e.get(1), "name": e.get(2, b"").decode(), "package_id": e.get(3),
                            "group_id": e.get(4)})
        elif num == 5:
            guid = val.decode()
        else:
            other[num] = other.get(num, 0) + 1
    return entries, guid, other


def main(argv=None):
    ap = argparse.ArgumentParser(description="content manifest generator for Destiny 1.00 (see the file header)")
    src = ap.add_mutually_exclusive_group()
    src.add_argument("--iso", help="disc image; package headers are read in place")
    src.add_argument("--dir", help="directory with .pkg files (instead of --iso)")
    src.add_argument("--check", metavar="MANIFEST", help="decode a manifest file and print a summary")
    ap.add_argument("--lang", default="en", choices=[v for v in LANGS.values() if v != "-"])
    ap.add_argument("--guid", default="00000000-0000-4000-8000-000000000001", help="manifest GUID, <= 36 chars")
    ap.add_argument("--content-id", type=lambda s: int(s, 0), default=DEFAULT_CONTENT_ID,
                    help="list-3 field 1 of every entry (default 0xA0000001; must not have top nibble 0xB or 0xD)")
    ap.add_argument("--only", action="append", default=[], metavar="SUBSTR", help="list only packages whose name contains this")
    ap.add_argument("--without", action="append", default=[], metavar="SUBSTR", help="leave out packages whose name contains this")
    ap.add_argument("--out", help="write the manifest here")
    ap.add_argument("--url", help="also print the Engine Configuration bytes (sign-on field 4.3) for this manifest URL")
    ap.add_argument("--timeouts", metavar="DW,BAP,LOGIN", help="with --url: also set the three connect time-outs (ms), "
                    "e.g. 10000,30000,60000")
    ap.add_argument("--list", action="store_true", help="print the package table (all files, with the reason when left out)")
    ap.add_argument("--json", action="store_true", help="print the chosen entries as JSON lines instead of a table")
    a = ap.parse_args(argv)

    if a.check:
        data = open(a.check, "rb").read()
        entries, guid, other = decode_manifest(data)
        print("%d bytes, %d list-3 entries, GUID %r, other top-level fields %r" % (len(data), len(entries), guid, other))
        ids = [e["package_id"] for e in entries]
        print("package ids 0x%X..0x%X, %d distinct" % (min(ids), max(ids), len(set(ids))) if ids else "no entries")
        return 0
    if not (a.iso or a.dir):
        ap.error("one of --iso, --dir, --check is required")
    if len(a.guid) > 36:
        ap.error("GUID longer than 36 characters")
    if (a.content_id >> 28) in (0xB, 0xD, 0xF):
        ap.error("content ids of type 0xB/0xD are treated as downloadable content by the client")

    rows = read_headers(a)
    chosen, skipped = select(rows, a.lang, a.only, a.without)
    if len(chosen) > 800:
        raise SystemExit("make_manifest: %d entries, the client's list holds 800" % len(chosen))
    body = b"".join(manifest_entry(a.content_id, r["name"], r["package_id"], r["group_id"]) for r in chosen) + lv(5, a.guid.encode())
    if len(body) > 0x4E440:
        raise SystemExit("make_manifest: %d bytes, the client's download buffer holds 0x4E440" % len(body))

    if a.json:
        for r in chosen:
            print(json.dumps({k: r[k] for k in ("name", "package_id", "group_id", "language", "size")}))
    elif a.list:
        print("%-46s %-6s %-18s %-4s %-5s %s" % ("file", "id", "group id", "lang", "patch", "listed / why not"))
        why = {r["file"]: w for r, w in skipped}
        for r in rows:
            print("%-46s 0x%04X 0x%016X %-4s %-5d %s" % (r["file"], r["package_id"], r["group_id"],
                                                        LANGS.get(r["language"], r["language"]), r["patch"],
                                                        why.get(r["file"], "listed")))
    print("%d package files; %d listed (language %s + neutral), %d left out; manifest %d bytes, GUID %s"
          % (len(rows), len(chosen), a.lang, len(skipped), len(body), a.guid), file=sys.stderr)
    bad = [(r["file"], w) for r, w in skipped if r["problems"]]
    for f, w in bad:
        print("  NOT LISTED, header would be refused by the client: %s (%s)" % (f, w), file=sys.stderr)
    if a.out:
        with open(a.out, "wb") as f:
            f.write(body)
        print("wrote %s" % a.out, file=sys.stderr)
    if a.url:
        if len(a.url) > 255:
            ap.error("URL longer than 255 characters")
        timeouts = None
        if a.timeouts:
            timeouts = [int(x) for x in a.timeouts.split(",")]
            if len(timeouts) != 3:
                ap.error("--timeouts wants three numbers")
        blob = engine_configuration(a.url, a.guid, timeouts)
        print("sign-on reply field 4.3 (Engine Configuration, %d bytes): %s" % (len(blob), blob.hex()))
        field4 = vi(1, 1) + vi(2, 1) + lv(3, blob)
        print("sign-on reply field 4 as a whole, key 0x22 (%d bytes): %s" % (len(lv(4, field4)), lv(4, field4).hex()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
