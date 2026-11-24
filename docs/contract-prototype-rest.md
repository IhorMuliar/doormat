# Contract for the rest of the prototype (board, search, writing, junk)

Temporary. It exists so that ten packages can be built at the same time
without touching each other's files, and it is deleted at the end of the
step. Read it with the plan (sections A to D say what each feature is for)
and `prototypes/ux-doormat.html` (the behaviour). Where this file and the
plan differ, this file wins: it records what the code now is.

## Ground rules for every package

- **Stay in your files.** Each package below lists the files it owns. Every
  other file is frozen: the contract step wrote it and nobody edits it until
  the step is reviewed. If you need a change in a frozen file, do not make
  it: write it down in your report (what, where, why) for the integrator
  (R7). New files inside your own folders are yours.
- **Stubs.** Every place you fill is marked `CONTRACT STUB (<package>)`.
  Remove the marker when you fill it. Keep each public signature exactly as
  it is (name, arguments, return type); you may add public items of your
  own in your own files.
- **Fixed decisions** (not to reopen): dated and undated pins, a pin is
  flagged and out of the inbox, flagged mail in the inbox stays on the mat,
  expiry only unflags; search leaves Trash out; no search inside files in
  this step; sending through a delayed outbox (10 s), never twice; no Cc,
  reply-all, quoting or server drafts; files capped at 25 MB; unsubscribe
  only for junk, only HTTPS one-click with `List-Unsubscribe-Post`, DKIM
  pass aligned with From, DMARC not failing, never `mailto:`; everything
  exported through UniFFI stays synchronous.
- **Tests.** Baseline after the contract step: `cargo test --workspace`
  410 passed (2 ignored); `swift test` 152 (131 DoormatKit + 21
  CoreBridge); `cargo clippy --workspace --all-targets -- -D warnings`
  clean. Keep all of them passing; add your own tests in your own files.
- **Safety** (the owner uses this Mac): never kill processes by name, never
  touch `~/Applications/Doormat.app`, the default database, or the login
  keychain; test only against `dev/stalwart` and databases under `local/`
  or temporary folders; no focus stealing, no synthetic input; do not
  launch the app. Commit on `prototype-rest`, plain messages, no AI
  attribution, do not push.
- **Where the shared values are**: model `crates/doormat-model/src/lib.rs`;
  store types re-exported from `crates/doormat-store/src/lib.rs`; core
  values `crates/doormat-core/src/api.rs`; FFI `crates/doormat-ffi/src/lib.rs`;
  Swift values and protocol `apps/mac/Sources/DoormatKit/MailCore.swift`.

## Frozen files (nobody edits them in the parallel step)

- `crates/doormat-model/**`
- `crates/doormat-ffi/**` (finished: every mapping is real; it calls the
  core's stubs, which answer "not built yet" until R6 fills them)
- `Cargo.toml`, `Cargo.lock` (a package that truly needs a new dependency
  says so in its report; none should)
- `crates/doormat-store/src/schema.rs` V1 to V9 (see R1 for a V10)
- Swift: `DoormatKit/MailCore.swift`, `MailValues.swift`,
  `UnavailableCore.swift`, `FakeMailCore.swift`, every
  `FakeMailCore+*.swift`, `SampleMail.swift`, `CatchUpModel.swift`,
  `CoreEvents.swift`, `CoreWorker.swift`, `Shared/*`, `Panel/*`,
  `CoreBridge/CoreAdapter.swift`, and in the app `KeyRouter.swift`,
  `PanelContentView.swift`, `PanelController.swift`, `AppDelegate.swift`,
  `LaunchOptions.swift`, `Bench.swift`, `Measure.swift`,
  `List/CatchUpList.swift`, `List/ModelObserver.swift`,
  `Views/ActionBar.swift`, `Views/PanelParts.swift`,
  `Views/PartPlaceholder.swift`, and every existing test file.
  Test-only helpers for the fake go in your own test file as an
  `extension FakeMailCore` (its `state` is internal).

## What the contract step built for real

- **Schema 9** (`schema.rs`, `V9`): `messages.until`, `messages.junk_why`,
  `messages.unsubscribe`, `message_details.spam_score`,
  `message_details.dkim_signatures` (JSON list), the `outbox` table with
  `outbox_due`, and the converter version forgotten. Additive only;
  `version_nine_keeps_everything_and_forgets_the_converter` upgrades a
  version-8 store with mail, queued actions, arrivals and settings.
- The new columns go through `SyncBatch::upsert`, list rows
  (`MessageRow.until`, `junk_why`, `can_unsubscribe`), `Store::message`,
  `rewrite_texts` and the new `set_extras`, and the fingerprint.
- **Sync and reconvert compute them** through
  `doormat_core::reconvert::found(subject, text, received_at, &JunkHeaders)`,
  which calls `doormat_text::find_until`, `junk::reasons(..).row_line()`
  and `junk::unsubscribe`. Filling the text stubs is all it takes for real
  values to appear; the V9 upgrade's reconvert backfills existing mail
  (also mail without stored originals, from its stored text and headers).
- `ListKind::Board` (`flagged = 1 AND (role IS NULL OR role > inbox)`),
  `MailList::Board`, `Store::apply_action_list`, `UserAction::Pin`
  (`SetFlagged(true)` + `Dismiss`) and `TakeDown` (`SetFlagged(false)` +
  `Dismiss`), each one transaction; `Local::apply`/`apply_all` now go
  through `apply_action_list`. CLI: `list board`, `pin`, `take-down`.
- `Store::attachment(id)`; `Local::board`, `search_page`,
  `search_files_page`, the opened letter's `reasons` and `reason_source`.
- `AnyBackend` forwards `send`, `find_sent`, `download`, `identities`.
- FFI: every record, enum case, method and observer callback; Swift
  bindings regenerated; `core-check` passes against the local Stalwart.
- Swift: the protocol, the adapter's mapping, the fakes, `Toaster`,
  `TakeBack`, `CoreFeed`, `PanelModel`, `ListActions` (the list's action
  bar as the prototype has it, including Reply, Pin / "Pin until 16 Dec"
  and Unsubscribe), the text-field-aware `KeyRouter`, the layout with the
  search field and one body per view, the inline composer row in
  `CatchUpList`, and placeholder parts.

---

## R1 — store (`crates/doormat-store`)

**Owns**: `crates/doormat-store/**` (src, tests, examples), except the
SQL of migrations V1 to V9.

**Must not edit**: anything outside the crate. V9 is final; if an index or
column is unavoidable, add `V10` (additive, its own upgrade test from V9)
and say so in the report.

**Fill** (all in `src/query.rs`, `src/actions.rs`, `src/outbox.rs`):

| Signature | Semantics |
|---|---|
| `pub fn marks(text: &str, query: &str) -> Vec<Mark>` (free fn) | Byte ranges in `text` where each typed word matches the start of a word, by the index's rules: case folded, Latin diacritics folded (`remove_diacritics 2`), Cyrillic kept, `ʼ` `'` `’` separators, the words split like `fts_query`. Merged and ordered. A word with inner punctuation (`amazon.co`) marks the whole matched span. |
| `Store::board(&self, now, limit) -> Result<BoardRows>` | One snapshot. `dated`: board rows with `until` and `until + DAY > now`, ordered by `until` ascending then newest first. `undated`: the other board rows (no `until`, or one already over), newest first. Each up to `limit`. Use `ListKind::Board`'s filter. |
| `Store::search_with(q, &SearchOptions, limit, before)` | `search` with Trash left out unless `include_trash`, and only `sender_email = sender` (ASCII case-insensitive) when given, **in SQL** so a page is never short; same order and keyset paging. Must stay within the 20 ms keystroke budget at 50,000 messages (`examples/bench`). |
| `Store::search_files_with(q, &SearchOptions, limit, before)` | `search_files` with the same two filters. |
| `Store::search_senders(q, &SearchOptions, n) -> Vec<SenderCount>` | Over **every** match of `q` (Trash per `include_trash`, `sender` ignored): grouped by sender address (case-insensitive), most matches first, ties by newest match; `name` = display name of the newest match. At most `n`. Empty for a query with nothing searchable. |
| `Store::hit_lines(ids, q) -> Vec<HitLine>` | For each id (in order; unknown left out): the first line of `body_text` (split on `\n`, trimmed, non-empty) that contains a match, else the first line; whitespace collapsed; at most 200 characters, cut around the first match (with `…`); `marks` within that line. Inside-the-file text is not part of this step. |
| `Store::arrival_addresses(domains, limit) -> Vec<(String, u64)>` | Distinct `delivered_to` values whose domain (after `@`, case-insensitive) is in `domains`, with message counts, most first. |
| `Store::take_down_expired(&mut self, now) -> Result<usize>` | Every board message with `until` such that `until + DAY` is in `(last_run, now]` gets `SetFlagged(false)` through `apply_one` (queued, so it reaches the server), in one transaction; `last_run` is the setting `board_checked_at`, written in the same transaction; with no setting yet, nothing is taken down (only the setting is written). Returns how many. The mail stays put away and searchable. |
| `queue_outgoing(account, kind, payload, message_id, not_before) -> OutboxId` | Insert `state = 0`, `created_at = now`. Unknown account: `UnknownAccount`. |
| `cancel_outgoing(id) -> bool` | `state 0 → 4` with `finished_at`, true. Any other state or unknown id: false, nothing written. |
| `next_outgoing(account, now) -> Option<OutboxEntry>` | Oldest (`id` order) entry of the account with `state <= 1` and `not_before <= now`. |
| `next_outgoing_time() -> Option<Timestamp>` | `min(not_before)` over `state <= 1`, all accounts. |
| `start_outgoing(id) -> bool` | In one write: `state` 0 or 1 → 1, `attempts + 1`; true. Cancelled, finished or unknown: false. |
| `finish_outgoing(id, OutboxOutcome)` | `Sent{remote_id}` → state 2, `remote_id`, `finished_at`, `last_error` NULL. `Unknown{error, retry_at}` → stays 1, `not_before = retry_at`, `last_error`. `Refused{error, retry_at}` → state 0, same. `GaveUp{error}` → state 3, `finished_at`. Unknown id: Ok, nothing. Also prunes entries finished more than 7 days ago. |
| `outgoing(id)`, `outbox()` | One entry / all kept entries, oldest first. |

`kind` is stored as `send` / `unsubscribe`, `state` as 0..4 in the order of
`OutboxState`. Remove `StoreError::NotBuilt` when nothing uses it.

**Already real, keep working**: everything in "built for real" above;
`apply_action_list`; `attachment`; `set_extras`.

**Tests**: in `tests/` (new files are yours); include the board order, a
pin's expiry happening once (and never for a pin pinned after its day),
search filters with full pages, sender counts across pages, hit lines and
marks on Ukrainian, Lithuanian and `amazon.co` input, and the outbox
state machine (cancel races, unknown outcome stays `Sending`).

## R2 — text (`crates/doormat-text`)

**Owns**: `crates/doormat-text/**`.

**Must not edit**: anything outside the crate. Keep `CONVERTER_VERSION`
at 3 unless you change the rules after another package has measured them;
raising it is fine (it only triggers a reconvert).

**Fill**:

- `pub fn find_until(subject: &str, text: &str, received_at: i64) -> Option<i64>`
  (`src/until.rs`): the last day the message is worth keeping at hand
  (flight date of the last leg, hotel check-out, end of a policy, due
  date, "valid until"), as `days_since_epoch * DAY` (00:00 UTC of that
  civil date). Precision first: only with a word saying what the date is
  for, only dates on or after `received_at`'s day; a date without a year is
  the next one on or after `received_at`. English, Ukrainian and Russian
  at least ("12 Dec", "12.12.2026", "12 грудня", "до 16 декабря",
  "Check-out 16 Dec"). Booking ("12-16 Dec") gives 16 Dec. Never panics,
  bounded work, like `find_code`.
- `junk::reasons(provider, spam_report, spam_score, authentication_results) -> Option<Reasons>`
  (`src/junk.rs`): `Gmail` → source "Gmail", lines "Gmail does not say
  why", then SPF, DKIM (with its `header.d`), DMARC results from
  `Authentication-Results` ("SPF pass", "DKIM pass (shop.example)",
  "DMARC fail"); `summary` the first failing one, else "SPF pass" (or the
  first result). `Jmap` → source "Stalwart" when `spam_report` is a
  Stalwart `X-Spam-Result`; lines its rules with positive scores, highest
  first, "NAME (3.50)", then "score 8.50" from `spam_score`
  (`spam, score=8.50`); `summary` the top rule. `Microsoft` → source
  "Microsoft", "Category: BULK", "Verdict: spam (SFV:SPM)", SPF/DKIM.
  `None` when there is nothing to say. `row_line()` is "source: summary".
- `junk::unsubscribe(list_unsubscribe, list_unsubscribe_post, authentication_results, dkim_signatures, from) -> Option<String>`:
  the `https:` URL from `List-Unsubscribe` only when every rule in its doc
  comment holds (One-Click post header, `dkim=pass` with `header.d`
  aligned with `from`'s domain (relaxed: equal, or `from` a subdomain of
  it), DMARC not `fail`, a signature with that `d=` whose `h=` covers
  `List-Unsubscribe` and `List-Unsubscribe-Post`). Never `mailto:`, never
  `http:`. `from` is the sender's address.

**Tests**: pure tests in `tests/` or the modules, including hostile input,
and the prototype's examples (`s1`..`s5`).

## R3 — mime (`crates/doormat-mime`)

**Owns**: `crates/doormat-mime/**`.

**Fill**: `pub fn build(draft: &MimeDraft) -> Result<Built, MimeError>`
with the rules in the crate docs: RFC 5322 with CRLF; `Date` from
`date` + `utc_offset_minutes` (`Tue, 24 Nov 2026 14:05:00 +0200`);
`Message-ID: <unique@message_id_domain>` and `Built::message_id` without
brackets; `In-Reply-To` and `References` (`in_reply_to` appended when not
last); encoded words for non-ASCII names and subjects, folded under 78
columns; `text/plain; charset=utf-8` quoted-printable without hard wraps;
with files `multipart/mixed` (boundary derived from `unique`, checked not
to occur in any part), base64 lines of 76, `Content-Disposition:
attachment` with RFC 2231 `filename*` for non-ASCII names, type from
`content_type` or the extension. Refuse: no recipient (`NoRecipient`),
an address that is not `local@domain` or any value with CR/LF
(`Invalid`), files over `MAX_ATTACHMENTS` (`TooLarge`). Remove
`MimeError::NotBuilt` when done. Deterministic: same draft, same bytes.

**Tests**: pure; include a round trip of the output through a parser you
write in the test (headers unfolded, QP and base64 decoded) and a
non-ASCII Ukrainian subject and file name.

## R4 — JMAP (`crates/doormat-jmap`)

**Owns**: `crates/doormat-jmap/**` (its tests and `tests/support` too;
`crates/doormat-core/tests` share `tests/support/mod.rs` by path, so keep
its existing functions working).

**Must not edit**: `doormat-model`, `doormat-net` (R6 owns it).

**Fill**:

- `convert.rs` stub: fetch `header:X-Spam-Score:asText` into `spam_score`
  and `header:DKIM-Signature:asText:all` into `dkim_signatures` (topmost
  first).
- `impl Backend for JmapBackend`: `send(&Outgoing)`: ask for
  `urn:ietf:params:jmap:submission` in `using`; parse `uploadUrl` and
  `downloadUrl` from the session (moved to the API URL's origin, as the
  API URL is); upload `raw` as a blob; `Email/import` into the Sent
  mailbox with `$seen`; `EmailSubmission/set` with the identity whose
  email equals `mail_from`, else a wildcard `*@domain` one, else the
  primary, and the envelope (`mail_from`, `rcpt_to`); return the imported
  Email id. An error before the import is `Refused` (nothing sent); after
  it, map honestly: a submission refused by the server is `Refused` (the
  imported copy should then be destroyed), a lost answer is `Network`.
- `find_sent(message_id)`: `Email/query` on the Sent mailbox for header
  `Message-ID` = `<message_id>`; the id or `None`.
- `download(_message, remote_ref)`: the blob through `downloadUrl`.
- `identities()`: `Identity/get`, `Identity.email` and `name`, `remote_id`
  = its id.
- Stalwart refusing an alias From (`mustMatchSender`): test on the local
  Stalwart with the per-test admin; report what it needs.

**Tests**: against the local Stalwart (`SKIPPED` when down): send to the
account itself and see it arrive with its Delivered-To; `find_sent` after a
send; a download's bytes; identities.

## R5 — Gmail (`crates/doormat-gmail`)

**Owns**: `crates/doormat-gmail/**` (with `tests/fake`).

**Must not edit**: `doormat-model`, `doormat-net`.

**Fill**:

- `convert.rs` stub: `dkim_signatures` from every `DKIM-Signature` header
  (Gmail has no spam score: `spam_score` stays `None`).
- `send(&Outgoing)`: `upload/gmail/v1/users/me/messages/send` with the
  raw bytes and, when `thread_id` is set, the `threadId` (a multipart
  upload carries the JSON part; the media-only upload cannot); returns the
  message id. Gmail files it in Sent itself. Endpoint pinning
  (`endpoints.rs`) must cover the upload path.
- `find_sent(message_id)`: `messages.list` with `q=rfc822msgid:<id>` in
  Sent (`includeSpamTrash` true).
- `download(message, remote_ref)`: `users.messages.attachments.get` with
  the message id and the `attachmentId` after the `:` of `remote_ref`
  (`<partId>:<attachmentId>`), base64url decoded; an empty attachment id
  (a small part inlined in the message) reads the part from
  `messages.get` instead.
- `identities()`: `users.settings.sendAs.list`, only verified ones
  (`verificationStatus == accepted` or the primary), `remote_id` = the
  send-as email.
- Quota: count the new calls in the bucket (`quota.rs`).

**Tests**: against `tests/fake` (extend it in your files).

## R6 — core (`crates/doormat-core`, `crates/doormat-cli`, `crates/doormat-net`)

**Owns**: `crates/doormat-core/**`, `crates/doormat-cli/**`, and in
`crates/doormat-net/src/lib.rs` the `one_click_unsubscribe` function only.
Works against R1's stubs until R1 lands (the store stubs answer empty or
`StoreError::NotBuilt`), and against fake backends.

**Must not edit**: `doormat-ffi` (if a core signature must change, say so
for R7), store, model, the backends.

**Fill** (`src/local.rs`, `src/sync_loop.rs`, and new modules of your own):

- `Local::reply_draft(id) -> Draft`: From = the message's `delivered_to`
  when the owner sends from it (an address in `senders()`, or any address
  at one of the domains) with `from_is_arrival = true`; else the first To
  or Cc address the owner sends from; else `None`. To = Reply-To, else the
  first From. Subject with one `Re: ` (none added when it starts with
  `re:` in any case). Text empty, files empty. Unknown id:
  `CoreError::UnknownMessage`.
- `Local::senders() -> SenderChoices`: every account address
  (`SenderKind::Account`), then identities the sync recorded
  (`Identity`; the syncer fetches `Backend::identities` at most daily per
  account into the account setting `identities`, JSON), then
  `Store::arrival_addresses` for the owner's domains (`Arrival`); no
  address twice. `domains`: the per-account setting `send_domains`
  (comma-separated, set with a new CLI command `doormat account domains
  <id> <domain>...`), each with its account. Gmail accounts offer only
  their verified identities.
- `Local::queue_send(&Draft, delay) -> i64`: validate (a From the owner
  sends from, at least one To with `@`, files readable and at most 25 MB
  together, else `CoreError::Invalid` with the toast's sentence: "Choose
  who this is from first.", "Add who it is to.", "Files over 25 MB cannot
  be sent."); pick the account that sends that From; choose the
  `Message-ID` now (`<random hex>@<from's domain>`); copy the files into
  `<database folder>/outbox/<outbox id>/`; queue (`OutboxKind::Send`,
  payload JSON with everything `doormat_mime::MimeDraft` needs except the
  date, plus the replied message's thread id and references,
  `not_before = now + delay`). It does **not** put the replied letter
  away (the window does). Returns the outbox id.
- `Local::queue_unsubscribe(id, delay) -> i64`: the message must be in
  Junk with a stored `unsubscribe` URL, else `Invalid("No trustworthy
  unsubscribe for this sender.")`; in one go apply `Trash` locally (queued
  like any erase) and queue `OutboxKind::Unsubscribe` with the URL.
- `Local::cancel_outgoing(id) -> bool`: `Store::cancel_outgoing`; on true,
  remove the entry's outbox folder. (Taking back an unsubscribe is the
  window's `cancel_outgoing` then `apply(Junk)`.)
- `Local::cached_file(id) -> Option<PathBuf>`: the cached copy if present.
  The cache folder: `~/Library/Caches/Doormat/files/<store id>/` when the
  database is the app's default one, else `<database path>.files/`; a file
  is `<cache>/<attachment id>/<file name>` (a safe file name: no `/`, no
  leading dot, at most 255 bytes). Prune files older than 30 days or past
  1 GB, oldest first.
- `SyncWaker::fetch_file(id)` (and the loop): a file job, run between
  passes, ending a pass's pull early like the pull budget does; download
  with `Backend::download(message remote id, remote_ref)` into the cache
  (write to a temporary name, then rename), then
  `SyncObserver::file_ready(id, Ok(path))`; failures `Err(sentence)`.
  Already cached: report at once. Asked twice: fetched once.
- The engine's outbox step, after pushing actions: for each due entry
  (`next_outgoing`), `start_outgoing`; if the entry was already `Sending`,
  `find_sent(message_id)` first (found: `Sent`; error: `Unknown`, retry
  later, never send). Build with `doormat_mime::build` (date now), send,
  then `finish_outgoing`: `Sent`; `Network`/`Protocol` → `Unknown` with
  backoff (30 s doubling to 1 h); `Refused` → `Refused` with backoff, and
  `GaveUp` at the third; `Auth`/`Config` → `Refused`, account error as
  usual. Unsubscribe entries: `doormat_net::one_click_unsubscribe`
  (fill it: the rules in its doc comment; HTTPS only), `Refused` →
  `GaveUp`. After `Sent`/`GaveUp`, delete the outbox folder and call
  `SyncObserver::outgoing(id, Sent | Failed(sentence))`. The loop wakes
  at `next_outgoing_time()` (and on `flush_soon`, which the FFI calls
  after `send`/`unsubscribe`).
- After every pass: `Store::take_down_expired(now)`; when it took any
  down, the list changed (`changed()`).
- CLI: `doormat send --from A --to B --subject S [--file F]... [--delay S]`
  (text from stdin), `doormat reply <id>`, `doormat outbox`, `doormat
  account domains`; `search` gains `--trash` and `--from`.

**Already real**: `Local::board`, `search_page` (hits with hit lines,
subject and sender marks, senders on the first page only),
`search_files_page`, reasons on `message()`, `UserAction::Pin/TakeDown`,
`reconvert::found` and its wiring. Keep them.

**Tests**: engine tests with fake backends (a send whose answer is lost is
found by `find_sent` and not sent again; a cancelled entry never goes;
expiry; a file job during a long pull); Stalwart tests through the core
for a reply sent to self.

## S1 — the board (Swift)

**Owns**: `apps/mac/Sources/DoormatKit/Board/**`,
`apps/mac/Sources/Doormat/Board/**`, new test file
`apps/mac/Tests/DoormatKitTests/BoardModelTests.swift`.

**Keep** in `BoardModel`: `init(core:worker:list:)`, `panel`, `reload()`,
`pin(_:) -> Bool`, and the `PanelPart` members. In `BoardView`:
`init(router:)`, `shown()`.

**Semantics** (prototype `sheetBoard`, `act('pin')`, `sheetLetter` for a
pin):

- `reload()`: `core.board(limit: 200)` on the worker; selection by id over
  dated then undated; `list.showsAllJunk = false` when the board is shown
  again. Also reload on `list.feed.onChange`.
- The view: groups "Until a date · comes down by itself" (rows with the
  tag "until 16 Dec" from `UntilLabel`) and "Until you take it down";
  "Nothing pinned." when empty; buttons "Junk again · N" (when
  `board.junk > 0` and no junk is unseen: `list.showsAllJunk = true`,
  `panel.showList()`, `list.show(first junk id)`) and "Back to the mat
  Tab" (when the list has rows: `panel.showList()`). Give these as the
  part's `actions`. The caption is the router's (`caption` returns nil).
- On the board the search field has focus (call `panel.focusSearch()`
  from `shown()`): ↑/↓ arrive as `.next`/`.previous`, Enter as `.open`.
  ⌫ and ⇧⌫ do nothing on the board list.
- `.open`: the pin opens on its own as `openLetter` (letter read with
  `core.letter` on the worker). Its `actions`: "Take down and put away ⌫"
  (prominent, `.putAway` → `core.apply(.takeDown)`, toast "Taken down and
  put away.", take-back re-pins and shows the board), "Reply R" (the
  router sends R to compose), "Erase ⇧⌫" (`.erase`; take-back is `.pin`,
  never `.restore`), note "It comes down by itself after 16 Dec." / "It
  stays until you take it down."; `caption` "On the board · until 16 Dec"
  with escape "back". M (`.backOnMat`): `.setFlagged(false)` then
  `.restore`, toast "Back on the mat.", `panel.showList()`,
  `list.show(id)`. Esc closes it (back to the board).
- `pin(row)`: rows on the mat (from the list or the notification's
  letter) or put away (a search result): `list.takeOff(row.id)` when
  listed, `core.apply(.pin, to: row.ids)` on the worker with an
  `ActionOutcome`; toast "Pinned until 16 Dec. It comes down by itself
  after that." or "Pinned. It stays on the board until you take it
  down.", with take back; push a `TakeBack` entry whose undo puts the row
  back (`list.putBack(row)` for a mat row) and queues `.setFlagged(false)`
  then `.restore` (or `.setFlagged(false)` + `.putAway` for a put-away
  one) only if the pin went through; `trim()` once it went through,
  `remove` and reload on refusal ("Not done: …"). From the notification's
  letter, `list.finishSingleLetter()` after it. False (nothing done) for
  junk, erased mail, or a row already pinned.

## S2 — search and files (Swift)

**Owns**: `apps/mac/Sources/DoormatKit/Search/**`,
`apps/mac/Sources/Doormat/Search/**` (`SearchBarView`, `FindView`, new
files), new test file `SearchModelTests.swift`.

**Keep**: `SearchModel.init(core:worker:list:)`, `panel`, `query`,
`files`, `isActive`, `setQuery(_:)`, `toggleFiles()`, `clear()`, the
`PanelPart` members; `SearchBarView.init(router:)`, `height`, `field`
with identifier `KeyRouter.searchFieldID`, `focus()`, `show(query:files:)`;
`FindView.init(router:)`.

**Semantics** (prototype `sheetFind`, `found`, `hitLine`, `openFound`):

- Each keystroke: query through the worker (`core.search(q, sender:,
  after: nil, limit: 50)` or `core.searchFiles`), stale answers dropped
  (a serial number), no debounce needed within the 20 ms budget; the chip
  filter resets on every keystroke; "more" pages (`after:` the last row)
  when scrolled near the end; re-query on `list.feed.onChange`.
- Caption: "Found · N" / "Files · N" (words typed) / "All files · N"
  (Files on, nothing typed), N the results loaded (with "+" while more
  pages may follow); escape "clear".
- Chips ("Only from"): shown when there are two or more senders, the top
  4 with their counts; a click toggles `sender:`.
- Message rows: sender (marks), account, place tag (On the mat / On the
  board (flagged, not inbox) / Put away / Junk), time; subject (marks);
  the hit line (marks); code chip (copies with "Copied X", does not put
  away) and link chip. File rows: name (marks), place tag, time, "sender ·
  subject". A table that reuses cells (hundreds of results).
- "Nothing found for "q". The start of a word is enough."
- Keys (the field keeps focus): ↑/↓ `.next`/`.previous`; Enter `.open`:
  a mat or junk result → `clear()`, `panel.showList()`, for junk not
  unseen `list.showsAllJunk = true`, then `list.show(id)`; anything else
  opens alone as `openLetter` (actions per prototype: put away → "Reply
  R", "Pin P" (`panel.board.pin`), "Back on the mat M"; a pin → the
  board's opened-pin actions are S1's, so offer "Back on the mat M" and
  "Reply R"; erased → "Back on the mat M"), Esc back to the results. A
  file row: Enter shows Quick Look (fetch with `core.fetchFile`, wait for
  `list.feed.onFile`; `core.cachedFile` first), ⌘S (`.save`) saves to
  Downloads, ⌘O (`.openMessage`) opens its letter.
- Typing while the panel does not activate the app: make every input
  method work (the mac-window decision's note: activate while the field
  has focus, give the active state back when it loses it); `/` focuses
  the field (`panel.searchFocusRequests`); Esc clears (router).

## S3 — writing (Swift)

**Owns**: `apps/mac/Sources/DoormatKit/Compose/**`,
`apps/mac/Sources/Doormat/Compose/**` (`WriteView`, `ReplyComposerView`,
new files), new test file `ComposeModelTests.swift`.

**Keep**: `ComposeModel.init(core:worker:list:)`, `panel`, `isWritingNew`,
`isReplying`, `replyingTo`, `writeNew()`, `reply(to:) -> Bool`, the
`PanelPart` members; `WriteView.init(router:)`;
`ReplyComposerView.init(router:)` and `height(forWidth:)` (the table asks
it; tell the table nothing else: changing what `replyingTo` returns
re-lays the row).

**Semantics** (prototype `composer`, `send`, `cancelCompose`, `undo`):

- `reply(to:)`: not for junk or erased mail; `core.replyDraft(id:)` on the
  worker; in the list `list.show(id)` so the letter opens with the
  composer under it; From shows "the address it was sent to" when
  `fromIsArrival`; To fixed; subject "Re: …"; plain text. While replying
  only Esc and ⌘Enter act (the router), the action bar is hidden.
- `writeNew()`: caption "New email" (escape "cancel"); From starts as
  "Choose who this is from" in the warning style with the picker open and
  the focus in To; fields To and Subject.
- The picker: the reply's arrival address first, then `core.senders()`
  addresses, then `any-name` + `@domain` (each of `domains`) + Use; Enter
  in the alias field is Use; an empty name: toast "Type the name before
  the @."; anything after an `@` in the name is dropped.
- "Attach a file": `NSOpenPanel` (multiple); files over 25 MB in all are
  refused with a toast; chips with the names.
- ⌘Enter (`.send`): no From → toast "Choose who this is from first." and
  the picker opens; new mail without `x@y` in To → "Add who it is to.";
  else `core.send(draft, delay: 10)` → outbox id; toast "Sent from X." +
  " Letter put away." when the reply was to a mat letter (then
  `list.takeOff` + `.putAway`, part of the same entry), with take back.
  Z within the window: `core.cancelOutgoing(id:)` true → the draft comes
  back ("Back in your draft. Nothing was sent."), the letter back on the
  mat (`.restore`, `list.putBack`); false → "Already sent: it cannot be
  taken back." A later `.failed(msg)` from `list.feed.onOutgoing` → toast
  "Not sent: msg" and the draft comes back. From the notification's
  letter, `list.finishSingleLetter()` after sending.
- Esc: "Draft closed.", with take back when the text or To had something.

## S4 — junk reasons and unsubscribe (Swift)

**Owns**: `apps/mac/Sources/DoormatKit/Junk/**`,
`apps/mac/Sources/Doormat/List/Cells.swift` (`RowCell`, `HeadingCell`,
`LetterCell`, `TimeLabel`; keep their names and `RowCell.identifier`,
`RowCell.height`, `RowCell.height(for:)`, `LetterCell.show`,
`height(forWidth:)`), new `apps/mac/Sources/Doormat/Junk/**`, new test
file `JunkModelTests.swift`.

**Keep**: `JunkModel.init(core:worker:list:)`, `panel`,
`unsubscribe(_:) -> Bool`.

**Semantics** (prototype `sheetList` junk rows, `act('unsub')`):

- Junk rows: sender in a lighter weight, account, a "can unsubscribe" tag
  when `canUnsubscribe`, time; the reason line `junkWhy` under the
  subject; `RowCell.height(for:)` gives junk rows with a reason line
  their height. The open junk letter: "to {deliveredTo}", the text, and
  the full `reasons` list.
- The action bar and its note are already the prototype's (`ListActions`).
- `unsubscribe(row)`: without `canUnsubscribe` → toast "No trustworthy
  unsubscribe for this sender. Unsubscribing would confirm your
  address." (no take back), return true. Else `list.takeOff(row.id)`,
  `core.unsubscribe(id:delay: 10)` on the worker → outbox id; toast
  "Unsubscribed from {senderName}. Message erased.", with take back:
  `core.cancelOutgoing(id:)` then `.junk` (only if the unsubscribe call
  went through), `list.putBack(row)`; when the cancel returns false, still
  move it back to Junk and say "Back in Junk. The unsubscribe was already
  sent." A refused call: entry removed, "Not done: …", reload. A later
  `.failed(msg)`: toast "Unsubscribe failed: msg".

---

## Deviations from the plan's Contract, and why

- `Backend::download(message, remote_ref)`: Gmail's reference
  (`<partId>:<attachmentId>`) needs its message id.
- `find_sent` and `download` default to `Refused` (not `Ok(None)`): a
  backend that cannot tell must never cause a second send.
- `FetchedMessage.spam_score` and `dkim_signatures`, with
  `message_details` columns in V9: Stalwart's score and the `h=` check
  needed fields of their own (the plan named the headers but not where
  they go).
- `Body` and `MessageRow` field names as planned; `Message` gains `until`,
  `junk_why`, `unsubscribe`, `spam_score`, `dkim_signatures`;
  `StoredOriginals`/`StoredText` carry `received_at` and the headers;
  `Store::set_extras` replaces `set_codes` in the reconvert (kept for
  compatibility).
- `Store::board(now, limit) -> BoardRows` beside `ListKind::Board`: the
  board's split and order cannot be one keyset list.
- `search_senders` returns `SenderCount`, `hit_lines` returns `HitLine`
  (struct instead of tuples), and a free `marks(text, query)` for
  subjects, senders and file names; `search_files_with` added.
- `apply_action_list` returns the operation ids, like `apply_actions`.
- Outbox: `OutboxId` newtype (store convention), `OutboxOutcome` instead
  of `Result<(), &str>` plus `retry_at` (the engine must tell "unknown"
  from "refused"), plus `start_outgoing`, `next_outgoing_time`,
  `outgoing`, `outbox`, and columns `remote_id`, `finished_at`.
- `take_down_expired` keeps `board_checked_at`, so a pin pinned after its
  day is not taken down at once; such pins are on the undated list.
- `MessageSummary.until` (and so `MailRow.until`) is `None` once the day
  is over.
- Core: `search_page(q, &SearchOptions, limit, after)` (a reference), and
  `search_files_page`; `BoardList` also carries `addresses`;
  `SenderChoices.domains` are `SenderDomain { domain, account_id }` in the
  core and plain strings in the FFI; `SenderKind::Arrival` (plan: "used").
- `queue_send(&Draft, delay)` takes the draft by reference.
- FFI: `search(query, sender, after: Option<PageAfter>, limit)` and
  `search_files(query, after, limit)` gained paging; `junk(limit)` added
  for "Junk again"; `SenderCount.name` falls back to the address; new
  record fields have UniFFI defaults so existing Swift callers compile.
- `CoreError::Invalid` is what the core's stubs return ("not built yet:
  …"); the FFI maps `Invalid` to `MailError::Invalid`.
- `doormat_net::one_click_unsubscribe` signature added now (owned by R6).
- Swift: `start` gained `onFile` and `onOutgoing` (`FileOutcome`,
  `OutgoingState`); the three-closure `start` stays as an extension.
  `PanelCommand` also has `toggleFiles`, `save` (⌘S), `openMessage` (⌘O).
  The router's view `single` covers the notification's letter and a
  letter the board or search opened. The list model exposes `core`,
  `worker`, `toaster`, `takeBack`, `feed`, `takeOff`, `putBack`, `show`,
  `finishSingleLetter`, `showsAllJunk`. The fake-core app runs on the
  `.desk` sample.

## Left for R7 (integration) and known collision points

- FFI changes any package needs (none expected).
- `test-flow.sh` steps (pin, search, reply sent to self, unsubscribe
  against a local HTTP sink) and `measure.sh` (search keystroke budget).
- The knowledge bundle (`docs/knowledge/decisions/*`) is updated by R7 at
  the end, not by the packages, to avoid collisions; each package puts
  its findings in its report.
- Watch for: S1 and S2 both open letters alone (each keeps its own
  `openLetter`; the router prefers the board's); S2 calls
  `panel.board.pin` for put-away results, so S1's `pin` must accept
  put-away rows; S3 and S4 both listen to `feed.onOutgoing` and must
  ignore ids they did not queue.
