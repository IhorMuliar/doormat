---
type: Finding
title: Reading and writing Keychain passwords safely through /usr/bin/security
description: Passing a password through `security -i` on stdin as hex (`-X`) keeps it out of every argument list and needs no quoting; `find-generic-password -w` is ambiguous because it prints some passwords raw and others as hex, while `-g` marks hex output with `0x`; a missing item exits with status 44.
tags: [keychain, macos, secrets, security-cli]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T13:30:00+02:00" }
stale_after: "2027-11-23T00:00:00Z"
sources:
  - id: observed
    resource: "Observed on macOS with Darwin 25.6 on 2026-11-23, on a throwaway keychain file created with `security create-keychain`"
  - id: man
    resource: "man security (add-generic-password, find-generic-password, interactive mode -i)"
  - id: code
    resource: crates/doormat-core/src/secrets.rs
    title: KeychainSecrets and its round-trip test
---

# Reading and writing Keychain passwords safely through /usr/bin/security

Doormat keeps account passwords in the Keychain by running
`/usr/bin/security`, because an unsigned app that is rebuilt all the time
would otherwise be asked for Keychain access after every build. How the tool
behaves decides how to do that without leaking or garbling a password.[^code]

- **Writing without the argument list.** `security -i` reads commands from
  standard input. `add-generic-password -U -a "<account>" -s "<service>"
  -X "<hex>"` there stores the password given as hex, so the password never
  appears in `ps` output and no quoting rule applies to it. The exit status
  of `security -i` is that of the failing command (2 for bad hex).[^observed][^man]
- **`-w` output is ambiguous.** `find-generic-password -w` prints a
  password raw when it is plain ASCII but as bare hex when it contains a
  tab, non-ASCII letters or similar, so the password `deadbeef` and the
  four bytes `de ad be ef` look the same.[^observed]
- **`-g` output is not.** It writes one line `password: "text"` for simple
  passwords, `password: 0x<HEX>  "<escaped>"` for anything with quotes,
  backslashes, control characters or non-ASCII, and `password: ` for an
  empty one.[^observed]
- **Not found** is exit status 44 for both find and delete.[^observed]
- `security create-keychain <file>` did not add the new keychain to the
  user's search list, so tests can use a throwaway keychain file without
  affecting the login keychain.[^observed]

[^observed]: Observed on macOS (Darwin 25.6), 2026-11-23
[^man]: man security
[^code]: KeychainSecrets and its round-trip test
