#!/usr/bin/env python3
"""mac-stubs.py FOLDER: lets a program for macOS be linked on Linux without Apple's SDK.

It writes one small text file for each library of macOS that the program names. Such a file says only where the
library is on a Mac. macOS then looks for the functions itself when the program starts (see "dynamic_lookup" in release.sh).
With the real SDK, which needs an Apple account, a mistake would show up when linking and not at the start.
"""
import pathlib, sys

VERSIONS = {"AppKit": "C", "Foundation": "C"}
FRAMEWORKS = """AppKit ApplicationServices AudioToolbox Carbon Cocoa CloudKit CoreData CoreFoundation CoreGraphics CoreImage
CoreLocation CoreServices CoreText CoreVideo Foundation GSS ImageIO IOKit IOSurface LinkPresentation Metal OpenGL QuartzCore Security
SystemConfiguration UniformTypeIdentifiers UserNotifications""".split()
LIBRARIES = {"objc": "/usr/lib/libobjc.A.dylib", "iconv": "/usr/lib/libiconv.2.dylib"}

def stub(place):
    targets = "[ x86_64-macos, arm64-macos ]"
    return f"--- !tapi-tbd\ntbd-version: 4\ntargets: {targets}\ninstall-name: '{place}'\ncurrent-version: 1\ncompatibility-version: 1\nexports:\n  - targets: {targets}\n    symbols: [ ]\n...\n"

out = pathlib.Path(sys.argv[1])
for name in FRAMEWORKS:
    folder = out / "frameworks" / f"{name}.framework"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{name}.tbd").write_text(stub(f"/System/Library/Frameworks/{name}.framework/Versions/{VERSIONS.get(name, 'A')}/{name}"))
(out / "lib").mkdir(parents=True, exist_ok=True)
for name, place in LIBRARIES.items():
    (out / "lib" / f"lib{name}.tbd").write_text(stub(place))
