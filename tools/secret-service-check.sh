#!/bin/bash
# Check the API key of an endpoint of one's own on its way through the desktop's Secret Service, as
# Windows keeps it in Credential Manager: a private GNOME Keyring in a private D-Bus session (its
# own home, runtime directory and password, nothing of your desktop session); smarterterm stores a
# key in it (what the settings window does), the agent helper reads it back, and so does
# libsecret's secret-tool when it is there.
#
# usage: tools/secret-service-check.sh
# needs: gnome-keyring-daemon, dbus-run-session, gdbus; secret-tool (libsecret-tools) for the last
#        step only. The test binaries of smarterterm and the helper are built here.
set -u
repo="$(cd "$(dirname "$0")/.." && pwd)"
wta="$repo/vendor/intelligent-terminal/tools/wta"
for tool in gnome-keyring-daemon dbus-run-session gdbus; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 2; }
done
secret_tool=$(command -v secret-tool || true)
# smarterterm's test binary, which stores the key.
app_bin=$(cd "$repo" && cargo test -p st-app --no-run --message-format=json 2>/dev/null \
    | /usr/bin/python3 -I -c "import sys,json
for line in sys.stdin:
    m = json.loads(line)
    if m.get('reason') == 'compiler-artifact' and m.get('profile', {}).get('test') and m.get('executable') and m['target']['name'] == 'smarterterm':
        print(m['executable'])" | tail -1)
[ -x "$app_bin" ] || { echo "smarterterm's tests did not build (cargo test -p st-app --no-run)" >&2; exit 2; }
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
work=$1; secret_tool=$2; test_bin=$3; app_bin=$4
printf 'private-test-password' | gnome-keyring-daemon --unlock --components=secrets --foreground > "$work/keyring.log" 2>&1 &
keyring=$!
for _ in $(seq 20); do gdbus call --session -d org.freedesktop.DBus -o /org/freedesktop/DBus -m org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets 2>/dev/null | grep -q true && break; sleep 0.25; done
status=0
ST_SECRET_SERVICE_TEST=check-credential "$app_bin" --ignored --exact secrets::tests::a_key_is_stored_in_the_keyring 2>&1 | grep -E '^test |test result|panicked|Err'
[ "${PIPESTATUS[0]}" = 0 ] || status=1
WTA_SECRET_SERVICE_TEST=check-credential "$test_bin" --ignored --exact custom_model_provider::api_key_is_read_from_the_secret_service 2>&1 | grep -E '^test |test result|panicked|Err'
[ "${PIPESTATUS[0]}" = 0 ] || status=1
if [ -n "$secret_tool" ]; then
    if [ "$("$secret_tool" lookup service IntelligentTerminal.LocalModelProvider account check-credential)" = sk-test-not-a-real-key ]; then
        echo "ok    libsecret's secret-tool finds the same key"
    else
        echo "FAIL  libsecret's secret-tool does not find the key"; status=1
    fi
fi
kill $keyring 2>/dev/null; wait 2>/dev/null
[ "$status" = 0 ] || { echo "--- keyring.log"; tail -5 "$work/keyring.log"; }
exit "$status"
INNER

env -i PATH="/usr/bin:/bin" HOME="$work/home" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/home/.config" \
    XDG_DATA_HOME="$work/home/.local/share" XDG_CACHE_HOME="$work/home/.cache" LANG=C.UTF-8 \
    dbus-run-session --config-file="$work/session.conf" -- bash "$work/inner.sh" "$work" "$secret_tool" "$test_bin" "$app_bin"
