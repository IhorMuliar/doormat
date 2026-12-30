//! `doormat watch`: the app's sync loop in the terminal, printing what its
//! push streams report and what each resulting pass would announce, with
//! timestamps, until interrupted (or for `--for` seconds). It never
//! acknowledges what it prints, so it cannot take an announcement from the
//! app: the app is shown the same mail when it next syncs. It is how push
//! is checked against a real server: the same loop, streams and rules the
//! app runs, with the app's observer replaced by lines on standard output.
//! Each push line names the transport: the JMAP EventSource stream, or the
//! IMAP IDLE connection that wakes a Gmail account. It starts with each
//! account's instant-mail state, so a Gmail account that needs a new
//! sign-in for it says so.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doormat_core::{
    AccountKind, Arrival, InstantMail, Local, LoopOptions, PushNotice, PushNoticeKind, SecretStore, SyncLoop,
    SyncObserver, SyncOptions, SyncState, Syncer,
};

use crate::{Res, out};

/// `HH:MM:SS.mmm` in local time.
fn stamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let l = out::local(d.as_secs() as i64);
    // Time zones are whole minutes, so the seconds are UTC's.
    format!("{:02}:{:02}:{:02}.{:03}", l.hour, l.minute, d.as_secs() % 60, d.subsec_millis())
}

/// Prints each callback as one line.
struct Printer {
    addresses: HashMap<i64, String>,
    kinds: HashMap<i64, AccountKind>,
    /// Whether the last state printed was busy, so each pass prints once
    /// as it starts and once as it ends.
    busy: Mutex<bool>,
    /// Messages already printed as new: the loop delivers them again after
    /// every pass until the app acknowledges them, which this never does.
    shown: Mutex<std::collections::HashSet<i64>>,
}

impl Printer {
    fn say(&self, at: SystemTime, what: &str, detail: &str) {
        let mut o = std::io::stdout().lock();
        let _ = writeln!(o, "{} {what:<5} {detail}", stamp(at));
        let _ = o.flush();
    }

    fn account(&self, id: i64) -> &str {
        if id == 0 {
            return "every account";
        }
        self.addresses.get(&id).map_or("?", String::as_str)
    }

    /// What carries the account's push events.
    fn transport(&self, id: i64) -> &'static str {
        match self.kinds.get(&id) {
            Some(AccountKind::Gmail) => " (IMAP IDLE)",
            Some(AccountKind::Jmap) => " (EventSource)",
            // No push the Mac can hear: the timer is the trigger.
            Some(AccountKind::Graph) => " (polled)",
            _ => "",
        }
    }
}

impl SyncObserver for Printer {
    fn changed(&self) {
        self.say(SystemTime::now(), "list", "changed");
    }

    fn state(&self, state: &SyncState) {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        if state.busy == *busy {
            return;
        }
        *busy = state.busy;
        let detail = match (&state.busy, &state.error) {
            (true, _) => "started".to_owned(),
            (false, None) => "done".to_owned(),
            (false, Some(e)) => format!("done: {}", out::line(e)),
        };
        self.say(SystemTime::now(), "sync", &detail);
    }

    fn arrived(&self, mail: &[Arrival]) {
        let at = SystemTime::now();
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        let mail: Vec<&Arrival> = mail.iter().filter(|a| shown.insert(a.summary.id)).collect();
        drop(shown);
        if mail.is_empty() {
            return;
        }
        let noun = if mail.len() == 1 { "message" } else { "messages" };
        self.say(at, "new", &format!("{} {noun}, newest first", mail.len()));
        for a in &mail {
            let m = &a.summary;
            let code = m.code.as_deref().map(|c| format!("  code {c}")).unwrap_or_default();
            self.say(
                at,
                "",
                &format!(
                    "#{} {} · {} · {}{code}",
                    m.id,
                    out::long_date(m.received_at),
                    out::sender(m),
                    out::line(&m.subject)
                ),
            );
        }
    }

    fn push(&self, notice: &PushNotice) {
        let who = format!("{}{}", self.account(notice.account_id), self.transport(notice.account_id));
        let what = match &notice.kind {
            PushNoticeKind::Connected => "connected".to_owned(),
            PushNoticeKind::Changed => "change on the server".to_owned(),
            PushNoticeKind::Lost { reason, retry_in } => {
                format!("reconnecting in {:.1} s: {}", retry_in.as_secs_f64(), out::line(reason))
            }
            PushNoticeKind::GaveUp { reason, retry_in } => format!(
                "gave up: {}; polling, next try {}",
                out::line(reason),
                match retry_in {
                    Some(d) => format!("in {} min", d.as_secs().div_ceil(60)),
                    None => "after the account syncs again".to_owned(),
                }
            ),
            PushNoticeKind::Kicked => "sync asked for: checking connections".to_owned(),
            PushNoticeKind::NetworkChanged => "network changed: checking connections".to_owned(),
        };
        self.say(notice.at, "push", &format!("{who}: {what}"));
    }
}

/// Runs the loop on `db` until the process is interrupted, or for `run_for`.
pub fn watch(
    db: &Path,
    secrets: Arc<dyn SecretStore>,
    interval: Duration,
    push: bool,
    run_for: Option<Duration>,
) -> Res {
    let local = Local::open(db)?;
    let accounts = local.accounts()?;
    let printer = Arc::new(Printer {
        addresses: accounts.iter().map(|a| (a.id, a.address.clone())).collect(),
        kinds: accounts.iter().map(|a| (a.id, a.kind)).collect(),
        busy: Mutex::new(false),
        shown: Mutex::default(),
    });
    let mut syncer = Syncer::new(&local, secrets, SyncOptions::default());
    for (id, state) in syncer.instant_mail()? {
        if state == InstantMail::NeedsSignIn {
            printer.say(
                SystemTime::now(),
                "push",
                &format!(
                    "{}: polled; its sign-in predates instant mail: run `doormat account reauth {id}` to enable it",
                    printer.account(id)
                ),
            );
        }
    }
    let options = LoopOptions {
        interval,
        push,
        ..LoopOptions::default()
    };
    printer.say(
        SystemTime::now(),
        "watch",
        &format!(
            "{} with push {}, timer {} s ({} s while every account's stream is open); Ctrl-C to stop",
            db.display(),
            if push { "on" } else { "off" },
            options.clamped().interval.as_secs(),
            options.clamped().push_interval.as_secs(),
        ),
    );
    let running = SyncLoop::start(syncer, printer.clone(), options)?;
    match run_for {
        Some(d) => {
            std::thread::sleep(d);
            running.stop();
            printer.say(SystemTime::now(), "watch", "stopped");
        }
        None => loop {
            std::thread::park();
        },
    }
    Ok(())
}
