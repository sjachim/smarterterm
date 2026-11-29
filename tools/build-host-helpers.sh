#!/bin/sh
# Build the session helper (`sthost`) for hosts of another kind than this machine, into
# target/host-helpers/sthost-linux-MACHINE, where MACHINE is what `uname -m` says there.
# smarterterm copies the one that fits when "Install It" is pressed for a host
# (`hostSessions`, "Attach to kept sessions on this host"); tools/build-deb.sh packs what is there.
#
# The helpers are static (musl), so they need no C library on the host and no cross
# compiler here: Rust's own linker links them. A target is built if rustup has it:
#
#     rustup target add aarch64-unknown-linux-musl     # 64-bit ARM (Raspberry Pi 3 and later, 64-bit OS)
#     rustup target add x86_64-unknown-linux-musl      # x86-64 hosts with a C library older than this machine's
#     rustup target add armv7-unknown-linux-musleabihf # 32-bit ARM (ARMv7)
#
# Usage: tools/build-host-helpers.sh [TARGET...]    (default: every such target installed)
set -eu
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

# What `uname -m` says on a machine a target's programs run on.
machine_of() {
    case "$1" in
        aarch64-*) echo aarch64 ;;
        x86_64-*) echo x86_64 ;;
        armv7-*) echo armv7l ;;
        arm-*) echo armv6l ;;
        riscv64gc-*) echo riscv64 ;;
        *) return 1 ;;
    esac
}

if [ $# -gt 0 ]; then
    targets="$*"
else
    targets=$(rustup target list --installed | grep -- '-unknown-linux-musl' || true)
fi
[ -n "$targets" ] || { echo "no musl target is installed; see the top of $0" >&2; exit 1; }

out="$repo/target/host-helpers"
mkdir -p "$out"
for target in $targets; do
    machine=$(machine_of "$target") || { echo "$target: not a kind of host this script knows" >&2; exit 1; }
    # CARGO_TARGET_<TRIPLE>_LINKER, with the triple in capitals and underscores.
    variable="CARGO_TARGET_$(echo "$target" | tr 'a-z-' 'A-Z_')_LINKER"
    env "$variable=rust-lld" CARGO_PROFILE_RELEASE_STRIP=symbols \
        cargo build --release -p st-session --bin sthost --target "$target"
    install -m 755 "$repo/target/$target/release/sthost" "$out/sthost-linux-$machine"
    echo "built target/host-helpers/sthost-linux-$machine"
done
