//! The sign-in end to end against the fake authorization and token
//! endpoints, in all three modes. The "browser" is a thread that does what
//! Google's page and a browser would: check the request, then follow the
//! redirect to the loopback listener. Nothing opens a real browser.

mod fake;

use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use doormat_gmail::{GmailBackend, GoogleClient, Mode, SignIn, sign_in};
use doormat_model::{Backend, BackendError};
use fake::Fake;

const ME: &str = "me@gmail.com";

fn client(f: &Fake) -> GoogleClient {
    GoogleClient::from_google_json(&f.client_json()).unwrap()
}

/// One request to the loopback listener at `redirect`'s port; the answer.
fn get(redirect: &str, target: &str) -> String {
    let url = url::Url::parse(redirect).unwrap();
    let addr = format!("127.0.0.1:{}", url.port().unwrap());
    let mut s = std::net::TcpStream::connect(&addr).unwrap();
    write!(s, "GET {target} HTTP/1.1\r\nHost: {addr}\r\nAccept: text/html\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

/// Follows a redirect as a browser would: a stray favicon request first,
/// then the redirect itself. Returns the page the listener answered with.
fn browse(redirect: &str) -> String {
    let favicon = get(redirect, "/favicon.ico");
    assert!(favicon.starts_with("HTTP/1.1 404"), "{favicon}");
    let url = url::Url::parse(redirect).unwrap();
    get(redirect, &format!("{}?{}", url.path(), url.query().unwrap()))
}

/// What the owner pastes, read as the CLI would: one line.
fn paste_from(reader: std::io::PipeReader) -> doormat_gmail::PasteReader {
    Box::new(move || {
        let mut line = String::new();
        std::io::BufReader::new(reader).read_line(&mut line).map(|_| line)
    })
}

/// The `state` and the redirect address of an authorization URL.
fn state_and_redirect(auth_url: &str) -> (String, String) {
    let u = url::Url::parse(auth_url).unwrap();
    let get = |k: &str| u.query_pairs().find(|(n, _)| n == k).unwrap().1.into_owned();
    (get("state"), get("redirect_uri"))
}

type Show = Box<dyn FnMut(&str) + Send>;

/// What the owner was shown, collected.
fn screen() -> (Arc<Mutex<Vec<String>>>, Show) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    (seen, Box::new(move |text: &str| s.lock().unwrap().push(text.to_owned())))
}

fn auth_url_in(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.contains("/o/oauth2/auth?")).map(str::to_owned)
}

fn options(show: Show) -> SignIn {
    SignIn {
        login_hint: Some(ME.into()),
        timeout: Duration::from_secs(10),
        show,
    }
}

/// Checks the grant works and that nothing shown carried a secret.
async fn check(f: &Fake, grant: doormat_gmail::Grant, shown: &[String]) {
    assert!(grant.refresh_token.starts_with("rt-"));
    assert!(f.state().refresh_tokens.contains(&grant.refresh_token));
    let codes_used: Vec<String> = f.state().calls.iter().filter(|c| c.contains("/token")).cloned().collect();
    assert_eq!(codes_used.len(), 1);
    for text in shown {
        assert!(!text.contains(&grant.refresh_token) && !text.contains(&grant.access_token));
        assert!(!text.contains("code=") && !text.contains("4/code-"), "{text}");
        assert!(!text.contains("test-secret"), "{text}");
    }
    assert!(!format!("{grant:?}").contains(&grant.refresh_token));
    // The grant signs the backend in.
    let b = GmailBackend::builder(client(f), grant.refresh_token)
        .api_base(&f.url)
        .access_token(grant.access_token, grant.expires_in)
        .build()
        .unwrap();
    assert_eq!(b.account_address().await.unwrap().as_deref(), Some(ME));
}

#[tokio::test]
async fn in_the_browser_with_the_loopback_redirect() {
    let f = Fake::start(ME);
    let (shown, show) = screen();
    let opened = Arc::new(Mutex::new(None));
    let (fake, was_opened) = (f.clone(), opened.clone());
    let opener = Box::new(move |url: &str| {
        *was_opened.lock().unwrap() = Some(url.to_owned());
        let redirect = fake.state().authorize(url);
        std::thread::spawn(move || {
            let page = browse(&redirect);
            assert!(page.starts_with("HTTP/1.1 200") && page.contains("signed in"), "{page}");
        });
        Ok(())
    });
    let http = reqwest::Client::new();
    let grant = sign_in(&http, &client(&f), options(show), Mode::Browser(opener)).await.unwrap();
    let url = opened.lock().unwrap().clone().unwrap();
    assert!(url.contains("login_hint=me%40gmail.com"), "{url}");
    let shown = shown.lock().unwrap().clone();
    assert!(shown.iter().all(|t| auth_url_in(t).is_none()), "the address is not printed when the browser opened");
    check(&f, grant, &shown).await;
}

#[tokio::test]
async fn a_browser_that_cannot_be_opened_falls_back_to_the_printed_address() {
    let f = Fake::start(ME);
    let fake = f.clone();
    let show = Box::new(move |text: &str| {
        if let Some(url) = auth_url_in(text) {
            let redirect = fake.state().authorize(&url);
            std::thread::spawn(move || browse(&redirect));
        }
    });
    let opener = Box::new(|_: &str| Err(std::io::Error::other("no browser")));
    let grant = sign_in(&reqwest::Client::new(), &client(&f), options(show), Mode::Browser(opener)).await.unwrap();
    assert!(grant.refresh_token.starts_with("rt-"));
}

#[tokio::test]
async fn with_no_browser_the_address_is_printed_and_the_loopback_still_listens() {
    let f = Fake::start(ME);
    let (shown, mut record) = screen();
    let fake = f.clone();
    let show = Box::new(move |text: &str| {
        record(text);
        if let Some(url) = auth_url_in(text) {
            let redirect = fake.state().authorize(&url);
            std::thread::spawn(move || browse(&redirect));
        }
    });
    let grant = sign_in(&reqwest::Client::new(), &client(&f), options(show), Mode::Print).await.unwrap();
    let shown = shown.lock().unwrap().clone();
    assert!(shown.iter().any(|t| auth_url_in(t).is_some()));
    check(&f, grant, &shown).await;
}

#[tokio::test]
async fn pasting_the_redirected_address_or_the_bare_code() {
    for bare in [false, true] {
        let f = Fake::start(ME);
        let (reader, mut writer) = std::io::pipe().unwrap();
        let (shown, mut record) = screen();
        let fake = f.clone();
        let show = Box::new(move |text: &str| {
            record(text);
            if let Some(url) = auth_url_in(text) {
                let redirect = fake.state().authorize(&url);
                let pasted = if bare {
                    url::Url::parse(&redirect).unwrap().query_pairs().find(|(k, _)| k == "code").unwrap().1.into_owned()
                } else {
                    redirect
                };
                writeln!(writer, "  {pasted}  ").unwrap();
            }
        });
        let mode = Mode::Paste(paste_from(reader));
        let grant = sign_in(&reqwest::Client::new(), &client(&f), options(show), mode).await.unwrap();
        let shown = shown.lock().unwrap().clone();
        assert!(shown.iter().any(|t| t.contains("paste it here")));
        check(&f, grant, &shown).await;
    }
}

#[tokio::test]
async fn refusals_mismatches_and_timeouts_are_auth_errors() {
    let http = reqwest::Client::new();
    // The owner clicks "Cancel" on Google's page.
    let f = Fake::start(ME);
    let show = Box::new(|text: &str| {
        if let Some(url) = auth_url_in(text) {
            let (state, redirect) = state_and_redirect(&url);
            std::thread::spawn(move || browse(&format!("{redirect}/?error=access_denied&state={state}")));
        }
    });
    match sign_in(&http, &client(&f), options(show), Mode::Print).await {
        Err(BackendError::Auth(m)) => assert!(m.contains("access_denied"), "{m}"),
        other => panic!("{other:?}"),
    }
    // A redirect from another sign-in (wrong state), one with no state and
    // one on another path are refused with the failure page; the listener
    // goes on waiting, and the real redirect still signs in. No code but
    // the real one reaches the token endpoint.
    let fake = f.clone();
    let refused = Arc::new(Mutex::new(Vec::new()));
    let pages = refused.clone();
    let show = Box::new(move |text: &str| {
        if let Some(url) = auth_url_in(text) {
            let (state, redirect_uri) = state_and_redirect(&url);
            let redirect = fake.state().authorize(&url);
            let pages = pages.clone();
            std::thread::spawn(move || {
                let code = url::Url::parse(&redirect).unwrap().query_pairs().find(|(k, _)| k == "code").unwrap().1.into_owned();
                for target in [
                    format!("/?state=forged{state}&code={code}"),
                    format!("/?code={code}"),
                    format!("/callback?state={state}&code={code}"),
                    "/?error=access_denied".to_owned(),
                ] {
                    pages.lock().unwrap().push(get(&redirect_uri, &target));
                }
                browse(&redirect)
            });
        }
    });
    sign_in(&http, &client(&f), options(show), Mode::Print).await.unwrap();
    let refused = refused.lock().unwrap().clone();
    assert_eq!(refused.len(), 4);
    for page in &refused {
        assert!(page.starts_with("HTTP/1.1 400") || page.starts_with("HTTP/1.1 404"), "{page}");
        assert!(!page.contains("signed in"), "{page}");
    }
    assert_eq!(f.count("/token"), 1);
    // A pasted address must carry this sign-in's state.
    let forgeries: [fn(&str) -> String; 2] = [|q| q.replace("state=", "state=forged"), |q| q.replace("state=", "x=")];
    for forge in forgeries {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let fake = f.clone();
        let show = Box::new(move |text: &str| {
            if let Some(url) = auth_url_in(text) {
                writeln!(writer, "{}", forge(&fake.state().authorize(&url))).unwrap();
            }
        });
        match sign_in(&http, &client(&f), options(show), Mode::Paste(paste_from(reader))).await {
            Err(BackendError::Auth(m)) => assert!(m.contains("state"), "{m}"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(f.count("/token"), 1);
    // Consent given without the Gmail permission ticked.
    f.state().granted_scope = "openid".into();
    let fake = f.clone();
    let show = Box::new(move |text: &str| {
        if let Some(url) = auth_url_in(text) {
            let redirect = fake.state().authorize(&url);
            std::thread::spawn(move || browse(&redirect));
        }
    });
    match sign_in(&http, &client(&f), options(show), Mode::Print).await {
        Err(BackendError::Auth(m)) => assert!(m.contains("permission"), "{m}"),
        other => panic!("{other:?}"),
    }
    // A "Personal" client opened by another Google account: Google shows its
    // error page, and that address is what gets pasted.
    let (reader, mut writer) = std::io::pipe().unwrap();
    let show = Box::new(move |text: &str| {
        if auth_url_in(text).is_some() {
            use base64::Engine as _;
            let blob = base64::engine::general_purpose::URL_SAFE.encode(b"\n\x14client_user_mismatch\x12\x02xx");
            writeln!(writer, "https://accounts.google.com/signin/oauth/error?authError={blob}&client_id=x").unwrap();
        }
    });
    let mode = Mode::Paste(paste_from(reader));
    match sign_in(&http, &client(&f), options(show), mode).await {
        Err(BackendError::Auth(m)) => {
            assert!(m.contains("only works for the account that created it") && m.contains("client_user_mismatch"), "{m}")
        }
        other => panic!("{other:?}"),
    }
    // Nobody comes back.
    let opts = SignIn {
        login_hint: None,
        timeout: Duration::from_millis(300),
        show: Box::new(|_| {}),
    };
    match sign_in(&http, &client(&f), opts, Mode::Print).await {
        Err(BackendError::Auth(m)) => assert!(m.contains("timed out"), "{m}"),
        other => panic!("{other:?}"),
    }
}
