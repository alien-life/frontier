#!/usr/bin/env python3
"""make_manifest_x360.py - the 360 content manifest, built with destiny_re/tools/make_manifest.py
(imported read-only) from the package headers of the Xbox 360 disc, read in place through
XeniaDestiny/tools/xdvdfs_ls.py (seek + read only, nothing extracted or copied).

    make_manifest_x360.py [--iso <360 iso>] --out XeniaDestiny/server/manifest/manifest_en_x360.pb [make_manifest args]

All make_manifest.py options apply (--lang, --guid, --list, --json, --only, --without). The only
differences from the PS3 run: package files come from the XDVDFS \\packages directory, and the
header's platform field is expected to be 3 (every 360 package header carries 3; PS3 ones carry 4).
INFERRED: the 360 client checks platform 3 the way the PS3 client checks 4.
"""
import importlib.util
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.abspath(os.path.join(HERE, "..", "tools"))
spec = importlib.util.spec_from_file_location("make_manifest", os.path.join(TOOLS, "make_manifest.py"))
mm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mm)
spec2 = importlib.util.spec_from_file_location("xdvdfs_ls", os.path.join(TOOLS, "xdvdfs_ls.py"))
xd = importlib.util.module_from_spec(spec2)
spec2.loader.exec_module(xd)

_orig_parse = mm.parse_header


def parse_header_x360(name, h, file_size):
    r = _orig_parse(name, h, file_size)
    plat = int.from_bytes(h[2:4], "big")
    r["problems"] = [p for p in r["problems"] if not p.startswith("platform ")]
    if plat != 3:
        r["problems"].append("platform %d (360 packages carry 3)" % plat)
    return r


def read_headers_x360(args):
    rows = []
    with open(args.iso, "rb") as f:
        part = xd.find_partition(f)
        f.seek(part + 32 * xd.SECTOR + 0x14)
        rsec, rsize = xd.struct.unpack("<II", f.read(8))
        root = xd.read_dir(f, part, rsec, rsize)
        pk = next(e for e in root if e["dir"] and e["name"].lower() == "packages")
        for e in xd.read_dir(f, part, pk["sector"], pk["size"]):
            if e["dir"] or not e["name"].lower().endswith(".pkg"):
                continue
            f.seek(part + e["sector"] * xd.SECTOR)
            rows.append(parse_header_x360(e["name"].lower(), f.read(mm.HEADER_LEN), e["size"]))
    rows.sort(key=lambda r: (r["package_id"], r["language"], r["file"]))
    return rows


mm.read_headers = read_headers_x360
mm.UNPATCHABLE = {n.replace("ps3_", "360_", 1) for n in mm.UNPATCHABLE}

if __name__ == "__main__":
    argv = sys.argv[1:]
    if "--iso" not in argv and "--check" not in argv:
        import glob
        isos = glob.glob(os.path.join(ROOT, "XeniaDestiny", "360Disc", "*XBOX*.iso"))
        argv = ["--iso", isos[0]] + argv
    sys.exit(mm.main(argv))
