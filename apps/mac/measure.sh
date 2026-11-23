#!/bin/sh
# Measures the built Doormat.app on the fake core and prints the numbers.
# Build first: ./build-app.sh
#
#   ./measure.sh               launch, memory, idle CPU, speed (14 and 400 rows), bundle size
#   ./measure.sh --with-focus  also the hotkey burst in which the panel takes key
#                              focus (20 shows, ~5 s) and the ⌘C check; it takes
#                              the keyboard from the front app while it runs
#
# Every run registers ⌃⌥⇧⌘F19 instead of the owner's hotkey, shows the panel
# without taking key focus (except --with-focus), and is killed if it outlives
# its time limit, so no copy is left in the menu bar.
set -eu
cd "$(dirname "$0")"
bin=build/Doormat.app/Contents/MacOS/Doormat
[ -x "$bin" ] || { echo "build/Doormat.app missing: run ./build-app.sh" >&2; exit 1; }
log=$(mktemp -t doormat-measure)
trap 'rm -f "$log"' EXIT

# run SECONDS ARGS... : runs the app with a time limit, output into $log.
run() {
    limit=$1; shift
    "$bin" "$@" >"$log" 2>&1 &
    pid=$!
    i=0
    while kill -0 "$pid" 2>/dev/null && [ "$i" -lt "$limit" ]; do sleep 1; i=$((i + 1)); done
    if kill -0 "$pid" 2>/dev/null; then kill "$pid"; echo "  (stopped after ${limit}s)"; fi
    wait "$pid" 2>/dev/null || true
}

echo "== launch to ready, 10 launches (the first after a build is slower: the system scans the new binary)"
for _ in 1 2 3 4 5 6 7 8 9 10; do
    run 15 --bench=launch
    grep '^measure launch' "$log" | sed 's/^measure launch /  /'
done

echo "== memory, then idle CPU while hidden"
"$bin" --bench=memory >"$log" 2>&1 &
pid=$!
i=0
until grep -q '^bench idle' "$log" || [ "$i" -ge 30 ]; do sleep 1; i=$((i + 1)); done
grep '^bench memory' "$log" | sed 's/^bench memory /  /'
echo "  resident (ps): $(ps -o rss= -p "$pid" | tr -d ' ') KB"
cpu0=$(ps -o time= -p "$pid" | tr -d ' ')
top -l 2 -s 30 -pid "$pid" -stats pid,cpu,idlew | grep -E "^ *$pid " | tr -d '+' \
    | awk 'NR == 1 {w = $3} NR == 2 {print "  over 30 s hidden: cpu " $2 "%, idle wakeups " $3 - w " (" ($3 - w) / 30 "/s)"}'
echo "  cumulative CPU time: $cpu0 before, $(ps -o time= -p "$pid" | tr -d ' ') after"
kill "$pid"; wait "$pid" 2>/dev/null || true

for rows in 14 400; do
    echo "== speed, $rows rows (panel shown without key focus); milliseconds from the input event"
    DOORMAT_FAKE_ROWS=$rows run 120 --bench=speed
    grep -E '^bench (hotkey|putaway|takeback|move|open|display)' "$log" | sed 's/^bench /  /'
done

if [ "${1:-}" = "--with-focus" ]; then
    echo "== hotkey with key focus, 20 shows (takes the keyboard for ~5 s)"
    run 60 --bench=show-key
    grep -E '^bench (hotkey|focus|copy)' "$log" | sed 's/^bench /  /'
fi

echo "== size"
echo "  bundle $(du -sh build/Doormat.app | cut -f1), executable $(du -h "$bin" | cut -f1)"
pgrep -x Doormat >/dev/null && echo "WARNING: a Doormat process is still running" || true
