#!/bin/bash
# Check that the agent helper reads a custom model provider's API key from the desktop's Secret
# Service, as Windows reads it from Credential Manager: a private GNOME Keyring in a private D-Bus
# session (its own home, runtime directory and password, nothing of your desktop session), a key
# stored in it with secret-tool, and the helper's test that reads it back.
#
# usage: tools/secret-service-check.sh
# needs: gnome-keyring-daemon, secret-tool (libsecret-tools), dbus-run-session; the helper's
#        sources in vendor/intelligent-terminal/tools/wta (its test binary is built here).
set -u
repo="$(cd "$(dirname "$0")/.." && pwd)"
wta="$repo/vendor/intelligent-terminal/tools/wta"
for tool in gnome-keyring-daemon secret-tool dbus-run-session; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 2; }
done
secret_tool=$(command -v secret-tool)
# The helper's test binary, built with your toolchain before anything private starts.
test_bin=$(cd "$wta" && cargo test --no-run --message-format=json 2>/dev/null \
    | /usr/bin/python3 -I -c "import sys,json
for line in sys.stdin:
    m = json.loads(line)
    if m.get('reason') == 'compiler-artifact' and m.get('profile', {}).get('test') and m.get('executable') and m['target']['name'] == 'wta':
        print(m['executable'])" | tail -1)
[ -x "$test_bin" ] || { echo "the helper's tests did not build (cd $wta && cargo test --no-run)" >&2; exit 2; }

work=$(mktemp -d /tmp/st-secrets.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/services" "$work/run" "$work/home"
chmod 700 "$work/run"
# The standard session bus configuration, with an empty service directory and nothing included:
# nothing is started on demand, the keyring below is the only service.
sed -e "s|<standard_session_servicedirs */>|<servicedir>$work/services</servicedir>|" \
    -e '/<includedir>/d' -e '/<include ignore_missing/d' /usr/share/dbus-1/session.conf > "$work/session.conf"

cat > "$work/inner.sh" <<'INNER'
work=$1; secret_tool=$2; test_bin=$3
printf 'private-test-password' | gnome-keyring-daemon --unlock --components=secrets --foreground > "$work/keyring.log" 2>&1 &
keyring=$!
for _ in $(seq 20); do gdbus call --session -d org.freedesktop.DBus -o /org/freedesktop/DBus -m org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets 2>/dev/null | grep -q true && break; sleep 0.25; done
printf 'sk-test-not-a-real-key' | "$secret_tool" store --label='smarterterm check' service IntelligentTerminal.LocalModelProvider account check-credential
WTA_SECRET_SERVICE_TEST=check-credential "$test_bin" --ignored --exact custom_model_provider::api_key_is_read_from_the_secret_service 2>&1 | grep -E '^test |test result'
status=${PIPESTATUS[0]}
kill $keyring 2>/dev/null; wait 2>/dev/null
[ "$status" = 0 ] || { echo "--- keyring.log"; tail -5 "$work/keyring.log"; }
exit "$status"
INNER

env -i PATH="/usr/bin:/bin" HOME="$work/home" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/home/.config" \
    XDG_DATA_HOME="$work/home/.local/share" XDG_CACHE_HOME="$work/home/.cache" LANG=C.UTF-8 \
    dbus-run-session --config-file="$work/session.conf" -- bash "$work/inner.sh" "$work" "$secret_tool" "$test_bin"
