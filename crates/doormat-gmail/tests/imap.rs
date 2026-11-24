//! The instant-mail connection against the fake IMAP server (and the fake
//! token endpoint): what it sends, what a change looks like, the IDLE
//! renewal, dead and closing connections, every refusal, a token that
//! lapses between connections, and hostile untagged data. No Google
//! account is involved.

mod fake;

use std::time::{Duration, Instant};

use doormat_gmail::{GmailBackend, GoogleClient, ImapTiming, MODIFY_SCOPE, SCOPE};
use doormat_model::{Backend, BackendError, BackendResult, PushEvent, PushStream};
use fake::Fake;
use fake::imap::{IMAP_DISABLED, INVALID_CREDENTIALS, ImapFake, TOO_MANY};

const ME: &str = "me@gmail.com";

fn timing() -> ImapTiming {
    ImapTiming {
        reidle: Duration::from_secs(60),
        command: Duration::from_millis(500),
        echo: Duration::from_millis(200),
        min_session: Duration::from_secs(600),
    }
}

fn client(f: &Fake) -> GoogleClient {
    GoogleClient::from_google_json(&f.client_json()).unwrap()
}

fn backend(api: &Fake, scope: Option<&str>) -> GmailBackend {
    GmailBackend::builder(client(api), "rt-initial")
        .api_base(&api.url)
        .push_address(ME)
        .granted_scope(scope.map(str::to_owned))
        .build()
        .unwrap()
}

/// A mailbox, its IMAP server routed with `t`, and a stream for it.
fn world(t: ImapTiming) -> (Fake, ImapFake, Box<dyn PushStream>) {
    let api = Fake::start(ME);
    let imap = ImapFake::start();
    imap.serve(&api, Some(t));
    let stream = backend(&api, Some(SCOPE)).push().expect("the grant covers IMAP");
    (api, imap, stream)
}

async fn next(s: &mut Box<dyn PushStream>, within: Duration) -> Option<BackendResult<PushEvent>> {
    tokio::time::timeout(within, s.next()).await.ok()
}

async fn expect(s: &mut Box<dyn PushStream>, want: PushEvent) {
    match next(s, Duration::from_secs(3)).await {
        Some(Ok(e)) if e == want => {}
        other => panic!("wanted {want:?}, got {other:?}"),
    }
}

async fn quiet(s: &mut Box<dyn PushStream>, for_: Duration) {
    if let Some(e) = next(s, for_).await {
        panic!("expected nothing, got {e:?}");
    }
}

async fn failure(s: &mut Box<dyn PushStream>) -> BackendError {
    match next(s, Duration::from_secs(5)).await {
        Some(Err(e)) => e,
        other => panic!("wanted an error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_clean_login_idles_on_the_inbox_and_an_exists_is_one_change() {
    let (api, imap, mut s) = world(timing());
    expect(&mut s, PushEvent::Connected).await;
    assert_eq!(imap.commands(), ["CAPABILITY", "AUTHENTICATE", "EXAMINE", "IDLE"]);
    {
        let st = imap.state();
        let auth = &st.log[1].1;
        let ir = auth.strip_prefix("d2 AUTHENTICATE XOAUTH2 ").expect("SASL-IR in one line");
        use base64::Engine as _;
        let raw = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(ir).unwrap()).unwrap();
        let token = raw.strip_prefix("user=me@gmail.com\x01auth=Bearer ").unwrap().strip_suffix("\x01\x01").unwrap();
        assert!(api.state().access_tokens.contains(token), "a token the endpoint issued");
        assert_eq!(st.log[2].1, "d3 EXAMINE INBOX", "read-only");
    }
    assert_eq!(imap.send(ME, b"* 6 EXISTS\r\n"), 1);
    expect(&mut s, PushEvent::Changed).await;
    // The follow-up, then silence.
    expect(&mut s, PushEvent::Changed).await;
    quiet(&mut s, Duration::from_millis(500)).await;
    assert_eq!(imap.state().connections, 1);
    assert_eq!(api.count("/token"), 1, "one refresh for the connection");
}

#[tokio::test]
async fn a_burst_is_one_change_and_fetch_and_expunge_count_while_keepalives_do_not() {
    let (_api, imap, mut s) = world(timing());
    expect(&mut s, PushEvent::Connected).await;
    let burst: String = (6..16).map(|n| format!("* {n} EXISTS\r\n* {} RECENT\r\n", n - 5)).collect();
    imap.send(ME, burst.as_bytes());
    expect(&mut s, PushEvent::Changed).await;
    expect(&mut s, PushEvent::Changed).await;
    quiet(&mut s, Duration::from_millis(400)).await;
    for line in ["* 3 EXPUNGE\r\n", "* 2 FETCH (FLAGS (\\Seen) MODSEQ (101))\r\n"] {
        imap.send(ME, line.as_bytes());
        expect(&mut s, PushEvent::Changed).await;
        expect(&mut s, PushEvent::Changed).await;
    }
    imap.send(ME, b"* OK Still here\r\n* 7 RECENT\r\n* FLAGS (\\Seen)\r\n");
    quiet(&mut s, Duration::from_millis(400)).await;
}

#[tokio::test]
async fn the_idle_is_renewed_on_schedule_on_one_connection() {
    let (_api, imap, mut s) = world(ImapTiming {
        reidle: Duration::from_millis(100),
        ..timing()
    });
    expect(&mut s, PushEvent::Connected).await;
    quiet(&mut s, Duration::from_millis(800)).await;
    let (idles, dones, connections) = {
        let st = imap.state();
        (st.idles, st.dones, st.connections)
    };
    assert!(idles >= 5 && dones >= 4 && idles == dones + 1, "{idles} IDLE, {dones} DONE");
    assert_eq!(connections, 1);
    // Nothing but DONE and IDLE after the sign-in.
    let cmds = imap.commands();
    assert!(cmds[4..].iter().all(|c| c == "DONE" || c == "IDLE"), "{cmds:?}");
    // Still listening. (The wait above was dropped at its timeout, which
    // may have been in the middle of a renewal: then the stream says so and
    // opens a new connection, as it must.)
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(Instant::now() < deadline, "no change seen");
        imap.send(ME, b"* 9 EXISTS\r\n");
        match next(&mut s, Duration::from_millis(300)).await {
            Some(Ok(PushEvent::Changed)) => break,
            None | Some(Ok(PushEvent::Connected)) => {}
            Some(Err(BackendError::Network(m))) if m.contains("interrupted") => {}
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_server_silent_after_done_or_at_the_greeting_is_a_dead_connection() {
    let (_api, imap, mut s) = world(ImapTiming {
        reidle: Duration::from_millis(100),
        command: Duration::from_millis(300),
        ..timing()
    });
    expect(&mut s, PushEvent::Connected).await;
    imap.state().silent_done = true;
    let t = Instant::now();
    match failure(&mut s).await {
        BackendError::Network(m) => assert!(m.contains("DONE") && m.contains("dead"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    // A new connection works.
    imap.state().silent_done = false;
    expect(&mut s, PushEvent::Connected).await;
    assert_eq!(imap.state().connections, 2);
    imap.state().silent_greeting = true;
    s.reset();
    match failure(&mut s).await {
        BackendError::Network(m) => assert!(m.contains("no greeting"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn bye_while_idling_ends_the_connection_and_the_next_call_reconnects() {
    let (_api, imap, mut s) = world(timing());
    expect(&mut s, PushEvent::Connected).await;
    imap.bye(ME, "Session expired, please login again.");
    match failure(&mut s).await {
        BackendError::Network(m) => assert!(m.contains("closed") && m.contains("Session expired"), "{m}"),
        other => panic!("{other:?}"),
    }
    expect(&mut s, PushEvent::Connected).await;
    assert_eq!(imap.state().connections, 2);
}

#[tokio::test]
async fn a_refused_login_answers_the_error_challenge_retries_once_fresh_then_refuses() {
    let (api, imap, mut s) = world(timing());
    imap.state().refuse = Some(INVALID_CREDENTIALS.into());
    match failure(&mut s).await {
        BackendError::Refused(m) => assert!(m.contains("AUTHENTICATIONFAILED") && m.contains("status 400"), "{m}"),
        other => panic!("{other:?}"),
    }
    {
        let st = imap.state();
        assert_eq!((st.logins, st.connections), (2, 2), "once more on a new connection");
        let empties = st.log.iter().filter(|(_, l)| l.is_empty()).count();
        assert_eq!(empties, 2, "each error challenge answered with an empty line");
    }
    assert_eq!(api.count("/token"), 2, "the retry used a fresh token");
    assert!(!imap.commands().iter().any(|c| c == "EXAMINE" || c == "IDLE"));

    // A server that keeps challenging is not answered twice.
    imap.state().endless_challenge = true;
    match failure(&mut s).await {
        BackendError::Protocol(m) => assert!(m.contains("kept asking"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn imap_turned_off_and_too_many_connections_are_refusals_tried_once() {
    for (text, says) in [(IMAP_DISABLED, "turned off"), (TOO_MANY, "too many simultaneous connections")] {
        let (_api, imap, mut s) = world(timing());
        imap.state().refuse = Some(text.into());
        match failure(&mut s).await {
            BackendError::Refused(m) => assert!(m.contains(says) && m.contains("polled"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(imap.state().logins, 1, "not retried: {text}");
    }
}

#[tokio::test]
async fn a_client_without_sasl_ir_sends_the_response_after_the_servers_plus() {
    let (_api, imap, mut s) = world(timing());
    imap.state().no_sasl_ir = true;
    expect(&mut s, PushEvent::Connected).await;
    let st = imap.state();
    assert_eq!(st.log[1].1, "d2 AUTHENTICATE XOAUTH2");
    assert!(!st.log[2].1.contains(' ') && st.log[2].1.len() > 40, "the initial response alone");
}

#[tokio::test]
async fn a_token_that_lapsed_between_connections_is_refreshed_and_a_session_renewed_before_expiry() {
    let (api, imap, mut s) = world(timing());
    expect(&mut s, PushEvent::Connected).await;
    // Google revoked or expired the token the connection used; Gmail then
    // ends the session.
    api.state().expire_access_tokens();
    imap.bye(ME, "Session expired, please login again.");
    assert!(matches!(failure(&mut s).await, BackendError::Network(_)));
    expect(&mut s, PushEvent::Connected).await;
    assert_eq!(imap.state().logins, 3, "the stale token refused once, then a fresh one");
    assert_eq!(api.count("/token"), 2);

    // A token about to lapse: the session is replaced, with a fresh token,
    // a minute before its expiry (here two seconds after it began).
    let (api, imap, mut s) = {
        let api = Fake::start(ME);
        api.state().token_lifetime = 62;
        let imap = ImapFake::start();
        imap.serve(&api, Some(ImapTiming { min_session: Duration::from_secs(1), ..timing() }));
        let s = backend(&api, Some(SCOPE)).push().unwrap();
        (api, imap, s)
    };
    expect(&mut s, PushEvent::Connected).await;
    let t = Instant::now();
    match next(&mut s, Duration::from_secs(5)).await {
        Some(Ok(PushEvent::Connected)) => {}
        other => panic!("{other:?}"),
    }
    assert!(t.elapsed() >= Duration::from_millis(1500), "{:?}", t.elapsed());
    assert_eq!((imap.state().connections, api.count("/token")), (2, 2));
}

#[tokio::test]
async fn a_tagged_ok_inside_a_literal_is_data_and_the_session_goes_on() {
    let (_api, imap, mut s) = world(ImapTiming {
        reidle: Duration::from_millis(300),
        ..timing()
    });
    expect(&mut s, PushEvent::Connected).await;
    // The IDLE is d4; d5 would be the next command's tag.
    let body = "\r\nd4 OK IDLE terminated (Success)\r\nd5 OK [READ-ONLY]\r\n* BYE now\r\n+ more\r\n";
    let line = format!("* 1 FETCH (UID 9 BODY[HEADER.FIELDS (SUBJECT)] {{{}}}\r\n{body})\r\n", body.len());
    imap.send(ME, line.as_bytes());
    expect(&mut s, PushEvent::Changed).await;
    expect(&mut s, PushEvent::Changed).await;
    quiet(&mut s, Duration::from_millis(800)).await;
    let st = imap.state();
    assert_eq!(st.connections, 1, "nothing in the literal ended the session");
    assert!(st.dones >= 1, "the renewal after it worked");
}

#[tokio::test]
async fn a_10_mb_line_a_huge_literal_and_endless_continuations_end_the_connection() {
    let (_api, imap, mut s) = world(timing());
    expect(&mut s, PushEvent::Connected).await;
    imap.send(ME, &vec![b'A'; 10 << 20]);
    match failure(&mut s).await {
        BackendError::Protocol(m) => assert!(m.contains("line longer"), "{m}"),
        other => panic!("{other:?}"),
    }
    expect(&mut s, PushEvent::Connected).await;
    imap.send(ME, b"* 1 FETCH (BODY[] {50000000}\r\n");
    match failure(&mut s).await {
        BackendError::Protocol(m) => assert!(m.contains("literal"), "{m}"),
        other => panic!("{other:?}"),
    }
    expect(&mut s, PushEvent::Connected).await;
    imap.send(ME, "+ more\r\n".repeat(1000).as_bytes());
    match failure(&mut s).await {
        BackendError::Protocol(m) => assert!(m.contains("continuations"), "{m}"),
        other => panic!("{other:?}"),
    }
    expect(&mut s, PushEvent::Connected).await;
}

#[tokio::test]
async fn only_a_grant_of_the_imap_scope_and_a_known_address_offer_push() {
    let api = Fake::start(ME);
    let imap = ImapFake::start();
    imap.serve(&api, Some(timing()));
    assert!(backend(&api, Some(MODIFY_SCOPE)).push().is_none(), "gmail.modify cannot sign in to IMAP");
    assert!(backend(&api, None).push().is_none(), "an unknown grant is not assumed");
    let no_address = GmailBackend::builder(client(&api), "rt-initial")
        .api_base(&api.url)
        .granted_scope(Some(SCOPE.into()))
        .build()
        .unwrap();
    assert!(no_address.push().is_none());
    // A token stored without its scope: the first refresh says what it is.
    let old = backend(&api, None);
    old.mailboxes().await.unwrap();
    assert_eq!(old.granted_scope().as_deref(), Some(SCOPE));
    assert!(old.push().is_some());
    api.state().granted_scope = MODIFY_SCOPE.into();
    let narrow = backend(&api, None);
    narrow.mailboxes().await.unwrap();
    assert!(narrow.push().is_none());
    // A loopback API without an IMAP route never gets a stream.
    let lone = Fake::start(ME);
    assert!(backend(&lone, Some(SCOPE)).push().is_none());
}

#[tokio::test]
async fn untagged_lines_before_a_plus_are_tolerated() {
    let (_api, imap, mut s) = world(timing());
    {
        let mut st = imap.state();
        st.no_sasl_ir = true;
        st.chatty = true;
    }
    expect(&mut s, PushEvent::Connected).await;
    assert_eq!(imap.state().idles, 1);
}

#[tokio::test]
async fn a_bye_at_the_sign_in_is_the_server_closing_not_a_refusal() {
    let (_api, imap, mut s) = world(timing());
    imap.state().bye_on_login = Some("[ALERT] Too many simultaneous connections. (Failure)".into());
    match failure(&mut s).await {
        BackendError::Network(m) => assert!(m.contains("closed the IMAP connection"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(imap.state().logins, 1, "not retried as a refused token");
}

#[tokio::test]
async fn an_idle_ended_without_done_drops_the_connection_instead_of_idling_again() {
    let (_api, imap, mut s) = world(timing());
    expect(&mut s, PushEvent::Connected).await;
    imap.send(ME, b"d4 OK IDLE terminated (Success)\r\n");
    match failure(&mut s).await {
        BackendError::Protocol(m) => assert!(m.contains("without being asked"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(imap.state().idles, 1, "no IDLE re-issued on that connection");
    expect(&mut s, PushEvent::Connected).await;
}

#[tokio::test]
async fn a_command_kept_open_by_trickled_untagged_lines_runs_out_of_time() {
    let (_api, imap, mut s) = world(ImapTiming {
        command: Duration::from_millis(400),
        ..timing()
    });
    imap.state().trickle_examine = true;
    let t = Instant::now();
    match failure(&mut s).await {
        BackendError::Network(m) => assert!(m.contains("EXAMINE") && m.contains("dead"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(t.elapsed() < Duration::from_millis(1500), "one deadline for the command: {:?}", t.elapsed());
}

#[tokio::test]
async fn a_change_seen_during_a_renewal_that_fails_is_still_reported() {
    let (_api, imap, mut s) = world(ImapTiming {
        reidle: Duration::from_millis(100),
        ..timing()
    });
    expect(&mut s, PushEvent::Connected).await;
    {
        let mut st = imap.state();
        st.exists_after_done = true;
        st.refuse_idle = true;
    }
    expect(&mut s, PushEvent::Changed).await;
    match failure(&mut s).await {
        BackendError::Refused(m) => assert!(m.contains("would not IDLE"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_slow_renewal_does_not_hold_back_the_echo() {
    let (_api, imap, mut s) = world(ImapTiming {
        reidle: Duration::from_millis(400),
        echo: Duration::from_millis(300),
        command: Duration::from_secs(5),
        ..timing()
    });
    expect(&mut s, PushEvent::Connected).await;
    imap.state().slow_done = Some(Duration::from_millis(1500));
    tokio::time::sleep(Duration::from_millis(200)).await;
    imap.send(ME, b"* 6 EXISTS\r\n");
    expect(&mut s, PushEvent::Changed).await;
    let t = Instant::now();
    expect(&mut s, PushEvent::Changed).await;
    assert!(t.elapsed() < Duration::from_millis(700), "the echo waited for the renewal: {:?}", t.elapsed());
}
