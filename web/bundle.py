#!/usr/bin/env python3
"""Packs files for `Files.unpack`: bundle.py OUT /path/in/the/page=file-or-text:... [...]

Each argument is DEST=SOURCE; SOURCE is a file, a folder (packed whole), or
`-> TARGET` for a symbolic link.
"""
import json, os, sys

def main():
    out, items = sys.argv[1], sys.argv[2:]
    index, data = [], []
    def add(dest, src):
        b = open(src, "rb").read()
        index.append([dest, len(b)]); data.append(b)
    for item in items:
        dest, src = item.split("=", 1)
        if src.startswith("-> "):
            index.append([dest, src[3:]])
        elif os.path.isdir(src):
            for root, dirs, files in os.walk(src):
                dirs.sort()
                for f in sorted(files):
                    p = os.path.join(root, f)
                    d = dest.rstrip("/") + "/" + os.path.relpath(p, src)
                    if os.path.islink(p): index.append([d, os.readlink(p)])
                    else: add(d, p)
        else:
            add(dest, src)
    with open(out, "wb") as f:
        f.write(json.dumps(index, separators=(",", ":")).encode() + b"\n")
        for b in data: f.write(b)
    print(out, os.path.getsize(out), "bytes,", len(index), "files")

main()
