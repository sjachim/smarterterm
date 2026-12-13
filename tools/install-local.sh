#!/bin/sh
# Install smarterterm for the current user: the programs into ~/.local/bin, a launcher entry and
# the icon into ~/.local/share. Nothing is written outside your home directory and no root is
# needed. `tools/install-local.sh --uninstall` removes exactly what it installed.
#
# Build first:  cargo build --release -p st-app -p stctl -p stex -p stmd -p stspark -p st-session -p stlocal && tools/build-wta.sh --release
set -eu
repo="$(cd "$(dirname "$0")/.." && pwd)"
bin="${XDG_BIN_HOME:-$HOME/.local/bin}"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
programs="smarterterm stctl stex stmd stspark sthost stlocal"
id=dev.smarterterm.Smarterterm

if [ "${1:-}" = "--uninstall" ]; then
    for program in $programs wta; do rm -f "$bin/$program"; done
    rm -f "$share/applications/$id.desktop" "$share/icons/hicolor/scalable/apps/$id.svg"
    echo "removed from $bin and $share"
    exit 0
fi

for program in $programs; do
    [ -x "$repo/target/release/$program" ] || { echo "not built: target/release/$program" >&2; exit 1; }
done
wta="$repo/vendor/intelligent-terminal/tools/wta/target/release/wta"
[ -x "$wta" ] || { echo "not built: the agent helper (tools/build-wta.sh --release)" >&2; exit 1; }

mkdir -p "$bin" "$share/applications" "$share/icons/hicolor/scalable/apps"
for program in $programs; do install -m 755 "$repo/target/release/$program" "$bin/$program"; done
# smarterterm looks for the helper beside itself.
install -m 755 "$wta" "$bin/wta"
install -m 644 "$repo/data/$id.svg" "$share/icons/hicolor/scalable/apps/$id.svg"
sed "s|^Exec=smarterterm|Exec=$bin/smarterterm|" "$repo/data/$id.desktop" > "$share/applications/$id.desktop"
echo "installed into $bin; the launcher entry is $share/applications/$id.desktop"
case ":$PATH:" in *":$bin:"*) ;; *) echo "note: $bin is not on your PATH" ;; esac
