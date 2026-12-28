---
type: Decision
title: The app keeps its own health record, a line an hour and every sync failure, in ~/Library/Logs/Doormat
description: The Mac app appends a line of numbers (memory, live objects, CPU, wake-ups, row views held, panel shows, sync passes, push connections, errors, database size) to ~/Library/Logs/Doormat/health.csv at launch, about hourly through NSBackgroundActivityScheduler and at quit, keeping 90 days, and points standard error at errors.log there, because for an app launched by the system it is /dev/null; apps/mac/health.sh prints a line a day and the last errors, and what macOS itself records (powerlog, jetsam reports) covers only about a week.
tags: [mac, health, memory, logging, diagnostics, measurement, decision]
status: stable
generated: { by: claude-code/opus-5.5, at: "2026-12-28T07:50:00+02:00" }
sources:
  - id: code
    resource: apps/mac/Sources/Doormat/HealthLog.swift, apps/mac/health.sh, crates/doormat-core/src/health.rs
    title: The health line, its reader, and the core's counters and error log
  - id: tests
    resource: apps/mac/Tests/DoormatTests/HealthTests.swift
    title: The line's fields, the 90 days, and the row views reused by the list and the results
  - id: investigation
    resource: "Investigation of the installed build of 2026-12-12 on the owner's Mac, 2026-12-28, after 15 days without a restart: footprint, heap and leaks on the live process, macOS's powerlog and unified log, lsof, and the same code in a test process brought to the same state"
---

# The app keeps its own health record

| What | Where |
|---|---|
| A line at launch, about hourly while the Mac is awake, and at quit; counts are since launch; 90 days kept | `~/Library/Logs/Doormat/health.csv`[^code] |
| Every sync, push and store failure with its full reason, UTC time, no addresses; past 512 KB the file becomes `errors.old.log` | `~/Library/Logs/Doormat/errors.log`[^code] |
| A line a day and the last errors | `apps/mac/health.sh [DAYS]` |

Only the owner's build writes there; a test build does with
`DOORMAT_LOGS=folder` (and `DOORMAT_HEALTH_INTERVAL=seconds`).[^code]

## Why

- **Failures were lost.** The core reports reasons on standard error. The
  unified log does not collect it: for an app started by the Finder or as
  a login item it is `/dev/null`, and 67 KB had gone there in 15
  days.[^investigation] Standard error is redirected only when it is
  `/dev/null`, so a terminal or a script still gets it.
- **macOS's own history is short.** Without a password,
  `/private/var/db/powerlog/Library/BatteryLife` (copy it, then read
  `PLCoalitionAgent_EventPoint_CoalitionMemory` and
  `PLProcessNetworkAgent_EventInterval_UsageDiff`) has memory and network
  for about 7 days, and the unified log less in full. CPU is there only
  for busy moments.[^investigation]
- **Hourly, by the system's scheduler.** Memory moves in steps when the
  panel is used, which a daily figure hides. A background activity is run
  with other work, so the app still has no timer of its own.

## Reading memory

- A fresh start on the owner's store, with 500 rows listed, is 26 MB, with
  11 MB in live objects.[^investigation]
- `row_views` far above what fits the panel means a table delegate makes
  row views instead of reusing them (see
  [the Mac window](/decisions/mac-window.md)).
- macOS leaves a `CAContext` of the menu-bar item in the process each time
  it rebuilds that item (725 rebuilds, 729 contexts in 15 days); they are
  small and not Doormat's to free.[^investigation]
- `memory_mb` well above `live_mb` is fragmentation, graphics and the
  system's own pages.

[^code]: The health line, its reader, and the core's counters and error log
[^investigation]: Investigation of the installed build of 2026-12-12, 2026-12-28
