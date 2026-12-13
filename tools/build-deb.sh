#!/bin/sh
# Build a Debian package of smarterterm from the release binaries: target/deb/smarterterm_VERSION_ARCH.deb.
# Only builds the file; installing it (`sudo apt install ./target/deb/smarterterm_*.deb`) is up to you.
#
# Build first:  cargo build --release -p st-app -p stctl -p stex -p stmd -p stspark -p st-session -p stlocal && tools/build-wta.sh --release
# and, for the session helper to fit hosts of other kinds as well, tools/build-host-helpers.sh
# (what it has left in target/host-helpers is packed; without it the package is built all the same).
#
# Layout: the commands in /usr/bin (smarterterm, stctl, stex, stmd, stspark, sthost, stlocal); the agent helper,
# not a command of its own, in /usr/libexec/smarterterm/wta, where smarterterm looks for it; the
# session helpers for hosts of other kinds in /usr/libexec/smarterterm/hosts; the
# launcher entry and icon under /usr/share; the licence and notices in /usr/share/doc/smarterterm,
# with every Rust crate built into the programs and its licence text (tools/crate-licences.py).
set -eu
umask 022
repo="$(cd "$(dirname "$0")/.." && pwd)"
programs="smarterterm stctl stex stmd stspark sthost stlocal"
id=dev.smarterterm.Smarterterm
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)
arch=$(dpkg --print-architecture)
# Who answers for the package. Set DEB_MAINTAINER to "Name <address>" for a package that leaves
# this machine; the default is a placeholder.
maintainer="${DEB_MAINTAINER:-smarterterm developers <noreply@smarterterm.invalid>}"

for program in $programs; do
    [ -x "$repo/target/release/$program" ] || { echo "not built: target/release/$program" >&2; exit 1; }
done
wta="$repo/vendor/intelligent-terminal/tools/wta/target/release/wta"
[ -x "$wta" ] || { echo "not built: the agent helper (tools/build-wta.sh --release)" >&2; exit 1; }

name="smarterterm_${version}_${arch}"
stage="$repo/target/deb/$name"
rm -rf "$stage"
mkdir -p "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/libexec/smarterterm" "$stage/usr/share/applications" \
    "$stage/usr/share/icons/hicolor/scalable/apps" "$stage/usr/share/doc/smarterterm"

for program in $programs; do
    install -m 755 -s "$repo/target/release/$program" "$stage/usr/bin/$program"
done
install -m 755 -s "$wta" "$stage/usr/libexec/smarterterm/wta"
# Built stripped, and not for this machine: its `strip` may not know them.
hosts=""
for helper in "$repo"/target/host-helpers/sthost-linux-*; do
    [ -f "$helper" ] || continue
    mkdir -p "$stage/usr/libexec/smarterterm/hosts"
    install -m 755 "$helper" "$stage/usr/libexec/smarterterm/hosts/"
    hosts="$hosts ${helper##*/sthost-linux-}"
done
install -m 644 "$repo/data/$id.desktop" "$stage/usr/share/applications/$id.desktop"
install -m 644 "$repo/data/$id.svg" "$stage/usr/share/icons/hicolor/scalable/apps/$id.svg"

doc="$stage/usr/share/doc/smarterterm"
{
    echo "smarterterm is MIT-licensed:"
    echo
    cat "$repo/LICENSE"
    echo
    echo "-----"
    echo
    cat "$repo/NOTICE.md"
    echo
    echo "-----"
    echo
    echo "The KaTeX fonts built into stex and the formula renderer (SIL Open Font License 1.1):"
    echo
    cat "$repo/crates/st-rich/KATEX-FONTS-LICENSE.txt"
    echo
    echo "-----"
    echo
    echo "tmux's layout checksum, rewritten in Rust (ISC):"
    echo
    cat "$repo/crates/st-tmux/TMUX-LICENSE.txt"
    echo
    echo "-----"
    echo
    echo "The agent helper (/usr/libexec/smarterterm/wta) is Microsoft's, modified for Linux:"
    echo
    cat "$repo/vendor/intelligent-terminal/LICENSE"
    echo
    echo "-----"
    echo
    echo "The Rust crates built into these programs, each with its licence, are listed in"
    echo "/usr/share/doc/smarterterm/crate-licences.txt.gz."
} > "$doc/copyright"
chmod 644 "$doc/copyright"
# In two steps: a pipe would hide the script's failure from `set -e`.
python3 -I "$repo/tools/crate-licences.py" > "$doc/crate-licences.txt"
gzip -9n "$doc/crate-licences.txt"
chmod 644 "$doc/crate-licences.txt.gz"

size=$(du -sk "$stage/usr" | cut -f1)
cat > "$stage/DEBIAN/control" <<EOF
Package: smarterterm
Version: $version
Architecture: $arch
Maintainer: $maintainer
Installed-Size: $size
Depends: libc6, libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5)
Recommends: tmux
Suggests: screen, nodejs
Section: x11
Priority: optional
Description: terminal emulator with an AI agent pane
 A GTK 4 terminal for Ubuntu modelled on Microsoft's Intelligent Terminal: tabs and split
 panes, Windows-Terminal-style settings, inline images, tmux sessions as native tabs, and
 an agent pane that talks to Claude, Codex, Gemini, Grok or a model on this machine
 (through Ollama) over the Agent Client Protocol.
EOF

dpkg-deb --root-owner-group --build "$stage" "$repo/target/deb/$name.deb" >/dev/null
echo "built target/deb/$name.deb (session helpers for hosts:${hosts:- none but this machine's kind})"
