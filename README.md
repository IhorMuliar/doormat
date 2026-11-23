# Doormat

A personal mail client: a small window instead of an inbox app. A
notification opens one letter; the list is only for catching up; search
always covers every account.

- `docs/spec.md` - what the client must do, and what is still open.
- `prototypes/ux-doormat.html` - clickable wireframe of the interaction model.
- `docs/knowledge/` - research findings and decisions, with sources.
- `crates/` - the Rust core: `doormat-model` (the contract between the
  parts), `doormat-store` (SQLite and search), `doormat-text` (mail body to
  readable text), `doormat-jmap` (the Stalwart backend), `doormat-core`
  (sync engine and the surface the window will call), `doormat-cli` (the
  `doormat` command).
- `dev/stalwart/` - a local test mail server; the end-to-end tests use it.

## The `doormat` command

Until the window exists, the core is driven from the terminal:

```
cargo build --release -p doormat-cli      # target/release/doormat
doormat account add --address you@example.com --url https://mail.example.com
doormat sync                              # --verify compares every id with the server
doormat list                              # inbox; also: junk, kept
doormat show 12                           # readable text and numbered links
doormat dismiss 12                        # put away; also: trash, restore, keep
doormat search invoice                    # every account, newest first; --files for attachments
doormat stats                             # store size; bench: timings on your mail
```

The password is kept in the macOS Keychain (service `doormat`). The
database is `~/Library/Application Support/Doormat/doormat.db`; `--db`
points it elsewhere. Tests: `dev/stalwart/up.sh`, then `cargo test --workspace`.
