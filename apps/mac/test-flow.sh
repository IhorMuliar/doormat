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
# to its own panel, or commands to its router, never global input; the panel
# never takes key focus and the app is never made active) and after each
# step waits for this script, which checks the server through a second
# store that syncs the same account directly, and through tools/server.py
# (JMAP as alice, or as a correspondent bob@<run>.test made for the run and
# removed after it). The account the app uses points at a small forwarding
# proxy (tools/proxy.py, port 18081), so "the server goes away" is the proxy
# stopping, with Docker untouched. Test mail is imported straight into the
# Inbox (or Junk) over JMAP: the dev server's spam filter puts every SMTP
# delivery from the Docker bridge in Junk, and the core announces inbox mail
# only. Files the app fetches go to a caches folder of the run's own, files
# it saves to a downloads folder of the run's own.
#
# Unsubscribing is checked up to the queued request and its take-back: the
# core sends a one-click request only to an HTTPS host on port 443 with a
# public address, so no local sink can receive it; the junk mail's link
# names a host under .invalid, which never resolves, and the request is
# taken back within the delay, so nothing is ever sent.
#
# Every check prints ok or FAILED; the script exits 1 if any failed. Every
# process started here is stopped at the end.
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
RUN="flow$RANDOM$RANDOM"
proxy_pid=""; app_pid=""; bob=""
start_proxy() { python3 tools/proxy.py 18081 18080 & proxy_pid=$!; sleep 0.5; }
stop_proxy() { [[ -n "$proxy_pid" ]] && kill "$proxy_pid" 2>/dev/null; wait "$proxy_pid" 2>/dev/null || true; proxy_pid=""; }
cleanup() {
    [[ -n "$app_pid" ]] && kill "$app_pid" 2>/dev/null || true
    stop_proxy
    [[ -n "$bob" ]] && python3 tools/server.py account-remove "$RUN" || true
    rm -rf "$FLOW"
}
trap cleanup EXIT

failures=0
# check LABEL ACTUAL WANTED: prints ok or FAILED.
check() {
    if [[ "$2" == "$3" ]]; then echo "   ok: $1"; else echo "   FAILED: $1: got \"$2\", wanted \"$3\""; failures=$((failures + 1)); fi
}
value() { sed -n "s/.* $1=\([^ ]*\).*/\1/p" <<<"$2"; }
# want LINE KEY WANTED: a key=value the app reported.
want() { check "$2" "$(value "$2" "$1")" "$3"; }
subject() { sed -n 's/.* subject=\(.*\) [a-z-]*=.*/\1/p' <<<"$1" | sed 's/ [a-z-]*=.*//'; }

security unlock-keychain -p doormat-dev "$KC"
mkdir -p "$W"
rm -rf "$W"/dev.db* "$W"/verify.db*
start_proxy
cli() { DOORMAT_KEYCHAIN="$KC" "$CLI" "$@"; }
cli --db "$W/dev.db" account add --address alice@doormat.test --url http://127.0.0.1:18081 --keychain-existing >/dev/null
cli --db "$W/dev.db" account domains 1 doormat.test >/dev/null
cli --db "$W/verify.db" account add --address alice@doormat.test --url http://127.0.0.1:18080 --keychain-existing >/dev/null
bob="$(python3 tools/server.py account-add "$RUN")"
server() { cli --db "$W/verify.db" sync >/dev/null 2>&1; cli --db "$W/verify.db" list "$1" -n 1000 2>/dev/null; }
on_server() { if server "$1" | grep -qF -- "$2"; then echo yes; else echo no; fi; }
# find SUBJECT [--as ADDRESS]: the first message with that subject, over JMAP.
find_mail() { python3 tools/server.py find "$@" | head -1; }
# wait_mail SUBJECT ADDRESS: waits up to 60 s for it to be delivered there.
wait_mail() {
    local got=""
    for _ in $(seq 1 60); do
        got="$(find_mail "$1" --as "$2")"
        [[ "$(value found " $got")" == 1 ]] && break
        sleep 1
    done
    echo " $got"
}
has_box() { if [[ ",$(value mailboxes " $1")," == *",$2,"* ]]; then echo yes; else echo no; fi; }
outbox_line() { cli --db "$W/dev.db" outbox 2>/dev/null | grep -F -- "$1" | tail -1; }

DOORMAT_DB="$W/dev.db" DOORMAT_KEYCHAIN="$KC" DOORMAT_SYNC_INTERVAL=10 DOORMAT_FLOW_DIR="$FLOW" \
    DOORMAT_CACHES="$FLOW/caches" "$APP" --fake-notifications --bench=flow >"$LOG" 2>&1 &
app_pid=$!

n=0
pin_subject=""; file_name=""; reply_subject=""; reply_id=""; unsub_url=""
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
        putaway) echo "$line"; want "$line" gone-at-once true; want "$line" list-has-keys true; s="$(subject "$line")"; sleep 3
                check "gone from the server's inbox" "$(on_server inbox "$s")" no ;;
        waiting-new-mail-*) s="Window flow ${step#waiting-new-mail-} $RANDOM"
                python3 tools/smtp.py "$s" --inbox; echo "$line -> sent \"$s\" (imported into the Inbox)"; printf '%s' "$s" >"$FLOW/go-$n"; continue ;;
        new-mail-*) echo "$line"; want "$line" shown true; want "$line" banner true ;;
        banner-putaway*) echo "$line"; want "$line" gone-at-once true; want "$line" app-active false
                s="$(sed -n 's/.* subject=\(.*\) gone-at-once=.*/\1/p' <<<"$line")"; sleep 3
                check "gone from the server's inbox" "$(on_server inbox "$s")" no ;;
        takeback|takeback-banner) echo "$line"; want "$line" back-at-once true
                if [[ "$line" == *list-has-keys=* ]]; then want "$line" list-has-keys true; fi
                s="$(subject "$line")"; sleep 3
                check "back in the server's inbox" "$(on_server inbox "$s")" yes ;;
        rescue) echo "$line"; want "$line" on-mat true; s="$(subject "$line")"; sleep 3
                check "in the server's inbox" "$(on_server inbox "$s")" yes ;;
        rescue-takeback|junk-erase-takeback) echo "$line"; want "$line" in-junk true; s="$(subject "$line")"; sleep 3
                check "in the server's Junk" "$(on_server junk "$s")" yes ;;
        junk-erase) echo "$line"; want "$line" gone true; s="$(subject "$line")"; sleep 3
                check "gone from the server's Junk" "$(on_server junk "$s")" no ;;
        waiting-pin-mail)
                pin_subject="Window flow pin $RANDOM"; word="Quillwort$RANDOM"; file_name="flow-receipt-$RANDOM.bin"
                head -c 48000 /dev/urandom >"$FLOW/$file_name"
                python3 tools/server.py import --subject "$pin_subject" --from "Pen Store <orders@penstore.example>" \
                    --to alice@doormat.test --word "$word" --file "$FLOW/$file_name" >/dev/null
                echo "$line -> imported \"$pin_subject\" with the word $word and the file $file_name"
                printf '%s|%s|%s' "$pin_subject" "$word" "$file_name" >"$FLOW/go-$n"; continue ;;
        pinned) echo "$line"; want "$line" handled true; want "$line" off-mat true; want "$line" on-board true; sleep 3
                got=" $(find_mail "$pin_subject")"
                check "flagged on the server" "$(value flagged "$got")" yes
                check "out of the server's inbox" "$(has_box "$got" inbox)" no ;;
        taken-down) echo "$line"; want "$line" handled true; want "$line" off-board true; sleep 3
                got=" $(find_mail "$pin_subject")"
                check "unflagged on the server" "$(value flagged "$got")" no
                check "still out of the server's inbox" "$(has_box "$got" inbox)" no
                check "put away (Archive) on the server" "$(has_box "$got" archive)" yes ;;
        search) echo "$line"; want "$line" found true; want "$line" marked true; want "$line" file-found true ;;
        file) echo "$line"
                previewed="$(value previewed "$line")"; saved="$(value saved "$line")"
                check "Quick Look's copy has the server's bytes" "$(cmp -s "$FLOW/$file_name" "$previewed" && echo same || echo different)" same
                check "the saved copy has the server's bytes" "$(cmp -s "$FLOW/$file_name" "$saved" && echo same || echo different)" same
                check "the cached copy is in the run's caches folder" "$([[ "$previewed" == "$FLOW/caches/"* || "$previewed" == "/private$FLOW/caches/"* ]] && echo yes || echo no)" yes
                check "the saved copy is quarantined" "$(xattr -p com.apple.quarantine "$saved" >/dev/null 2>&1 && echo yes || echo no)" yes ;;
        waiting-reply-mail)
                reply_subject="Window flow reply $RANDOM"
                reply_id="$(python3 tools/server.py import --subject "$reply_subject" --from "Bob <$bob>" \
                    --to shop@doormat.test --delivered-to shop@doormat.test)"
                echo "$line -> imported \"$reply_subject\" from $bob to shop@doormat.test"
                printf '%s' "$reply_subject" >"$FLOW/go-$n"; continue ;;
        reply) echo "$line"; want "$line" handled true; want "$line" from shop@doormat.test; want "$line" from-arrival true
                want "$line" outcome sent; want "$line" letter-put-away true
                got="$(wait_mail "Re: $reply_subject" "$bob")"
                check "the reply reached $bob" "$(value found "$got")" 1
                check "sent from the address the mail was sent to" "$(value from "$got")" shop@doormat.test
                check "In-Reply-To is the letter's Message-ID" "<$(value in-reply-to "$got")>" "$reply_id"
                check "the letter is out of the server's inbox" "$(on_server inbox "$reply_subject")" no ;;
        waiting-correspondent) echo "$line -> $bob"; printf '%s' "$bob" >"$FLOW/go-$n"; continue ;;
        send-takeback) echo "$line"; want "$line" draft-back true; want "$line" outbox-ended 0
                s="$(sed -n 's/.* subject=\(.*\) sent-toast=.*/\1/p' <<<"$line")"
                check "nothing reached $bob" "$(value found " $(find_mail "$s" --as "$bob")")" 0
                check "no copy in alice's Sent" "$(value found " $(find_mail "$s")")" 0
                check "the outbox says taken back" "$(outbox_line "$s" | grep -c 'taken back, 0 attempt')" 1 ;;
        new-from-alias) echo "$line"; want "$line" outcome sent
                s="$(sed -n 's/.* subject=\(.*\) from=.*/\1/p' <<<"$line")"; from="$(value from "$line")"
                got="$(wait_mail "$s" "$bob")"
                check "it reached $bob" "$(value found "$got")" 1
                check "From is the typed address" "$(value from "$got")" "$from"
                check "the typed address is on the domain" "${from#*@}" doormat.test ;;
        waiting-unsubscribe-mail)
                s="Window flow junk $RANDOM"; unsub_url="https://unsubscribe.shop.invalid/u/$RANDOM$RANDOM"
                python3 tools/server.py import --junk --subject "$s" --from "Shop News <news@shop.invalid>" \
                    --to alice@doormat.test --unsubscribe "$unsub_url" >/dev/null
                echo "$line -> imported \"$s\" into Junk with a one-click link to $unsub_url"
                printf '%s' "$s" >"$FLOW/go-$n"; continue ;;
        unsubscribe) echo "$line"; want "$line" can-unsubscribe true; want "$line" handled true; want "$line" gone-at-once true
                s="$(subject "$line")"
                check "the request is queued in the outbox" "$(outbox_line "$unsub_url" | grep -c 'waiting, 0 attempt')" 1
                sleep 2
                check "erased on the server (Trash)" "$(has_box " $(find_mail "$s")" trash)" yes ;;
        unsubscribe-takeback) echo "$line"; want "$line" in-junk true; s="$(subject "$line")"
                check "the request is taken back" "$(outbox_line "$unsub_url" | grep -c 'taken back, 0 attempt')" 1
                sleep 3
                check "back in the server's Junk" "$(has_box " $(find_mail "$s")" junk)" yes
                sleep 10
                check "past the delay, nothing was sent" "$(outbox_line "$unsub_url" | grep -c 'taken back, 0 attempt')" 1 ;;
        waiting-server-down) echo "$line -> stopping the proxy"; stop_proxy ;;
        server-down) echo "$line -> starting the proxy"; want "$line" caption-shown true; start_proxy ;;
        server-back) echo "$line"; want "$line" recovered true ;;
        *) echo "$line" ;;
    esac
    : >"$FLOW/go-$n"
done
wait "$app_pid" 2>/dev/null || true
app_pid=""
grep -E "^measure reload" "$LOG" | tail -1 | sed 's/^/last: /'
grep -E "^measure arrival-to-request" "$LOG" | sed 's/^/announced: /'
end="$(grep -E "^flow activations" "$LOG" || true)"
echo "$end"
check "the flow ran to its end" "$([[ -n "$end" ]] && echo yes || echo no)" yes
check "the app was never made active" "$(value activations " $end")" 0
if [[ $failures -gt 0 ]]; then echo "test-flow: $failures check(s) FAILED"; exit 1; fi
echo "test-flow: every check passed"
