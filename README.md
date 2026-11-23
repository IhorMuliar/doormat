# Doormat

A personal mail client: a small window instead of an inbox app. A
notification opens one letter; the list is only for catching up; search
always covers every account.

- `docs/spec.md` - what the client must do, and what is still open.
- `prototypes/ux-doormat.html` - clickable wireframe of the interaction model.
- `docs/knowledge/` - research findings and decisions, with sources.
- `crates/` - the Rust core: `doormat-model` (the contract between the
  parts), `doormat-store` (SQLite and search), `doormat-text` (mail body to
  readable text), `doormat-jmap` (the Stalwart backend), `doormat-gmail` (the Gmail backend), `doormat-core`
  (sync engine, sync loop, and the window's and sync's halves),
  `doormat-ffi` (the UniFFI bridge the Mac window links), `doormat-bindgen`
  (its Swift generator), `doormat-cli` (the `doormat` command).
- `apps/mac/build-core.sh` - builds the core as the Swift package
  `apps/mac/Generated/DoormatCore`; `--check` runs a Swift program against
  it on the local test server.
- `apps/mac/` - the Mac menu-bar app (AppKit panel, Swift), over the core
  through `crates/doormat-ffi`.
- `dev/stalwart/` - a local test mail server; the end-to-end tests use it.

## The `doormat` command

Until the window exists, the core is driven from the terminal:

```
cargo build --release -p doormat-cli      # target/release/doormat
doormat account add --address you@example.com --url https://mail.example.com
doormat sync                              # --verify compares every id with the server
doormat list                              # inbox; also: junk, unseen-junk, kept
doormat show 12                           # readable text and numbered links
doormat dismiss 12                        # put away; also: trash, restore, keep
doormat search invoice                    # every account, newest first; --files for attachments
doormat stats                             # store size; bench: timings on your mail
```

The password is kept in the macOS Keychain (service `doormat`). The
database is `~/Library/Application Support/Doormat/doormat.db`; `--db`
points it elsewhere. Tests: `dev/stalwart/up.sh`, then `cargo test --workspace`.

## The Mac app

A menu-bar app: a small panel on a global hotkey (⌃⌥M by default) with the
catch-up list.

```
cd apps/mac && ./build-app.sh             # builds the core, then build/Doormat.app
open build/Doormat.app                    # runs on the real store
build/Doormat.app/Contents/MacOS/Doormat --fake-core   # invented mail, no core
```

Keys: ↓/↑ or j/k move, Enter opens in place, ⌫ puts away, ⇧⌫ erases, `i`
rescues a junk row, C copies a one-time code, Z takes back, Esc hides.

New mail arrives over a push stream from the server and is announced with a
banner: one button ("Put away", or "Copy & put away" for a code), and a click
opens just that letter. The app registers itself to open at login; the
menu-bar menu has the toggle. `doormat watch` prints push events and what
each pass would announce. Add the account first with
`doormat account add`; the window picks it up by itself.

## Gmail

A Gmail account signs in with OAuth. Each Google account uses its own
Google Cloud project of user type "Personal" (no verification, no 7-day
token expiry; it only authorises the account that created it):

```
doormat google-client import client.json --name personal-me   # Google's downloaded Desktop client
doormat account add --gmail --client personal-me --login-hint me@gmail.com
doormat account reauth 2 --client personal-me                  # sign in again, or move to another client
```

`--no-browser` prints the sign-in address instead of opening a browser;
`--paste` reads the redirected address back, for a browser that cannot
reach this Mac. A first sync runs at Google's quota, about 90 messages a
minute, newest first.
