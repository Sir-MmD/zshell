#!/usr/bin/env python3
"""Writes the licenses of everything inside the release files to standard output. Needs cargo."""
import hashlib, json, pathlib, re, subprocess, sys

TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-pc-windows-gnu", "aarch64-pc-windows-gnullvm", "x86_64-apple-darwin", "aarch64-apple-darwin"]


def cargo(*words):
    return subprocess.run(["cargo", *words, "--locked"], check=True, capture_output=True, text=True).stdout


used = set()
for target in TARGETS:
    for line in cargo("tree", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "--format", "{p}").splitlines():
        name, version = line.split()[:2]
        used.add((name, version.lstrip("v")))

texts, bare = {}, []
packages = json.loads(cargo("metadata", "--format-version", "1"))["packages"]
for p in sorted(packages, key=lambda p: (p["name"], p["version"])):
    if (p["name"], p["version"]) not in used or p["source"] is None:
        continue
    folder, label = pathlib.Path(p["manifest_path"]).parent, f"{p['name']} {p['version']}"
    files = [f for f in folder.iterdir() if f.is_file() and re.match(r"(?i)(licen[cs]e|copying|copyright|notice|unlicense)", f.name)]
    if "LicenseRef-Slint" in (p["license"] or ""):
        files = [folder / "LICENSES/LicenseRef-Slint-Royalty-free-2.0.md"]
    for f in sorted(files):
        text = f.read_text(errors="replace").strip()
        if text:
            texts.setdefault(hashlib.sha256(" ".join(text.split()).encode()).digest(), (text, []))[1].append(label)
    if not files:
        bare.append(f"{label}: {p['license']}, {', '.join(p['authors']) or 'no authors named'}, {p['repository'] or 'no address'}")

font = pathlib.Path("ui/fonts/OFL.txt").read_text().strip()
rule = "=" * 80
out = [f"Zshell and Zftp contain the work of many others. This lists all of it, with the licenses it came with.\n{len(used) - 1} libraries, written in Rust, C and assembler, and one font family."]
out.append(f"{rule}\nIBM Plex Sans Condensed and IBM Plex Mono\n{rule}\n\n{font}")
for text, labels in sorted(texts.values(), key=lambda t: t[1][0]):
    out.append(f"{rule}\n{', '.join(dict.fromkeys(labels))}\n{rule}\n\n{text}")
out.append(f"{rule}\nLibraries that bring no license text along\n{rule}\n\n" + "\n".join(bare))
out.append(f"{rule}\nThe standard library of Rust\n{rule}\n\nMIT or Apache-2.0, The Rust Project Contributors, https://github.com/rust-lang/rust")
sys.stdout.write("\n\n\n".join(out) + "\n")
