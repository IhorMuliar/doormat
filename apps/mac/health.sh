#!/bin/sh
# How Doormat has been doing on this Mac: a line a day from the app's own
# records (see Sources/Doormat/HealthLog.swift), then the last errors.
#
#   ./health.sh [DAYS]     the last DAYS days (14)
#
# memory: lowest to highest reading of the day, MB. live: the most memory in
# live objects (memory far above it is fragmentation or graphics). rows: the
# most row views held (more than about 60 means they pile up again). The
# rest is what the day added: CPU seconds, wake-ups, panel shows, sync
# passes and failed ones, push connections opened and lost, errors. A day
# with no line is a day the app did not run or the Mac slept through.
set -eu
dir=${DOORMAT_LOGS:-$HOME/Library/Logs/Doormat}
[ -f "$dir/health.csv" ] || { echo "health.sh: no records in $dir yet" >&2; exit 1; }
awk -F, '
NR == 1 { for (i = 1; i <= NF; i++) col[$i] = i; next }
function v(name) { return $(col[name]) + 0 }
function add(name,   d) {   # since the line before; a launch starts at 0
    d = v(name) - ($2 == "launch" ? 0 : last[name]); last[name] = v(name)
    sum[day, name] += d
}
{
    day = substr($1, 1, 10)
    if (!(day in lo)) { order[++n] = day; lo[day] = 1e9 }
    m = v("memory_mb"); if (m < lo[day]) lo[day] = m; if (m > hi[day]) hi[day] = m
    if (v("live_mb") > live[day]) live[day] = v("live_mb")
    if (v("row_views") > rows[day]) rows[day] = v("row_views")
    db[day] = v("db_mb")
    split("cpu_s wakeups panel_shows passes failed_passes push_connects push_losses errors", names, " ")
    for (i = 1; i <= 8; i++) add(names[i])
}
END {
    printf "%-10s  %11s %5s %5s %6s %7s %6s %7s %7s %5s %5s %7s %6s\n", "day", "memory", "live", "rows", "cpu s", "wakeups", "shows", "passes", "failed", "push", "lost", "errors", "db MB"
    for (k = (n > days ? n - days + 1 : 1); k <= n; k++) {
        d = order[k]
        printf "%-10s  %5.1f-%5.1f %5.1f %5d %6.1f %7d %6d %7d %7d %5d %5d %7d %6.1f\n", d, lo[d], hi[d], live[d], rows[d], sum[d, "cpu_s"], sum[d, "wakeups"], sum[d, "panel_shows"], sum[d, "passes"], sum[d, "failed_passes"], sum[d, "push_connects"], sum[d, "push_losses"], sum[d, "errors"], db[d]
    }
}' days="${1:-14}" "$dir/health.csv"
echo
if [ -s "$dir/errors.log" ]; then echo "last errors (times in UTC; all in $dir/errors.log):"; tail -n 10 "$dir/errors.log"; else echo "no errors recorded"; fi
