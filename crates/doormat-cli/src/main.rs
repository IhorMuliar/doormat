//! `doormat`: Doormat's core driven from the terminal, usable day to day
//! until the window exists, plus the measurement commands that answer the
//! spec's technical questions on real mail.

mod bench;
mod out;
mod scratch;
mod watch;

use std::io::{BufWriter, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use doormat_core::google::{SignInMode, SignedIn};
use doormat_core::{
    AccountKind, AccountSetup, Doormat, InstantMail, KeychainSecrets, MailList, PassReport, Secret,
    SecretSource, SyncOutcome, UserAction,
};

const USAGE: &str = "\
doormat - a fast personal mail client (terminal edition)

Usage: doormat [--db PATH] <command> [args]

Accounts
  account add --address A --url U [--keychain-existing]
                        add a JMAP account; the password is read from stdin
                        (or asked for without echo) and saved in the Keychain,
                        or taken from the Keychain item that already exists
  account add --gmail [--client NAME] [--login-hint A] [--no-browser | --paste]
                        sign in to Google through the stored client NAME
                        (needed when several are stored) and add that Gmail
                        or Workspace account under the address Google names.
                        The sign-in page opens in the browser; --no-browser
                        prints its address instead; --paste also reads back
                        the address the browser ended on (for a browser on
                        another machine), without echoing it
  account add --graph --tenant T [--login-hint A] [--no-browser]
                        sign in to Microsoft for the directory T (a GUID or
                        a domain) and add that Exchange Online mailbox. The
                        browser page is opened unless --no-browser; the
                        address it ends on is always pasted back, because
                        the sign-in cannot end on this Mac's loopback
  account reauth <id> [--client NAME] [--no-browser | --paste]
                        sign in to a Gmail account again (when the window
                        says to, or to enable instant mail on an account
                        signed in before it), keeping its mail; --client
                        moves it to another stored client. On a Microsoft
                        account the tenant is kept and only the address
                        is pasted back
  account list          accounts, sync state, queued actions, and whether
                        instant mail is on (push connected, polling, or a
                        Gmail account that needs `account reauth` for it);
                        Microsoft accounts are always polled
  account remove <id> [--forget-password]
  account domains <id> [<domain>...]
                        the domains any name of which the account sends
                        (typed in the From picker as any-name@domain);
                        none clears them. Not for Gmail accounts
  google-client import <file> [--name NAME] [--replace]
                        save a Google OAuth client (the JSON the Cloud console
                        downloads for a Desktop app client) in the Keychain,
                        under NAME (default: its project id); a different
                        client under a name in use is refused, and --replace
                        replaces one only while no account uses it
  google-client list    the stored clients and the accounts using each
  google-client remove <name>
                        forget a client no account uses

Mail
  sync [--verify] [--once]
                        send queued actions, then fetch what changed, pass
                        after pass until nothing is left (--once: one pass,
                        at most a minute of pulling); with --verify also
                        compare everything with the server
  flush                 send queued actions only
  watch [--interval S] [--no-push] [--for S]
                        run the app's sync loop: keep a push stream open
                        per account and print, with timestamps, what each
                        stream reports and what each pass announced as new
                        mail, until Ctrl-C (or for S seconds)
  reconvert [--all]     rebuild every message's readable text from its
                        stored originals with this build's converter;
                        --all rewrites even unchanged ones, which also
                        repairs a damaged search index
  list [inbox|junk|unseen-junk|kept|board] [-n N]
  board [-n N]          the board: pins until a date (they come down by
                        themselves after it), then pins until taken down
  show <id>             headers, readable text, numbered links
  dismiss <id>...       out of the inbox, kept forever (archive)
  trash <id>...         to Trash (the provider purges it)
  restore <id>...       back to the inbox (from Junk: tells the server it is not junk)
  junk <id>...          back to Junk (reported to the server as junk)
  keep <id>... / unkeep <id>...    flag / unflag (the Kept list)
  pin <id>... / takedown <id>...   onto the board (flag, put away) / off it
  read <id>... / unread <id>...
  search <words...> [--files] [--trash] [--from ADDRESS] [-n N]
  file <attachment-id>  download a file of a message (`show` lists their
                        ids) into the cache and print where it is

Writing
  send --from A --to B [--to C]... [--subject S] [--file F]... [--delay S]
                        send a new email; the text is read from stdin.
                        After the delay (default 0) it goes at once and
                        is never sent twice; until then `outbox cancel`
                        takes it back
  reply <id> [--from A] [--file F]... [--delay S]
                        reply to a message (From: the address it was sent
                        to, To: its sender, \"Re: \" subject); the text is
                        read from stdin; a reply to mail on the mat puts
                        it away
  senders               the addresses and domains you can send from
  outbox [cancel <entry> | discard <entry>]
                        sends and unsubscribes, waiting or done (kept a
                        week), then the drafts of sends that did not go
                        out, kept until the app or `discard` lets them go;
                        cancel takes one back while it waits
  unsubscribe <id> [--delay S]
                        one-click unsubscribe from a junk message's sender
                        (only when trustworthy); the message is erased

Measurement
  stats                 counts and store size, with and without originals
  bench [--runs N]      search, list, dismiss and cold-start latency
  export-eval <file>    every message's originals as JSON Lines for
                        doormat-text's eval harness

Actions apply at once locally and reach the server at the next sync or
flush. Sync, flush, reconvert and account changes wait while another sync
runs on the database (Ctrl-C or --no-wait to give up). The database is ~/Library/Application Support/Doormat/doormat.db
unless --db or DOORMAT_DB says otherwise. Passwords and Google sign-ins
live in the default keychain (service \"doormat\", account = the address;
each Google client under \"google-client:<name>\"); DOORMAT_KEYCHAIN names
another keychain file.";

/// A command-line error: the message, and whether to show the usage.
struct Fail {
    message: String,
    usage: bool,
}

impl<E: std::fmt::Display> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail {
            message: e.to_string(),
            usage: false,
        }
    }
}

fn usage(message: impl Into<String>) -> Fail {
    Fail {
        message: message.into(),
        usage: true,
    }
}

type Res<T = ()> = Result<T, Fail>;

/// The arguments after the global options, consumed front to back.
struct Args {
    rest: Vec<String>,
}

impl Args {
    fn next(&mut self) -> Option<String> {
        (!self.rest.is_empty()).then(|| self.rest.remove(0))
    }

    /// Removes `--name` and reports whether it was there.
    fn flag(&mut self, name: &str) -> bool {
        let before = self.rest.len();
        self.rest.retain(|a| a != name);
        self.rest.len() != before
    }

    /// Removes `--name VALUE` (or `--name=VALUE`) and returns the value.
    fn value(&mut self, name: &str) -> Res<Option<String>> {
        let prefix = format!("{name}=");
        if let Some(i) = self.rest.iter().position(|a| a.starts_with(&prefix)) {
            return Ok(Some(self.rest.remove(i)[prefix.len()..].to_owned()));
        }
        let Some(i) = self.rest.iter().position(|a| a == name) else {
            return Ok(None);
        };
        if i + 1 >= self.rest.len() {
            return Err(usage(format!("{name} needs a value")));
        }
        self.rest.remove(i);
        Ok(Some(self.rest.remove(i)))
    }

    fn number(&mut self, name: &str, default: u32) -> Res<u32> {
        match self.value(name)? {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| usage(format!("{name} needs a number"))),
        }
    }

    fn done(&self) -> Res {
        match self.rest.first() {
            None => Ok(()),
            Some(a) => Err(usage(format!("unexpected argument {a:?}"))),
        }
    }

    fn ids(&mut self) -> Res<Vec<i64>> {
        let ids: Vec<i64> = self
            .rest
            .drain(..)
            .map(|a| a.parse().map_err(|_| usage(format!("{a:?} is not a message id"))))
            .collect::<Res<_>>()?;
        if ids.is_empty() {
            return Err(usage("which message? give its id"));
        }
        Ok(ids)
    }
}

fn default_db() -> PathBuf {
    if let Some(p) = std::env::var_os("DOORMAT_DB").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library/Application Support/Doormat/doormat.db")
}

fn main() -> ExitCode {
    let started = Instant::now();
    let mut args = Args {
        rest: std::env::args().skip(1).collect(),
    };
    let result = (|| -> Res {
        let db = match args.value("--db")? {
            Some(p) => PathBuf::from(p),
            None => default_db(),
        };
        if args.flag("--help") || args.flag("-h") {
            println!("{USAGE}");
            return Ok(());
        }
        let Some(command) = args.next() else {
            println!("{USAGE}");
            return Ok(());
        };
        run(&command, &mut args, &db, started)
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            eprintln!("doormat: {}", out::line(&f.message));
            if f.usage {
                eprintln!("Run `doormat --help` for usage.");
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

/// The keychain passwords come from: DOORMAT_KEYCHAIN names a keychain file
/// to use instead of the default one, so development runs never touch the
/// login keychain.
fn keychain() -> KeychainSecrets {
    match std::env::var_os("DOORMAT_KEYCHAIN").filter(|p| !p.is_empty()) {
        Some(file) => KeychainSecrets::with("doormat", Some(PathBuf::from(file))),
        None => KeychainSecrets::new(),
    }
}

fn run(command: &str, args: &mut Args, db: &PathBuf, started: Instant) -> Res {
    if let Some(url) = test_gmail_api() {
        // Lets the fake's API and its client file's loopback endpoints in.
        doormat_core::google::allow_loopback_for_tests();
        eprintln!("note: debug build, Gmail API at {} (DOORMAT_TEST_GMAIL_API)", out::line(&url));
    }
    let open = || Doormat::open_with_secrets(db, Box::new(keychain())).map_err(Fail::from);
    match command {
        "help" => {
            println!("{USAGE}");
            Ok(())
        }
        "account" => {
            let wait = !args.flag("--no-wait");
            account(args, &open()?, wait)
        }
        "google-client" => google_client(args, db),
        "sync" => {
            let verify = args.flag("--verify");
            let once = args.flag("--once");
            let wait = !args.flag("--no-wait");
            args.done()?;
            sync(&open()?, verify, wait, once)
        }
        "watch" => {
            let interval = args.number("--interval", 60)?;
            let push = !args.flag("--no-push");
            let run_for = args.value("--for")?.map(|v| v.parse::<u64>()).transpose().map_err(|_| usage("--for takes seconds"))?;
            args.done()?;
            let secrets: std::sync::Arc<dyn doormat_core::SecretStore> = std::sync::Arc::new(keychain());
            watch::watch(
                db,
                secrets,
                std::time::Duration::from_secs(u64::from(interval)),
                push,
                run_for.map(std::time::Duration::from_secs),
            )
        }
        "flush" => {
            let wait = !args.flag("--no-wait");
            args.done()?;
            let core = open()?;
            report_outcomes(&waiting(wait, || core.flush())?, "flush")
        }
        "reconvert" => {
            let wait = !args.flag("--no-wait");
            let all = args.flag("--all");
            args.done()?;
            let core = open()?;
            let r = waiting(wait, || core.reconvert(all))?;
            println!(
                "reconverted {} messages with converter version {}: {} {} in {:.2} s",
                r.examined,
                r.version,
                r.changed,
                if all { "rewritten" } else { "changed" },
                r.duration.as_secs_f64()
            );
            if r.need_refetch > 0 {
                println!("{} messages have no stored originals and need a refetch to be rebuilt", r.need_refetch);
            }
            Ok(())
        }
        "list" => {
            let n = args.number("-n", 50)?;
            let list = match args.next().as_deref() {
                None | Some("inbox") => MailList::Inbox,
                Some("junk") => MailList::Junk,
                Some("unseen-junk") => MailList::UnseenJunk,
                Some("kept") => MailList::Kept,
                Some("board") => MailList::Board,
                Some(other) => {
                    return Err(usage(format!("no list called {other:?} (inbox, junk, unseen-junk, kept, board)")));
                }
            };
            args.done()?;
            list_cmd(&open()?, list, n)
        }
        "show" => {
            let ids = args.ids()?;
            show(&open()?, &ids)
        }
        "board" => {
            let n = args.number("-n", 50)?;
            args.done()?;
            board(&open()?, n)
        }
        "send" => {
            let wait = !args.flag("--no-wait");
            let from = args.value("--from")?;
            let mut to = Vec::new();
            while let Some(t) = args.value("--to")? {
                to.push(t);
            }
            let subject = args.value("--subject")?.unwrap_or_default();
            let files = file_args(args)?;
            let delay = args.number("--delay", 0)?;
            args.done()?;
            let draft = doormat_core::Draft {
                reply_to: None,
                from,
                from_is_arrival: false,
                account: None,
                to,
                subject,
                text: read_text()?,
                files,
            };
            let core = open()?;
            let id = core.queue_send(&draft, std::time::Duration::from_secs(u64::from(delay)))?;
            send_now(&core, id, delay, wait)
        }
        "reply" => {
            let wait = !args.flag("--no-wait");
            let from = args.value("--from")?;
            let files = file_args(args)?;
            let delay = args.number("--delay", 0)?;
            let ids = args.ids()?;
            let [id] = ids[..] else {
                return Err(usage("reply to one message at a time"));
            };
            let core = open()?;
            let mut draft = core.reply_draft(id)?;
            if let Some(f) = from {
                draft.from = Some(f);
                draft.from_is_arrival = false;
            }
            let Some(sender) = draft.from.clone() else {
                return Err(usage(
                    "who is it from? none of its addresses is one you send from; give --from (see `doormat senders`)",
                ));
            };
            draft.files = files;
            draft.text = read_text()?;
            eprintln!(
                "From: {}{}\nTo: {}\nSubject: {}",
                out::line(&sender),
                if draft.from_is_arrival { " (the address it was sent to)" } else { "" },
                out::line(&draft.to.join(", ")),
                out::line(&draft.subject)
            );
            let entry = core.queue_send(&draft, std::time::Duration::from_secs(u64::from(delay)))?;
            // As in the window: a reply to a letter on the mat puts it away.
            if core.local().put_away_if_waiting(id)?.is_some() {
                eprintln!("letter {id} put away");
            }
            send_now(&core, entry, delay, wait)
        }
        "senders" => {
            args.done()?;
            let c = open()?.senders()?;
            for a in &c.addresses {
                let kind = match a.kind {
                    doormat_core::SenderKind::Account => "account",
                    doormat_core::SenderKind::Identity => "identity",
                    doormat_core::SenderKind::Arrival => "mail arrived at it",
                };
                println!("{}  ({kind}, sent by {})", out::line(&a.address), out::line(&a.account_address));
            }
            for d in &c.domains {
                println!("any-name@{}  (account {})", out::line(&d.domain), d.account_id);
            }
            if c.addresses.is_empty() {
                println!("no accounts yet");
            }
            Ok(())
        }
        "outbox" => {
            let core = open()?;
            match args.next().as_deref() {
                None => {
                    args.done()?;
                    outbox(&core)
                }
                Some("cancel") => {
                    let ids = args.ids()?;
                    for id in ids {
                        if core.cancel_outgoing(id)? {
                            println!("outbox entry {id} taken back; nothing was sent; its draft is kept (`doormat outbox`)");
                        } else {
                            println!("outbox entry {id} is already on its way or done; it cannot be taken back");
                        }
                    }
                    Ok(())
                }
                Some("discard") => {
                    let ids = args.ids()?;
                    for id in ids {
                        if core.discard_outgoing(id)? {
                            println!("outbox entry {id}: its draft is let go");
                        } else {
                            println!("outbox entry {id} is not a send that failed or was taken back");
                        }
                    }
                    Ok(())
                }
                Some(other) => Err(usage(format!("unknown outbox command {other:?}"))),
            }
        }
        "unsubscribe" => {
            let wait = !args.flag("--no-wait");
            let delay = args.number("--delay", 0)?;
            let ids = args.ids()?;
            let [id] = ids[..] else {
                return Err(usage("unsubscribe from one message's sender at a time"));
            };
            let core = open()?;
            let entry = core.queue_unsubscribe(id, std::time::Duration::from_secs(u64::from(delay)))?;
            eprintln!("message {id} erased");
            send_now(&core, entry, delay, wait)
        }
        "file" => {
            let wait = !args.flag("--no-wait");
            let id: i64 = args
                .next()
                .and_then(|a| a.parse().ok())
                .ok_or_else(|| usage("file needs an attachment id (`doormat show <message>` lists them)"))?;
            args.done()?;
            let core = open()?;
            if let Some(dir) = std::env::var_os("DOORMAT_CACHES").filter(|d| !d.is_empty()) {
                core.set_caches_dir(PathBuf::from(dir))?;
            }
            let path = waiting(wait, || match core.fetch_file(id) {
                Err(doormat_core::CoreError::Invalid(why)) => Err(doormat_core::CoreError::Invalid(why)),
                other => other,
            })?;
            println!("{}", path.display());
            Ok(())
        }
        "dismiss" | "trash" | "restore" | "junk" | "keep" | "unkeep" | "pin" | "take-down" | "takedown" | "read"
        | "unread" => {
            let action = match command {
                "dismiss" => UserAction::Dismiss,
                "trash" => UserAction::Trash,
                "restore" => UserAction::Restore,
                "junk" => UserAction::Junk,
                "keep" => UserAction::Keep,
                "unkeep" => UserAction::Unkeep,
                "pin" => UserAction::Pin,
                "take-down" | "takedown" => UserAction::TakeDown,
                "read" => UserAction::MarkSeen,
                _ => UserAction::MarkUnseen,
            };
            let ids = args.ids()?;
            // All or none: one transaction, refused whole if any id is unknown.
            open()?.apply_all(&ids, action)?;
            let what = match action {
                UserAction::Dismiss => "dismissed",
                UserAction::Trash => "moved to Trash",
                UserAction::Restore => "restored to the inbox",
                UserAction::Junk => "moved to Junk",
                UserAction::Keep => "kept",
                UserAction::Unkeep => "no longer kept",
                UserAction::Pin => "pinned to the board",
                UserAction::TakeDown => "taken down and put away",
                UserAction::MarkSeen => "marked read",
                UserAction::MarkUnseen => "marked unread",
            };
            let list: Vec<String> = ids.iter().map(i64::to_string).collect();
            let noun = if ids.len() == 1 { "message" } else { "messages" };
            println!("{noun} {} {what}; the server hears of it at the next sync", list.join(", "));
            Ok(())
        }
        "search" => {
            let files = args.flag("--files");
            let trash = args.flag("--trash");
            let from = args.value("--from")?;
            let n = args.number("-n", 50)?;
            let words: Vec<String> = args.rest.drain(..).collect();
            if words.is_empty() && !files {
                return Err(usage("search for what?"));
            }
            let options = doormat_core::SearchOptions { include_trash: trash, sender: from };
            search(&open()?, &words.join(" "), files, &options, n)
        }
        "stats" => {
            args.done()?;
            bench::stats(&open()?)
        }
        "bench" => {
            let runs = args.number("--runs", 20)?.max(1);
            args.done()?;
            bench::bench(&open()?, db, runs as usize)
        }
        "bench-cold" => {
            // Internal, spawned by `bench`: open and list once, then report
            // the time since this process's main started.
            let core = open()?;
            core.list(MailList::Inbox, 50, None)?;
            println!("{}", started.elapsed().as_micros());
            Ok(())
        }
        "export-eval" => {
            let path = args.next().ok_or_else(|| usage("export-eval needs an output file"))?;
            args.done()?;
            bench::export_eval(&open()?, &PathBuf::from(path))
        }
        other => Err(usage(format!("unknown command {other:?}"))),
    }
}

/// Runs a call that needs the single-syncer lock. If another sync holds it
/// (the app, or another terminal), says so once and tries again every
/// quarter second until it is free; Ctrl-C gives up, and so does `wait`
/// false (`--no-wait`).
fn waiting<T>(wait: bool, mut call: impl FnMut() -> doormat_core::CoreResult<T>) -> Res<T> {
    let mut told = false;
    loop {
        match call() {
            Err(doormat_core::CoreError::Busy) if wait => {
                if !told {
                    eprintln!("another sync is running on this database; waiting for it (Ctrl-C to give up)");
                    told = true;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err(doormat_core::CoreError::Busy) => {
                return Err(Fail::from("another sync is running on this database; try again later"));
            }
            other => return other.map_err(Fail::from),
        }
    }
}

fn read_password(address: &str) -> Res<Secret> {
    let mut password = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("Password for {address}: "))?
    } else {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    };
    // Only the line end the terminal or `echo` added; a password may well
    // begin or end with a space.
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    if password.is_empty() {
        return Err(usage("no password given"));
    }
    Ok(Secret::new(password))
}

/// The Gmail API address a debug build points new Gmail accounts at, from
/// `DOORMAT_TEST_GMAIL_API` (a fake server on the loopback address, for
/// testing the CLI). A release build ignores it: Gmail accounts talk to
/// Google only. Even in a debug build the Gmail backend refuses any
/// address that is neither Google's nor loopback.
fn test_gmail_api() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("DOORMAT_TEST_GMAIL_API").ok().filter(|u| !u.trim().is_empty())
}

/// The Graph API address a debug build points new Microsoft accounts at,
/// from `DOORMAT_TEST_GRAPH_API`; a release build ignores it.
fn test_graph_api() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("DOORMAT_TEST_GRAPH_API").ok().filter(|u| !u.trim().is_empty())
}

/// What the owner pastes back in `--paste`: one line, read without echo
/// on a terminal (it carries the authorization code), as typed otherwise.
fn read_pasted() -> std::io::Result<String> {
    if std::io::stdin().is_terminal() {
        rpassword::read_password()
    } else {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line)?;
        Ok(line)
    }
}

/// How the Google sign-in page is shown and the code comes back, from
/// `--no-browser` and `--paste`.
fn sign_in_mode(args: &mut Args) -> Res<SignInMode> {
    let print = args.flag("--no-browser");
    let paste = args.flag("--paste");
    Ok(match (print, paste) {
        (true, true) => return Err(usage("--no-browser and --paste are alternatives")),
        (false, true) => SignInMode::Paste(Box::new(read_pasted)),
        (true, false) => SignInMode::Print,
        (false, false) => SignInMode::Browser(Box::new(|url: &str| {
            let status = std::process::Command::new("/usr/bin/open").arg(url).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other("open failed"))
            }
        })),
    })
}

/// Signs in to Google with the client in the keychain. What the owner must
/// see goes to standard error; codes and tokens never do.
fn google_sign_in(client: Option<&str>, login_hint: Option<&str>, mode: SignInMode) -> Res<SignedIn> {
    let show = Box::new(|text: &str| eprintln!("{text}"));
    let signed = doormat_core::google::sign_in(&keychain(), client, login_hint, mode, show)?;
    eprintln!("signed in to Google through the client {}", out::line(&signed.client));
    Ok(signed)
}

/// Signs in to Microsoft for `tenant`. The Graph sign-in has no loopback
/// redirect (the client is Microsoft's own, its redirect is Microsoft's),
/// so the owner pastes the address the browser ends on, and `--no-browser`
/// only decides whether a browser is opened at all.
fn microsoft_sign_in(tenant: &str, login_hint: Option<&str>, open: bool) -> Res<doormat_core::microsoft::SignedIn> {
    let show = Box::new(|text: &str| eprintln!("{text}"));
    let opener: Option<doormat_core::microsoft::Opener> = if open {
        Some(Box::new(|url: &str| {
            let status = std::process::Command::new("/usr/bin/open").arg(url).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other("open failed"))
            }
        }))
    } else {
        None
    };
    Ok(doormat_core::microsoft::sign_in(
        tenant,
        login_hint,
        opener,
        Box::new(read_pasted),
        show,
    )?)
}

/// `google-client import | list | remove`. The clients live in the
/// keychain; which accounts use each comes from the database.
fn google_client(args: &mut Args, db: &PathBuf) -> Res {
    let open = || Doormat::open_with_secrets(db, Box::new(keychain())).map_err(Fail::from);
    match args.next().as_deref() {
        Some("import") => {
            let name = args.value("--name")?;
            let replace = args.flag("--replace");
            let file = args.next().ok_or_else(|| usage("google-client import needs the client file"))?;
            args.done()?;
            let json = std::fs::read_to_string(&file).map_err(|e| Fail::from(format!("cannot read {file}: {e}")))?;
            let c = open()?.import_google_client(&json, name.as_deref(), replace)?;
            println!(
                "saved the Google OAuth client {} ({}) in the keychain; its secret is not shown",
                out::line(&c.name),
                out::line(&c.client.client_id)
            );
            Ok(())
        }
        Some("list") | None => {
            args.done()?;
            let clients = open()?.google_clients()?;
            if clients.is_empty() {
                println!("no Google clients; import one with `doormat google-client import <file>`");
            }
            for (c, users) in clients {
                println!(
                    "{}  {}  project {}  used by: {}",
                    out::line(&c.name),
                    out::line(&c.client.client_id),
                    out::line(c.client.project_id.as_deref().unwrap_or("-")),
                    if users.is_empty() { "no account".to_owned() } else { out::line(&users.join(", ")) }
                );
            }
            Ok(())
        }
        Some("remove") => {
            let name = args.next().ok_or_else(|| usage("google-client remove needs a client name"))?;
            args.done()?;
            open()?.remove_google_client(&name)?;
            println!("removed the Google client {}", out::line(&name));
            Ok(())
        }
        Some(other) => Err(usage(format!("unknown google-client command {other:?}"))),
    }
}

fn account(args: &mut Args, core: &Doormat, wait: bool) -> Res {
    match args.next().as_deref() {
        Some("add") if args.flag("--graph") => {
            let tenant = args.value("--tenant")?.ok_or_else(|| {
                usage("account add --graph needs --tenant (the directory GUID or domain the account signs in to)")
            })?;
            let hint = args.value("--login-hint")?;
            let url = test_graph_api().unwrap_or_default();
            let open = !args.flag("--no-browser");
            args.done()?;
            let signed = microsoft_sign_in(&tenant, hint.as_deref(), open)?;
            let setup = AccountSetup {
                kind: AccountKind::Graph,
                address: hint.clone().unwrap_or_default(),
                server_url: url,
                google_client: Some(tenant.clone()),
            };
            let info = waiting(wait, || core.add_account(setup.clone(), SecretSource::New(signed.refresh_token.clone())))?;
            if let Some(h) = hint.filter(|h| !h.eq_ignore_ascii_case(&info.address)) {
                eprintln!("note: you signed in as {}, not {}", out::line(&info.address), out::line(&h));
            }
            println!(
                "added Microsoft account {} ({}); run `doormat sync` to fetch its mail",
                info.id,
                out::line(&info.address)
            );
            println!("its mail arrives on the sync timer: Graph has no push the Mac can hear");
            Ok(())
        }
        Some("add") if args.flag("--gmail") => {
            let hint = args.value("--login-hint")?;
            // Google's API only; a debug build may point at a loopback fake.
            let url = test_gmail_api().unwrap_or_default();
            let client = args.value("--client")?;
            let mode = sign_in_mode(args)?;
            args.done()?;
            let signed = google_sign_in(client.as_deref(), hint.as_deref(), mode)?;
            let setup = AccountSetup {
                kind: AccountKind::Gmail,
                address: hint.clone().unwrap_or_default(),
                server_url: url,
                google_client: Some(signed.client.clone()),
            };
            let info = waiting(wait, || core.add_account(setup.clone(), SecretSource::New(signed.refresh_token.clone())))?;
            if let Some(h) = hint.filter(|h| !h.eq_ignore_ascii_case(&info.address)) {
                eprintln!("note: you signed in as {}, not {}", out::line(&info.address), out::line(&h));
            }
            println!(
                "added Gmail account {} ({}); run `doormat sync` to fetch its mail",
                info.id,
                out::line(&info.address)
            );
            println!("{}", instant_mail_note(&signed));
            Ok(())
        }
        Some("reauth") => {
            let client = args.value("--client")?;
            let mode = sign_in_mode(args)?;
            let id: i64 = args
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| usage("account reauth needs an account id"))?;
            args.done()?;
            let account = core
                .accounts()?
                .into_iter()
                .find(|a| a.id == id)
                .ok_or_else(|| Fail::from(format!("no account with id {id}")))?;
            if account.kind == AccountKind::Graph {
                // The tenant is the account's own: it is not a choice.
                let tenant = account.oauth_client.clone().unwrap_or_default();
                let open = !args.flag("--no-browser");
                let signed = microsoft_sign_in(&tenant, Some(&account.address), open)?;
                let info = waiting(wait, || core.sign_in_again(id, signed.refresh_token.clone(), None))?;
                println!("signed in again to {}; its mail is kept", out::line(&info.address));
                return Ok(());
            }
            let client = client.or(account.oauth_client);
            let signed = google_sign_in(client.as_deref(), Some(&account.address), mode)?;
            let info = waiting(wait, || core.sign_in_again(id, signed.refresh_token.clone(), Some(&signed.client)))?;
            println!(
                "signed in again to {} through the client {}; its mail is kept",
                out::line(&info.address),
                out::line(&signed.client)
            );
            println!("{}", instant_mail_note(&signed));
            Ok(())
        }
        Some("add") => {
            let address = args.value("--address")?.ok_or_else(|| usage("account add needs --address"))?;
            let url = args.value("--url")?.ok_or_else(|| usage("account add needs --url"))?;
            let existing = args.flag("--keychain-existing");
            args.done()?;
            let secret = if existing {
                SecretSource::Existing
            } else {
                SecretSource::New(read_password(&address)?)
            };
            let setup = AccountSetup {
                kind: AccountKind::Jmap,
                address,
                server_url: url,
                google_client: None,
            };
            let info = waiting(wait, || core.add_account(setup.clone(), secret.clone()))?;
            println!(
                "added account {} ({}); run `doormat sync` to fetch its mail",
                info.id, out::line(&info.address)
            );
            Ok(())
        }
        Some("list") | None => {
            args.done()?;
            let accounts = core.accounts()?;
            let instant = core.instant_mail()?;
            if accounts.is_empty() {
                println!("no accounts; add one with `doormat account add --address A --url U` (JMAP) or `doormat account add --gmail`");
            }
            for a in accounts {
                let mut notes = Vec::new();
                notes.push(if a.synced { "synced".to_owned() } else { "never synced".to_owned() });
                if let Some(c) = &a.oauth_client {
                    notes.push(match a.kind {
                        AccountKind::Graph => format!("tenant {c}"),
                        _ => format!("Google client {c}"),
                    });
                }
                if a.relisting {
                    notes.push("full relisting under way".into());
                }
                if a.pending_actions > 0 {
                    notes.push(format!("{} action(s) queued", a.pending_actions));
                }
                if a.failing_actions > 0 {
                    notes.push(format!("{} refused so far", a.failing_actions));
                }
                if a.unfetched > 0 {
                    notes.push(format!("{} message(s) not fetchable yet", a.unfetched));
                }
                if let Some((_, state)) = instant.iter().find(|(id, _)| *id == a.id) {
                    notes.push(instant_mail_line(a.id, state));
                }
                println!(
                    "{:>3}  {:<5} {}  {}  ({})",
                    a.id,
                    a.kind.as_str(),
                    out::line(&a.address),
                    out::line(a.server_url.as_deref().unwrap_or("-")),
                    notes.join(", ")
                );
            }
            Ok(())
        }
        Some("domains") => {
            let id: i64 = args
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| usage("account domains needs an account id"))?;
            let domains: Vec<String> = args.rest.drain(..).collect();
            let set = core.set_send_domains(id, &domains)?;
            if set.is_empty() {
                println!("account {id} sends from its own addresses only");
            } else {
                println!("account {id} sends any name at: {}", out::line(&set.join(", ")));
            }
            Ok(())
        }
        Some("remove") => {
            let forget = args.flag("--forget-password");
            let id: i64 = args
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| usage("account remove needs an account id"))?;
            args.done()?;
            waiting(wait, || core.remove_account(id, forget))?;
            println!("removed account {id} and its local mail{}", if forget { " and password" } else { "" });
            Ok(())
        }
        Some(other) => Err(usage(format!("unknown account command {other:?}"))),
    }
}

/// What `account list` says about an account's instant mail.
fn instant_mail_line(id: i64, state: &InstantMail) -> String {
    match state {
        InstantMail::Connected { since } => {
            let secs = since.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            format!("instant mail on: push connected since {}", out::long_date(secs))
        }
        InstantMail::Reconnecting { reason } if reason.is_empty() => "instant mail: push connecting".into(),
        InstantMail::Reconnecting { reason } => format!("instant mail: push reconnecting ({})", out::line(reason)),
        InstantMail::Polling { reason } => format!("polling: {}", out::line(reason)),
        InstantMail::NeedsSignIn => {
            format!("polling: needs `doormat account reauth {id}` to enable instant mail")
        }
        InstantMail::NotRunning => "instant mail available while the app (or `doormat watch`) runs".into(),
    }
}

/// What a finished Google sign-in means for instant mail.
fn instant_mail_note(signed: &SignedIn) -> &'static str {
    if signed.grants_imap() {
        "instant mail is on for it: the app holds an IMAP IDLE connection that wakes its sync"
    } else {
        "Google did not grant full mail access, so instant mail is off for it and it is polled; \
         run `doormat account reauth <id>` and allow it to enable instant mail"
    }
}

fn pass_line(r: &PassReport) -> String {
    let secs = r.duration.as_secs_f64();
    let rate = if secs > 0.0 { (r.added + r.updated) as f64 / secs } else { 0.0 };
    let mut line = format!(
        "{} added, {} updated, {} removed, {} action(s) sent in {secs:.2} s ({rate:.0} messages/s)",
        r.added, r.updated, r.removed, r.actions_sent
    );
    if r.actions_gone > 0 {
        line.push_str(&format!("; {} action(s) for mail already gone", r.actions_gone));
    }
    if r.actions_deferred > 0 {
        line.push_str(&format!("; {} action(s) refused, retried later", r.actions_deferred));
    }
    if r.actions_refused > 0 {
        line.push_str(&format!(
            "; {} action(s) refused by the server for good, dropped, and the message shown as the server has it",
            r.actions_refused
        ));
    }
    if r.verified {
        line.push_str("; full listing checked against the server");
    }
    if r.relisted {
        line.push_str("; cursor expired, account relisted");
    }
    if r.unfetched > 0 {
        line.push_str(&format!("; {} message(s) not fetchable, retried next sync", r.unfetched));
    }
    if r.unconfirmed > 0 {
        line.push_str(&format!(
            "; {} local message(s) could not be checked against the server, retried next sync",
            r.unconfirmed
        ));
    }
    if let Some(e) = &r.retry_error {
        line.push_str(&format!("; retrying earlier unfetched mail failed: {e}"));
    }
    if r.more {
        line.push_str("; more to come, continuing");
    }
    line
}

fn report_outcomes(outcomes: &[SyncOutcome], what: &str) -> Res {
    if outcomes.is_empty() {
        println!("nothing to {what}");
    }
    let mut failed = false;
    for o in outcomes {
        match &o.result {
            Ok(r) => println!("{}: {}", out::line(&o.address), out::line(&pass_line(r))),
            Err(e) => {
                failed = true;
                let hint = match (e.kind, e.needs_attention) {
                    (doormat_core::ErrorKind::SignInAgain, _) => {
                        format!(" (sign in again: `doormat account reauth {}`)", o.account_id)
                    }
                    (_, true) => " (needs your attention: check the password or the URL)".to_owned(),
                    _ => String::new(),
                };
                eprintln!("{}: {what} failed: {}{hint}", out::line(&o.address), out::line(&e.message));
            }
        }
    }
    if failed {
        Err(Fail {
            message: format!("{what} did not complete for every account"),
            usage: false,
        })
    } else {
        Ok(())
    }
}

fn sync(core: &Doormat, verify: bool, wait: bool, once: bool) -> Res {
    if core.accounts()?.is_empty() {
        return Err(usage("no accounts yet; add one with `doormat account add`"));
    }
    // A pass stops at its pull budget when there is much to fetch (a first
    // sync of a large Gmail mailbox, paced by Google's quota); go on until
    // no account has more.
    let outcome = loop {
        let outcomes = waiting(wait, || core.sync())?;
        let more = outcomes.iter().any(|o| o.result.as_ref().is_ok_and(|r| r.more));
        let outcome = report_outcomes(&outcomes, "sync");
        if !more || once || outcome.is_err() {
            break outcome;
        }
    };
    if verify {
        for v in waiting(wait, || core.verify())? {
            match v.result {
                Ok(r) => println!(
                    "{}: verify: server {}, local {}; fetched {} missing, removed {} extra, {} confirmed by id, {} kept for a queued action{}{} in {:.2} s",
                    out::line(&v.address),
                    r.server,
                    r.local,
                    r.fetched,
                    r.removed,
                    r.confirmed,
                    r.kept_pending,
                    if r.unfetched > 0 { format!(", {} not fetchable", r.unfetched) } else { String::new() },
                    if r.unconfirmed > 0 { format!(", {} could not be checked (kept, retried next sync)", r.unconfirmed) } else { String::new() },
                    r.duration.as_secs_f64()
                ),
                Err(e) => eprintln!("{}: verify failed: {}", out::line(&v.address), out::line(&e.message)),
            }
        }
    }
    outcome
}

fn now() -> i64 {
    doormat_core::engine::system_now()
}

fn list_cmd(core: &Doormat, list: MailList, n: u32) -> Res {
    let rows = core.list(list, n, None)?;
    let total = core.count(list)?;
    let stdout = std::io::stdout();
    let mut w = BufWriter::new(stdout.lock());
    let width = out::width();
    let idw = out::id_width(rows.iter().map(|r| r.id));
    let now = now();
    for r in &rows {
        writeln!(w, "{}", out::row(r, idw, now, width, false))?;
    }
    let name = match list {
        MailList::Inbox => "inbox",
        MailList::Junk => "junk",
        MailList::UnseenJunk => "unseen junk",
        MailList::Kept => "kept",
        MailList::Board => "the board",
    };
    if rows.is_empty() {
        writeln!(w, "{name} is empty")?;
    } else if total > rows.len() as u64 {
        writeln!(w, "({} of {total} in {name}; -n for more)", rows.len())?;
    }
    w.flush()?;
    Ok(())
}

fn search(core: &Doormat, query: &str, files: bool, options: &doormat_core::SearchOptions, n: u32) -> Res {
    let stdout = std::io::stdout();
    let mut w = BufWriter::new(stdout.lock());
    let width = out::width();
    let now = now();
    let senders = if files {
        let page = core.file_page(query, options, n, None)?;
        let idw = out::id_width(page.files.iter().map(|h| h.message.id));
        for h in &page.files {
            writeln!(w, "{}  [file {}]", out::file_row(h, idw, now, width), h.file.id)?;
        }
        if page.files.is_empty() {
            writeln!(w, "no files match")?;
        }
        page.senders
    } else {
        let page = core.search_page(query, options, n, None)?;
        let idw = out::id_width(page.hits.iter().map(|h| h.summary.id));
        for h in &page.hits {
            writeln!(w, "{}", out::row(&h.summary, idw, now, width, true))?;
            if !h.hit_line.is_empty() {
                writeln!(w, "{:idw$}  {}", "", out::cut(&out::line(&h.hit_line), width.unwrap_or(100).saturating_sub(idw + 2)))?;
            }
            if let Some(l) = &h.link {
                writeln!(w, "{:idw$}  {} -> {}", "", out::line(&l.label), out::line(&l.url))?;
            }
        }
        if page.hits.is_empty() {
            writeln!(w, "nothing matches; the start of a word is enough")?;
        }
        page.senders
    };
    if senders.len() >= 2 && options.sender.is_none() {
        let chips: Vec<String> = senders
            .iter()
            .map(|c| format!("{} {}", out::line(c.name.as_deref().unwrap_or(&c.email)), c.messages))
            .collect();
        writeln!(w, "only from (--from): {}", chips.join(" · "))?;
    }
    w.flush()?;
    Ok(())
}

/// `--file F`, as often as given.
fn file_args(args: &mut Args) -> Res<Vec<PathBuf>> {
    let mut files = Vec::new();
    while let Some(f) = args.value("--file")? {
        files.push(PathBuf::from(f));
    }
    Ok(files)
}

/// A message's text from standard input (nothing on a terminal: an empty
/// text is fine).
fn read_text() -> Res<String> {
    if std::io::stdin().is_terminal() {
        eprintln!("type the text, then Ctrl-D");
    }
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(text.replace("\r\n", "\n"))
}

/// Waits out the take-back window, then sends outbox entry `id` now (a
/// flush) and says how it went.
fn send_now(core: &Doormat, id: i64, delay: u32, wait: bool) -> Res {
    if delay > 0 {
        eprintln!("outbox entry {id}: going in {delay} s; `doormat outbox cancel {id}` takes it back until then");
        std::thread::sleep(std::time::Duration::from_secs(u64::from(delay)) + std::time::Duration::from_millis(200));
    }
    let outcomes = waiting(wait, || core.flush())?;
    let entry = core.outbox()?.into_iter().find(|e| e.id.0 == id);
    let account_error = outcomes
        .iter()
        .find_map(|o| o.result.as_ref().err().map(|e| format!("{}: {}", o.address, e.message)));
    match entry.map(|e| (e.state, e.last_error)) {
        Some((doormat_core::OutboxState::Sent, _)) => {
            println!("outbox entry {id}: sent");
            Ok(())
        }
        Some((doormat_core::OutboxState::Failed, why)) => {
            Err(Fail::from(format!("outbox entry {id}: not sent: {}", why.unwrap_or_default())))
        }
        Some((doormat_core::OutboxState::Cancelled, _)) => {
            println!("outbox entry {id}: taken back, nothing was sent");
            Ok(())
        }
        Some((_, why)) => {
            let why = why.or(account_error).unwrap_or_else(|| "not due yet".into());
            println!(
                "outbox entry {id}: not sent yet ({}); the app's sync or `doormat flush` tries again, and never sends it twice",
                out::line(&why)
            );
            Ok(())
        }
        None => Err(Fail::from(format!("outbox entry {id} is gone"))),
    }
}

fn outbox(core: &Doormat) -> Res {
    let entries = core.outbox()?;
    if entries.is_empty() {
        println!("the outbox is empty");
    }
    for e in entries {
        let state = match e.state {
            doormat_core::OutboxState::Queued => "waiting",
            doormat_core::OutboxState::Sending => "sending, outcome not known yet (looked for, never sent again)",
            doormat_core::OutboxState::Sent => "sent",
            doormat_core::OutboxState::Failed => "failed",
            doormat_core::OutboxState::Cancelled => "taken back",
        };
        let what = match e.kind {
            doormat_core::OutboxKind::Send => {
                let v: serde_json::Value = serde_json::from_str(&e.payload).unwrap_or_default();
                format!(
                    "send from {} to {}: {}",
                    v["from"].as_str().unwrap_or("?"),
                    v["to"].as_array().map(|t| t.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                    v["subject"].as_str().unwrap_or("")
                )
            }
            doormat_core::OutboxKind::Unsubscribe => {
                let v: serde_json::Value = serde_json::from_str(&e.payload).unwrap_or_default();
                format!("unsubscribe {}", v["url"].as_str().unwrap_or("?"))
            }
        };
        let mut line = format!("{:>4}  {}  {state}, {} attempt(s), due {}", e.id.0, out::line(&what), e.attempts, out::long_date(e.not_before));
        if let Some(err) = e.last_error.filter(|_| e.state != doormat_core::OutboxState::Sent) {
            line.push_str(&format!("; last: {}", out::line(&err)));
        }
        println!("{line}");
    }
    let drafts = core.unfinished_drafts()?;
    if !drafts.is_empty() {
        println!();
        println!("drafts kept from sends that did not go out (`doormat outbox discard <entry>` lets one go):");
    }
    for u in drafts {
        let d = &u.draft;
        let mut line = format!(
            "{:>4}  from {} to {}: {}",
            u.id,
            d.from.as_deref().unwrap_or("?"),
            d.to.join(", "),
            out::line(&d.subject)
        );
        if let Some(r) = d.reply_to {
            line.push_str(&format!(" (reply to {r})"));
        }
        line.push_str(&format!(", {} character(s)", d.text.chars().count()));
        for f in &d.files {
            line.push_str(&format!(", file {}", f.display()));
        }
        line.push_str(&format!("; {}", u.reason.as_deref().unwrap_or("taken back")));
        println!("{line}");
    }
    Ok(())
}

fn board(core: &Doormat, n: u32) -> Res {
    let b = core.board(n)?;
    let stdout = std::io::stdout();
    let mut w = BufWriter::new(stdout.lock());
    let width = out::width();
    let now = now();
    let idw = out::id_width(b.dated.iter().chain(&b.undated).map(|r| r.id));
    if b.dated.is_empty() && b.undated.is_empty() {
        writeln!(w, "Nothing pinned.")?;
    }
    if !b.dated.is_empty() {
        writeln!(w, "Until a date · comes down by itself")?;
        for r in &b.dated {
            let until = r.until.map(|u| format!("  until {}", out::long_date(u).split(' ').take(3).collect::<Vec<_>>().join(" "))).unwrap_or_default();
            writeln!(w, "{}{until}", out::row(r, idw, now, width.map(|x| x.saturating_sub(until.len())), false))?;
        }
    }
    if !b.undated.is_empty() {
        writeln!(w, "Until you take it down")?;
        for r in &b.undated {
            writeln!(w, "{}", out::row(r, idw, now, width, false))?;
        }
    }
    if b.inbox_count > 0 {
        writeln!(w, "({} on the mat)", b.inbox_count)?;
    }
    w.flush()?;
    Ok(())
}

/// The text with ` [n]` after each link label, and the numbered URLs.
fn numbered_links(text: &str, links: &[doormat_core::LinkView]) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len() + links.len() * 5);
    let mut urls = Vec::new();
    let mut at = 0;
    for l in links {
        let end = (l.end as usize).min(text.len());
        if end < at || !text.is_char_boundary(end) {
            continue;
        }
        out.push_str(&text[at..end]);
        urls.push(l.url.clone());
        out.push_str(&format!(" [{}]", urls.len()));
        at = end;
    }
    out.push_str(&text[at..]);
    (out, urls)
}

fn show(core: &Doormat, ids: &[i64]) -> Res {
    let stdout = std::io::stdout();
    let mut w = BufWriter::new(stdout.lock());
    for (i, id) in ids.iter().enumerate() {
        let m = core
            .message(*id)?
            .ok_or_else(|| Fail::from(format!("no message with id {id}")))?;
        if i > 0 {
            writeln!(w, "\n{}\n", "─".repeat(60))?;
        }
        let names = |p: &[doormat_core::Person]| p.iter().map(out::person).collect::<Vec<_>>().join(", ");
        writeln!(w, "From:     {}", names(&m.from))?;
        if !m.to.is_empty() {
            writeln!(w, "To:       {}", names(&m.to))?;
        }
        if !m.cc.is_empty() {
            writeln!(w, "Cc:       {}", names(&m.cc))?;
        }
        if !m.reply_to.is_empty() {
            writeln!(w, "Reply-To: {}", names(&m.reply_to))?;
        }
        writeln!(w, "Date:     {}", out::long_date(m.sent_at.unwrap_or(m.summary.received_at)))?;
        writeln!(w, "Subject:  {}", out::line(&m.summary.subject))?;
        if let Some(code) = &m.summary.code {
            writeln!(w, "Code:     {}", out::line(code))?;
        }
        let mut state = vec![out::location(m.summary.location).to_owned()];
        if m.summary.kept {
            state.push("kept".into());
        }
        if !m.summary.seen {
            state.push("unread".into());
        }
        let delivered = m
            .delivered_to
            .as_deref()
            .filter(|d| *d != m.account_address)
            .map(|d| format!(", to {}", out::line(d)))
            .unwrap_or_default();
        writeln!(w, "Account:  {}{delivered} · {}", out::line(&m.account_address), state.join(" · "))?;
        let files: Vec<String> = m
            .files
            .iter()
            .filter(|f| !f.inline)
            .map(|f| {
                format!(
                    "{} ({}, file {})",
                    f.name.as_deref().map_or_else(|| "(unnamed)".to_owned(), out::line),
                    out::size(f.size),
                    f.id
                )
            })
            .collect();
        if !files.is_empty() {
            writeln!(w, "Files:    {}", files.join(", "))?;
        }
        if m.unsubscribe.is_some() {
            writeln!(w, "Unsubscribe: trustworthy one-click (`doormat unsubscribe {id}`)")?;
        } else if m.list_unsubscribe.is_some() {
            writeln!(w, "Unsubscribe: offered by the sender, not trustworthy")?;
        }
        if !m.reasons.is_empty() {
            writeln!(
                w,
                "Junk:     {}{}",
                m.reason_source.as_deref().map(|s| format!("{}: ", out::line(s))).unwrap_or_default(),
                out::line(&m.reasons.join("; "))
            )?;
        }
        if let (doormat_core::Location::Junk, Some(r)) = (m.summary.location, &m.spam_report) {
            writeln!(w, "Spam report: {}", out::cut(&out::line(r.trim()), 300))?;
        }
        let (text, urls) = numbered_links(&m.text, &m.links);
        writeln!(w)?;
        writeln!(w, "{}", out::safe(text.trim_end(), out::Lines::Keep))?;
        if !urls.is_empty() {
            writeln!(w, "\nLinks:")?;
            let nw = urls.len().to_string().len();
            for (n, u) in urls.iter().enumerate() {
                writeln!(w, "  [{:>nw$}] {}", n + 1, out::line(u))?;
            }
        }
    }
    w.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_numbered_after_their_labels() {
        let text = "Track your parcel here or call us.";
        let links = vec![
            doormat_core::LinkView { start: 18, end: 22, url: "https://t.example/1".into() },
            doormat_core::LinkView { start: 26, end: 33, url: "tel:+380".into() },
        ];
        let (t, urls) = numbered_links(text, &links);
        assert_eq!(t, "Track your parcel here [1] or call us [2].");
        assert_eq!(urls, ["https://t.example/1", "tel:+380"]);
    }

    #[test]
    fn options_parse_in_any_position() {
        let mut a = Args { rest: vec!["x".into(), "--db=/tmp/a".into(), "-n".into(), "5".into()] };
        assert_eq!(a.value("--db").ok().flatten().as_deref(), Some("/tmp/a"));
        assert_eq!(a.number("-n", 50).ok(), Some(5));
        assert_eq!(a.next().as_deref(), Some("x"));
        assert!(a.done().is_ok());
    }
}
