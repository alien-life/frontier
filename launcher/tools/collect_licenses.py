#!/usr/bin/env python3
"""Collects what a download that contains the Xenia binary must carry: the licence texts of every component in the binary, the quoted
notices of files that have no licence file, THIRD_PARTY_NOTICES.txt and SOURCE.txt (where the corresponding source is). It FAILS (exit 1) if

  * a library in the Xenia build directory (lib*.a) is not in licenses/LICENSES.tsv,
  * a listed licence file is missing or empty,
  * the FFmpeg configuration is not an LGPL-only one (CONFIG_GPL / CONFIG_NONFREE / CONFIG_VERSION3 not 0, or FFMPEG_LICENSE not LGPL),
  * a GPL-licensed file of FFmpeg (LICENSE.md list) is in the compiled file list.

    collect_licenses.py --xenia-src <emulator checkout> --build-dir <checkout>/build/bin/Linux/Release --out DIR
                        [--source-url URL] [--source-commit SHA] [--project-url URL]
"""
import argparse, os, re, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
TSV = os.path.join(HERE, "licenses", "LICENSES.tsv")
LIBMAP = {"libaes_128.a": "aes_128", "libcapstone.a": "capstone", "libdiscord-rpc.a": "discord-rpc", "libdxbc.a": "dxbc", "libfmt.a": "fmt",
          "libglslang-spirv.a": "glslang", "libimgui.a": "imgui", "liblibavcodec.a": "ffmpeg", "liblibavutil.a": "ffmpeg", "libmspack.a": "mspack",
          "libsnappy.a": "snappy", "libxxhash.a": "xxhash"}
errors = []


def err(m):
    errors.append(m)
    print("collect_licenses: ERROR " + m, file=sys.stderr)


def rows():
    out = []
    for ln in open(TSV, encoding="utf-8"):
        if ln.startswith("#") or not ln.strip():
            continue
        c = ln.rstrip("\n").split("\t") + [""] * 7
        out.append({"id": c[0], "name": c[1], "spdx": c[2], "how": c[3], "lic": [x for x in c[4].split(",") if x], "hdr": [x for x in c[5].split(",") if x], "note": c[6]})
    return out


def leading_comment(path, maxlines=60):
    """the first block of comment lines of a source file (the notice the author put there)"""
    keep = []
    for i, ln in enumerate(open(path, encoding="utf-8", errors="replace")):
        if i >= maxlines:
            break
        s = ln.strip()
        if s.startswith(("/*", "*", "//", "**", "#", "-")) or s.endswith("*/") or (keep and s == ""):
            keep.append(ln.rstrip())
        elif keep:
            break
    return "\n".join(keep).strip()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--xenia-src", required=True)
    ap.add_argument("--build-dir", default="")
    ap.add_argument("--out", required=True)
    ap.add_argument("--source-url", default="https://github.com/alien-life/xenia-frontier")
    ap.add_argument("--source-commit", default="")
    ap.add_argument("--project-url", default="https://github.com/alien-life/frontier")
    a = ap.parse_args()
    tp = os.path.join(a.xenia_src, "third_party")
    R = rows()
    ids = {r["id"] for r in R}
    if a.build_dir:
        libs = sorted(f for f in os.listdir(a.build_dir) if f.startswith("lib") and f.endswith(".a") and not f.startswith("libxenia-"))
        for f in libs:
            if f not in LIBMAP:
                err("%s is linked into the build but not in collect_licenses.py's library map / LICENSES.tsv" % f)
            elif LIBMAP[f] not in ids:
                err("%s maps to %s which has no row in LICENSES.tsv" % (f, LIBMAP[f]))
    # FFmpeg must be LGPL-only
    cfg = open(os.path.join(tp, "FFmpeg", "config_linux_x86_64.h"), encoding="utf-8").read()
    for k in ("CONFIG_GPL", "CONFIG_NONFREE", "CONFIG_VERSION3"):
        m = re.search(r"#define %s (\d)" % k, cfg)
        if not m or m.group(1) != "0":
            err("FFmpeg %s is not 0 (%s): not an LGPL-2.1 configuration" % (k, m.group(1) if m else "missing"))
    if 'FFMPEG_LICENSE "LGPL version 2.1 or later"' not in cfg:
        err("FFmpeg FFMPEG_LICENSE is not LGPL 2.1+")
    lic = open(os.path.join(tp, "FFmpeg", "LICENSE.md"), encoding="utf-8").read()
    gpl_part = lic.split("GPL parts of FFmpeg are:")[1].split("Should you")[0] if "GPL parts of FFmpeg are:" in lic else ""
    gpl_files = set(re.findall(r"`([A-Za-z0-9_./-]+\.[ch])`", gpl_part))
    compiled = set()
    for d in ("libavcodec", "libavutil"):
        t = open(os.path.join(tp, "FFmpeg", d, "premake5.lua"), encoding="utf-8").read()
        compiled |= {os.path.basename(x) for x in re.findall(r'"([A-Za-z0-9_./-]+\.c)"', t)}
    bad = sorted(f for f in gpl_files if os.path.basename(f) in compiled)
    if bad or not gpl_files:
        err("GPL-licensed FFmpeg files are in the compiled list (or the GPL list could not be read): %s" % bad)
    # licence texts and notices
    L = os.path.join(a.out, "LICENSES")
    os.makedirs(L, exist_ok=True)
    notes = []
    for r in R:
        d = os.path.join(L, r["id"])
        os.makedirs(d, exist_ok=True)
        for f in r["lic"]:
            if f == "+GOROOT":
                src = os.path.join(subprocess.check_output(["go", "env", "GOROOT"], text=True).strip(), "LICENSE")
            else:
                src = os.path.join(a.xenia_src, f[1:]) if f.startswith("@") else os.path.join(tp, f)
            if not os.path.isfile(src) or os.path.getsize(src) == 0:
                err("licence file missing or empty: %s (%s)" % (src, r["id"]))
                continue
            with open(src, "rb") as i, open(os.path.join(d, os.path.basename(src)), "wb") as o:
                o.write(i.read())
        for f in r["hdr"]:
            src = os.path.join(tp, f)
            if not os.path.isfile(src):
                err("notice source missing: %s (%s)" % (src, r["id"]))
                continue
            text = leading_comment(src)
            if len(text) < 40:
                err("no notice found at the top of %s (%s)" % (src, r["id"]))
                continue
            with open(os.path.join(d, "NOTICE-" + os.path.basename(src) + ".txt"), "w", encoding="utf-8") as o:
                o.write("Notice quoted from third_party/%s\n\n%s\n" % (f, text))
        if not r["lic"] and not r["hdr"]:
            err("%s has neither a licence file nor a notice source" % r["id"])
    # commits
    def commit(sub):
        try:
            return subprocess.check_output(["git", "-C", a.xenia_src, "ls-tree", "HEAD", "third_party/" + sub], text=True).split()[2]
        except Exception:
            return "?"
    ffc = commit("FFmpeg")
    src_commit = a.source_commit
    if not src_commit:
        try:
            src_commit = subprocess.check_output(["git", "-C", a.xenia_src, "rev-parse", "HEAD"], text=True).strip()
        except Exception:
            src_commit = "?"
    # where the corresponding source is (the LGPL parts included)
    open(os.path.join(a.out, "SOURCE.txt"), "w").write(
        "SOURCE CODE OF THE EMBEDDED EMULATOR (GNU LGPL 2.1, section 6)\n\n"
        "The program 'xenia' embedded in this download statically contains two libraries under the GNU Lesser General Public License, version 2.1 or later:\n"
        "  - FFmpeg libavcodec and libavutil (Xenia's fork, FFmpeg release 4.4, commit %s,\n"
        "    https://github.com/xenia-project/FFmpeg), configured with --disable-everything --enable-decoder=xmaframes (LGPL only: no GPL or nonfree parts)\n"
        "  - libmspack (LZX decompression, vendored in the Xenia source tree)\n\n"
        "Their complete source as compiled, the whole program's source (Xenia, BSD-3-Clause, with this project's changes) and the build scripts\n"
        "needed to rebuild and relink the program with a modified version of either library are in one repository:\n\n"
        "    %s   commit %s   (git clone --recursive)\n\n"
        "Build as the release workflow does (.github/workflows/release.yml of %s): `xenia-build premake` and\n"
        "`xenia-build build --config=release`. Xenia's premake files list the exact sources of both libraries.\n\n"
        "If that repository is not reachable for you, the publisher of this download provides the same source on request (open an issue at\n"
        "%s), for at least three years from the date of the download, at no more than the cost of copying.\n"
        % (ffc, a.source_url, src_commit, a.project_url, a.project_url))
    # THIRD_PARTY_NOTICES.txt
    with open(os.path.join(a.out, "THIRD_PARTY_NOTICES.txt"), "w") as o:
        o.write("THIRD-PARTY NOTICES for the 'xenia' program in this download\n"
                "(generated by tools/collect_licenses.py from licenses/LICENSES.tsv; texts in LICENSES/<id>/)\n\n"
                "Xenia is Copyright (c) 2015, Ben Vanik and contributors, BSD-3-Clause (LICENSES/xenia/LICENSE). This project's changes to it are offered\n"
                "under the same licence (the source repository: SOURCE.txt).\n\n")
        for r in R:
            o.write("* %s\n    licence: %s\n    in the program: %s\n    texts: LICENSES/%s/\n%s\n" % (r["name"], r["spdx"], r["how"], r["id"], ("    note: " + r["note"] + "\n") if r["note"] else ""))
        o.write("\nThe checksum routine in DXBCChecksum is derived from the RSA Data Security, Inc. MD5 Message Digest Algorithm.\n"
                "This software is based in part on the work of the Independent JPEG Group (FFmpeg's libavcodec/jfdctfst.c and jrevdct.c are taken from libjpeg;\n"
                "FFmpeg's LICENSE.md requires this credit when only executables are distributed; the files are used unchanged by this project).\n"
                "pe_image.h reproduces Microsoft NT image structure layouts (no licence text in the file).\n"
                "On Linux the program also uses, from the operating system it runs on (not part of this download): SDL2 (zlib), GTK 3 (LGPL-2.1+),\n"
                "Mesa / Vulkan drivers (MIT), glibc (LGPL-2.1+), liblz4 (BSD-2), libunwind (MIT).\n")
    print("collect_licenses: %d components, %d errors; FFmpeg LGPL-only: %s" % (len(R), len(errors), "yes" if not any("FFmpeg" in e for e in errors) else "NO"))
    return 1 if errors else 0


sys.exit(main())
