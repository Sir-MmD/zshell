#!/bin/sh
# Makes the icons for Windows (.ico) and macOS (.icns) from the drawings in ui/icons. Only needed when those change.
# Needs rsvg-convert, icotool and python3.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
for set in zshell:app:session zftp:app-files:session-files; do
    name=${set%%:*} drawings=${set#*:}
    svg=ui/icons/${drawings%%:*}.svg small=ui/icons/${drawings##*:}.svg
    for size in 16 20 24; do rsvg-convert -w $size -h $size "$small" -o "$work/$size.png"; done
    for size in 32 40 48 64 128 256 512 1024; do rsvg-convert -w $size -h $size "$svg" -o "$work/$size.png"; done
    # macOS leaves room around the shape of an icon.
    for size in 32 64 128 256 512 1024; do
        inner=$((size * 824 / 1024)) edge=$((size * 100 / 1024))
        rsvg-convert -w $inner -h $inner --page-width $size --page-height $size --left $edge --top $edge "$svg" -o "$work/mac$size.png"
    done
    icotool -c -o "packaging/icons/$name.ico" "$work/16.png" "$work/20.png" "$work/24.png" "$work/32.png" "$work/40.png" "$work/48.png" "$work/64.png" -r "$work/256.png"
    python3 - "$work" "packaging/icons/$name.icns" <<'P'
import struct, sys
work, out = sys.argv[1:]
kinds = [("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256), ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024)]
body = b"".join(kind.encode() + struct.pack(">I", len(png) + 8) + png for kind, png in ((k, open(f"{work}/mac{n}.png", "rb").read()) for k, n in kinds))
open(out, "wb").write(b"icns" + struct.pack(">I", len(body) + 8) + body)
P
done
rm -r "$work"
ls -l packaging/icons
