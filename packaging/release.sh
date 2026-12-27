#!/bin/sh
# Builds the release files into dist/. Without arguments all of them, otherwise the systems that are named:
#   packaging/release.sh linux windows macos
# Needs only podman or docker on Linux. Every file has all libraries inside that do not belong to the system itself.
set -eu
cd "$(dirname "$0")/.."
box=$(command -v podman || command -v docker) || { echo "This needs podman or docker." >&2; exit 1; }
"$box" build -q -t zshell-release -f packaging/Containerfile packaging
mkdir -p dist
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
made=target/release-builds

inside() {
    "$box" run --rm -v "$PWD:/work" -v zshell-registry:/usr/local/cargo/registry -w /work -e CARGO_TARGET_DIR=/work/$made ${SDKROOT:+-v "$SDKROOT:/sdk:ro"} "$@"
}

# place FROM TO: changes a file at once, even while the old one is running.
place() { cp "$1" "$2.new" && chmod 755 "$2.new" && mv -f "$2.new" "$2"; }

# Only the C library of the system stays outside, because windows, graphics drivers and smart cards are loaded
# through it. Version 2.28 (2018) or newer is enough.
linux() {
    for pair in amd64:x86_64 arm64:aarch64; do
        name=dist/zshell-linux-${pair%%:*} target=${pair##*:}-unknown-linux-gnu
        inside zshell-release cargo zigbuild --locked --release --target "$target.2.28"
        place "$made/$target/release/zshell" "$name"
        others=$(readelf -d "$name" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | grep -vE '^(libc|libm|libdl|libpthread|librt|ld-linux.*)\.so' || true)
        [ -z "$others" ] || { echo "$name still needs: $others" >&2; exit 1; }
    done
}

# Windows 10 or newer.
windows() {
    for pair in amd64:x86_64-pc-windows-gnu arm64:aarch64-pc-windows-gnullvm; do
        name=dist/zshell-windows-${pair%%:*}.exe target=${pair##*:}
        inside zshell-release cargo zigbuild --locked --release --target "$target"
        place "$made/$target/release/zshell.exe" "$name"
        # These are parts of Windows 10. Anything else would be missing on another computer.
        others=$(inside zshell-release python3 packaging/needs.py "$name" | grep -viE '^(api-ms-win-|(advapi32|bcrypt|bcryptprimitives|combase|comctl32|comdlg32|credui|crypt32|cryptbase|d3d11|dcomp|dwmapi|dwrite|dxgi|gdi32|imm32|iphlpapi|kernel32|kernelbase|ncrypt|netapi32|ntdll|ole32|oleaut32|opengl32|propsys|rpcrt4|secur32|setupapi|shell32|shlwapi|ucrtbase|uiautomationcore|user32|userenv|usp10|uxtheme|version|winmm|winspool|ws2_32)\.)' || true)
        [ -z "$others" ] || { echo "$name still needs: $others" >&2; exit 1; }
    done
}

# macOS 11 or newer. One file works on both kinds of processor. With SDKROOT=/path/to/MacOSX.sdk Apple's own SDK is used
# for linking, otherwise the stubs of mac-stubs.py.
macos() {
    name=dist/zshell-macos
    if [ -n "${SDKROOT:-}" ]; then
        set -- -e SDKROOT=/sdk
    else
        python3 packaging/mac-stubs.py $made/mac-stubs
        set -- -e "RUSTFLAGS=-L framework=/work/$made/mac-stubs/frameworks -L native=/work/$made/mac-stubs/lib -C link-arg=-undefined -C link-arg=dynamic_lookup"
    fi
    for target in x86_64-apple-darwin aarch64-apple-darwin; do
        inside -e MACOSX_DEPLOYMENT_TARGET=11.0 "$@" zshell-release cargo zigbuild --locked --release --target $target
    done
    rm -rf $made/apps && mkdir -p $made/apps
    inside zshell-release rcodesign macho-universal-create -o $made/zshell-macos $made/x86_64-apple-darwin/release/zshell $made/aarch64-apple-darwin/release/zshell
    app Zshell zshell app.zshell.zshell ssh
    app Zftp zftp app.zshell.zftp sftp
    # Macs with Apple's processors start nothing without a signature. This one says that nobody vouches for the program.
    # A signature of a developer needs an account of Apple.
    for signed in $made/zshell-macos $made/apps/Zshell.app $made/apps/Zftp.app; do inside zshell-release rcodesign sign --binary-identifier app.zshell.zshell "$signed" > /dev/null 2>&1 || { echo "$signed was not signed." >&2; exit 1; }; done
    place $made/zshell-macos $name
    rm -f dist/zshell-macos-apps.zip
    python3 - $made/apps dist/zshell-macos-apps.zip <<'P'
import pathlib, sys, zipfile
folder, out = map(pathlib.Path, sys.argv[1:])
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for file in sorted(folder.rglob("*")):
        if file.is_file(): z.write(file, file.relative_to(folder))
P
}

# app NAME PROGRAM ID LINK: the folder that macOS calls a program. src/os/mac/install.rs makes the same one.
app() {
    at=$made/apps/$1.app/Contents
    mkdir -p "$at/MacOS" "$at/Resources"
    cp $made/zshell-macos "$at/MacOS/$2"
    chmod 755 "$at/MacOS/$2"
    cp "packaging/icons/$2.icns" "$at/Resources/icon.icns"
    sed "s|@NAME@|$1|; s|@PROGRAM@|$2|; s|@ID@|$3|; s|@LINKS@|<string>$4</string>|; s|@VERSION@|$version|" packaging/Info.plist > "$at/Info.plist"
}

[ $# -gt 0 ] || set -- linux windows macos
for system in "$@"; do
    case $system in linux | windows | macos) $system ;; *) echo "$system? Only linux, windows and macos are known." >&2; exit 1 ;; esac
done
inside zshell-release python3 packaging/licenses.py > dist/THIRD-PARTY-LICENSES.txt
(cd dist && sha256sum zshell-* > SHA256SUMS)
ls -lh dist
