#!/usr/bin/env bash
# Measures the test build and prints the numbers. Build first: ./build-app.sh --test
#
#   ./measure.sh                 on the fake core: launch, memory, idle CPU,
#                                speed (14 and 400 rows), search per keystroke,
#                                the board shown, the composer opened, bundle size
#   ./measure.sh --store PATH    on the real core, on a copy of the store at
#                                PATH (a fresh copy per run, deleted after);
#                                needs DOORMAT_KEYCHAIN (a keychain file, never
#                                the login keychain). Make the store's account
#                                inert first (a closed port), so nothing it
#                                queues reaches a server
#   ./measure.sh --with-focus    also the hotkey burst in which the panel takes
#                                key focus (20 shows, ~5 s) and the ⌘C check
#                                (fake core); it takes the keyboard meanwhile
#
#   ./measure.sh --notify        also new mail to the notification request, a
#                                banner button handled in the background, a
#                                banner click to the single letter (fake core)
#
# Every run is the test build (bundle local.doormat.test) with
# --fake-notifications: the in-memory notification centre and login item, so
# nothing is asked, posted or registered with the system. Every run
# registers ⌃⌥⇧⌘F19 instead of the owner's hotkey, shows the panel
# without taking key focus (except --with-focus), keeps only the app's
# "bench"/"measure" lines (no mail data, sync errors with addresses
# redacted), and is stopped if it outlives its time limit. Only the process
# this script started is ever signalled (by its PID): the owner may be
# running their own Doormat meanwhile.
set -eu
cd "$(dirname "$0")"
bin=build/DoormatTest.app/Contents/MacOS/Doormat
[ -x "$bin" ] || { echo "build/DoormatTest.app missing: run ./build-app.sh --test" >&2; exit 1; }

store=""; focus=0; notify=0
while [ $# -gt 0 ]; do
    case "$1" in
        --store) store="$2"; shift 2 ;;
        --with-focus) focus=1; shift ;;
        --notify) notify=1; shift ;;
        *) echo "measure.sh: unknown argument $1" >&2; exit 2 ;;
    esac
done
if [ -n "$store" ]; then
    [ -f "$store" ] || { echo "measure.sh: no store at $store" >&2; exit 1; }
    [ -n "${DOORMAT_KEYCHAIN:-}" ] || { echo "measure.sh: set DOORMAT_KEYCHAIN to a keychain file (never the login keychain)" >&2; exit 1; }
    core="real core, copy of $(basename "$store")"
else
    core="fake core"
fi

log=$(mktemp -t doormat-measure)
started=()   # PIDs of the apps this script started
work=""
cleanup() {
    for p in ${started[@]+"${started[@]}"}; do kill -0 "$p" 2>/dev/null && kill "$p"; done
    rm -f "$log"
    [ -n "$work" ] && rm -f "$work" "$work-wal" "$work-shm" "$work.sync-lock"
    true
}
trap cleanup EXIT

# fresh: a new copy of the store for the next run (real core only).
fresh() {
    [ -n "$store" ] || return 0
    [ -n "$work" ] && rm -f "$work" "$work-wal" "$work-shm" "$work.sync-lock"
    work="$(dirname "$store")/measure-$$.db"
    sqlite3 "$store" ".backup '$work'"
}

# start ARGS... : starts the app in the background, its PID in $pid and its
# kept lines in $log (the filter reads through a process substitution, so $!
# is the app itself).
start() {
    if [ -n "$store" ]; then
        DOORMAT_DB="$work" "$bin" --fake-notifications "$@" > >(grep --line-buffered -E '^(bench|measure)' >"$log") 2>&1 &
    else
        "$bin" --fake-core --fake-notifications "$@" > >(grep --line-buffered -E '^(bench|measure)' >"$log") 2>&1 &
    fi
    pid=$!
    started+=("$pid")
}

# run SECONDS ARGS... : runs the app to its end with a time limit.
run() {
    limit=$1; shift
    start "$@"
    i=0
    while [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && [ "$i" -lt "$limit" ]; do sleep 1; i=$((i + 1)); done
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then kill "$pid"; echo "  (stopped after ${limit}s)"; fi
    wait "$pid" 2>/dev/null || true
}

echo "measuring on the $core"
echo "== launch to ready, 10 launches (the first after a build is slower: the system scans the new binary)"
for _ in 1 2 3 4 5 6 7 8 9 10; do
    fresh
    run 20 --bench=launch
    grep '^measure launch' "$log" | sed 's/^measure launch /  /'
done

echo "== memory, then idle CPU while hidden (the sync loop running)"
fresh
start --bench=memory
i=0
until grep -q '^bench idle' "$log" || [ "$i" -ge 40 ]; do sleep 1; i=$((i + 1)); done
grep '^bench memory' "$log" | sed 's/^bench memory /  /'
echo "  resident (ps): $(ps -o rss= -p "$pid" | tr -d ' ') KB"
cpu0=$(ps -o time= -p "$pid" | tr -d ' ')
top -l 2 -s 30 -pid "$pid" -stats pid,cpu,idlew | grep -E "^ *$pid " | tr -d '+' \
    | awk 'NR == 1 {w = $3} NR == 2 {print "  over 30 s hidden: cpu " $2 "%, idle wakeups " $3 - w " (" ($3 - w) / 30 "/s)"}'
echo "  cumulative CPU time: $cpu0 before, $(ps -o time= -p "$pid" | tr -d ' ') after"
kill "$pid"; wait "$pid" 2>/dev/null || true

if [ -n "$store" ]; then
    echo "== speed (panel shown without key focus); milliseconds from the input event"
    fresh
    run 180 --bench=speed
    grep -E '^bench (hotkey|putaway|takeback|move|open|display|rows)' "$log" | sed 's/^bench /  /'
else
    for rows in 14 400; do
        echo "== speed, $rows rows (panel shown without key focus); milliseconds from the input event"
        DOORMAT_FAKE_ROWS=$rows run 120 --bench=speed
        grep -E '^bench (hotkey|putaway|takeback|move|open|display)' "$log" | sed 's/^bench /  /'
    done
fi

echo "== search per keystroke, the board shown, the composer opened (panel shown without key focus); milliseconds"
echo "   (core: the adapter's search on a thread of its own; main-thread cpu: the keystroke's pass plus the answer's)"
fresh
if [ -n "$store" ]; then
    run 300 --bench=parts
else
    DOORMAT_FAKE_ROWS=400 run 180 --bench=parts
fi
grep -E '^bench (search|board|composer|parts)' "$log" | sed 's/^bench /  /'

if [ "$notify" = 1 ]; then
    echo "== notifications (fake core, in-memory centre); milliseconds"
    saved="$store"; store=""
    run 120 --bench=notify
    grep -E '^bench (arrival|banner|withdraw)' "$log" | sed 's/^bench /  /'
    store="$saved"
fi

if [ "$focus" = 1 ]; then
    echo "== hotkey with key focus, 20 shows (takes the keyboard for ~5 s; fake core)"
    store=""
    run 60 --bench=show-key
    grep -E '^bench (hotkey|focus|copy)' "$log" | sed 's/^bench /  /'
fi

echo "== size"
echo "  bundle $(du -sh build/DoormatTest.app | cut -f1), executable $(du -h "$bin" | cut -f1)"
for p in ${started[@]+"${started[@]}"}; do
    kill -0 "$p" 2>/dev/null && { echo "WARNING: process $p started here is still running; stopping it"; kill "$p"; }
done
true
