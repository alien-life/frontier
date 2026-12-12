#!/usr/bin/env python3
"""xdvdfs_ls.py - list an Xbox 360 disc image's XDVDFS directory IN PLACE (seek + read only; nothing is
extracted or copied; the ISO is opened read-only).

    xdvdfs_ls.py <iso> [--dir \\packages] [--head N] [--json]

--head N prints the first N bytes (hex) of every listed file, read from its sector, for header study.
XDVDFS: the volume descriptor "MICROSOFT*XBOX*MEDIA" sits at sector 32 of the game partition, which
starts at 0 (plain xiso), 0xFD90000 (XGD2), 0x2080000 (XGD3) or 0x18300000 (XGD1). Root directory
sector (u32 LE) at +0x14, size at +0x18. A directory is a binary tree of entries:
u16 left, u16 right (in dwords), u32 sector, u32 size, u8 attributes (0x10 = directory), u8 name length, name.
"""
import argparse, json, struct, sys

SECTOR = 2048
MAGIC = b"MICROSOFT*XBOX*MEDIA"


def find_partition(f):
    for off in (0, 0xFD90000, 0x2080000, 0x18300000):
        f.seek(off + 32 * SECTOR)
        if f.read(20) == MAGIC:
            return off
    raise SystemExit("no XDVDFS volume descriptor found")


def read_dir(f, part, sector, size):
    f.seek(part + sector * SECTOR)
    data = f.read(size)
    out, seen = [], set()

    def walk(off):
        if off in seen or off + 14 > len(data):
            return
        seen.add(off)
        left, right, sec, sz, attr, nl = struct.unpack_from("<HHIIBB", data, off)
        if left == 0xFFFF and right == 0xFFFF:
            return
        name = data[off + 14: off + 14 + nl].decode("latin1")
        if left:
            walk(left * 4)
        out.append({"name": name, "sector": sec, "size": sz, "dir": bool(attr & 0x10)})
        if right:
            walk(right * 4)

    walk(0)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("iso")
    ap.add_argument("--dir", default="\\")
    ap.add_argument("--head", type=int, default=0)
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args()
    with open(a.iso, "rb") as f:
        part = find_partition(f)
        f.seek(part + 32 * SECTOR + 0x14)
        rsec, rsize = struct.unpack("<II", f.read(8))
        entries = read_dir(f, part, rsec, rsize)
        for comp in [c for c in a.dir.replace("/", "\\").split("\\") if c]:
            d = next((e for e in entries if e["dir"] and e["name"].lower() == comp.lower()), None)
            if not d:
                raise SystemExit(f"no directory {comp}")
            entries = read_dir(f, part, d["sector"], d["size"])
        for e in entries:
            if a.head and not e["dir"]:
                f.seek(part + e["sector"] * SECTOR)
                e["head_hex"] = f.read(min(a.head, e["size"])).hex()
        if a.json:
            json.dump({"partition": part, "dir": a.dir, "entries": entries}, sys.stdout, indent=1)
        else:
            print(f"partition 0x{part:X} dir {a.dir}: {len(entries)} entries")
            for e in entries:
                print(f"{'d' if e['dir'] else '-'} {e['size']:>12} sec {e['sector']:>8}  {e['name']}" +
                      (f"  {e['head_hex']}" if e.get("head_hex") else ""))


if __name__ == "__main__":
    main()
