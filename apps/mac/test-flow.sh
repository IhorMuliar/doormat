#!/usr/bin/env bash
# Checks the window against the real core and the local Stalwart, end to end,
# without the owner's mail: a store under local/window/ with the dev account
# (alice@doormat.test) and the development keychain made by
# `./build-core.sh --check`.
#
#   ./test-flow.sh        (build first: ./build-app.sh --test; Stalwart: dev/stalwart/up.sh)
#
# The app is the test build (build/DoormatTest.app, bundle local.doormat.test)
# with --fake-notifications: banners go to the in-memory centre, which the
# app's flow reads and answers itself (a button press), so nothing is asked
# or shown on screen. It runs `--bench=flow`: it acts by itself (keys handed
# to its own panel, never global input; the panel never takes key focus) and
# after each step waits for this script, which checks the server through a
# second store that syncs the same account directly. The account the app
# uses points at a small forwarding proxy (tools/proxy.py, port 18081), so
# "the server goes away" is the proxy stopping, with Docker untouched. Test
# mail is imported straight into the Inbox over JMAP (tools/smtp.py --inbox):
# the dev server's spam filter puts every SMTP delivery from the Docker
# bridge in Junk, and the core announces inbox mail only. Every process started here is stopped at the end.
set -euo pipefail
cd "$(dirname "$0")"
ROOT="$(cd ../.. && pwd)"
W="$ROOT/local/window"
KC="$ROOT/local/ffi/dev.keychain-db"
CLI="$ROOT/target/core/release/doormat"
APP="build/DoormatTest.app/Contents/MacOS/Doormat"
[[ -x "$APP" ]] || { echo "build/DoormatTest.app missing: run ./build-app.sh --test" >&2; exit 1; }
[[ -x "$CLI" ]] || { echo "the doormat CLI is missing: run ./build-core.sh --check" >&2; exit 1; }
[[ -f "$KC" ]] || { echo "the development keychain is missing: run ./build-core.sh --check" >&2; exit 1; }
curl -s -o /dev/null --max-time 2 http://127.0.0.1:18080 || { echo "Stalwart is not up: dev/stalwart/up.sh" >&2; exit 1; }

FLOW="$(mktemp -d -t doormat-flow)"
LOG="$FLOW/app.log"
proxy_pid=""; app_pid=""
start_proxy() { python3 tools/proxy.py 18081 18080 & proxy_pid=$!; sleep 0.5; }
stop_proxy() { [[ -n "$proxy_pid" ]] && kill "$proxy_pid" 2>/dev/null; wait "$proxy_pid" 2>/dev/null || true; proxy_pid=""; }
cleanup() {
    [[ -n "$app_pid" ]] && kill "$app_pid" 2>/dev/null || true
    stop_proxy
    rm -rf "$FLOW"
}
trap cleanup EXIT

security unlock-keychain -p doormat-dev "$KC"
mkdir -p "$W"
rm -f "$W"/dev.db* "$W"/verify.db*
start_proxy
cli() { DOORMAT_KEYCHAIN="$KC" "$CLI" "$@"; }
cli --db "$W/dev.db" account add --address alice@doormat.test --url http://127.0.0.1:18081 --keychain-existing >/dev/null
cli --db "$W/verify.db" account add --address alice@doormat.test --url http://127.0.0.1:18080 --keychain-existing >/dev/null
server() { cli --db "$W/verify.db" sync >/dev/null 2>&1; cli --db "$W/verify.db" list "$1" -n 1000 2>/dev/null; }
on_server() { if server "$1" | grep -qF -- "$2"; then echo yes; else echo no; fi; }

DOORMAT_DB="$W/dev.db" DOORMAT_KEYCHAIN="$KC" DOORMAT_SYNC_INTERVAL=10 DOORMAT_FLOW_DIR="$FLOW" \
    "$APP" --fake-notifications --bench=flow >"$LOG" 2>&1 &
app_pid=$!

value() { sed -n "s/.* $1=\([^ ]*\).*/\1/p" <<<"$2"; }
subject() { sed -n 's/.* subject=\(.*\) [a-z-]*=.*/\1/p' <<<"$1" | sed 's/ [a-z-]*=.*//'; }
n=0
while true; do
    n=$((n + 1))
    line=""
    for _ in $(seq 1 1800); do
        line="$(grep -m1 "^flow $n " "$LOG" || true)"
        [[ -n "$line" ]] && break
        grep -q "^flow failed" "$LOG" && { grep "^flow failed" "$LOG"; exit 1; }
        kill -0 "$app_pid" 2>/dev/null || break
        sleep 0.1
    done
    [[ -z "$line" ]] && break
    step="$(cut -d' ' -f3 <<<"$line")"
    case "$step" in
        synced) echo "$line" | sed 's/ subjects=.*//'
                echo "   server inbox: $(server inbox | grep -c '^ *[0-9]') rows listed by the CLI" ;;
        putaway) echo "$line"; s="$(subject "$line")"; sleep 3
                echo "   server: still in inbox? $(on_server inbox "$s")" ;;
        waiting-new-mail-*) s="Window flow ${step#waiting-new-mail-} $RANDOM"
                python3 tools/smtp.py "$s" --inbox; echo "$line -> sent \"$s\" (imported into the Inbox)"; printf '%s' "$s" >"$FLOW/go-$n"; continue ;;
        new-mail-*) echo "$line" ;;
        banner-putaway*) echo "$line"; s="$(sed -n 's/.* subject=\(.*\) gone-at-once=.*/\1/p' <<<"$line")"; sleep 3
                echo "   server: still in inbox? $(on_server inbox "$s")" ;;
        takeback|takeback-banner) echo "$line"; s="$(subject "$line")"; sleep 3
                echo "   server: back in inbox? $(on_server inbox "$s")" ;;
        rescue) echo "$line"; s="$(subject "$line")"; sleep 3
                echo "   server: in inbox? $(on_server inbox "$s")" ;;
        rescue-takeback|junk-erase-takeback) echo "$line"; s="$(subject "$line")"; sleep 3
                echo "   server: in junk? $(on_server junk "$s")" ;;
        junk-erase) echo "$line"; s="$(subject "$line")"; sleep 3
                echo "   server: still in junk? $(on_server junk "$s")" ;;
        waiting-server-down) echo "$line -> stopping the proxy"; stop_proxy ;;
        server-down) echo "$line -> starting the proxy"; start_proxy ;;
        *) echo "$line" ;;
    esac
    : >"$FLOW/go-$n"
done
wait "$app_pid" 2>/dev/null || true
app_pid=""
grep -E "^measure reload" "$LOG" | tail -1 | sed 's/^/last: /'
grep -E "^measure arrival-to-request" "$LOG" | sed 's/^/announced: /'
