//! The one-click unsubscribe against a local HTTP sink: what it sends, how
//! it reads the answer, which redirects it follows, and the addresses it
//! refuses before connecting. The sink is plain HTTP on the loopback
//! address, which only the test policy may reach; the strict policy the
//! app uses is checked to refuse it.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doormat_model::BackendError;
use doormat_net::{UnsubscribePolicy, one_click_unsubscribe, one_click_unsubscribe_with};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One request as the sink read it.
#[derive(Debug, Clone)]
struct Seen {
    head: String,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    }

    fn request_line(&self) -> &str {
        self.head.lines().next().unwrap_or_default()
    }
}

/// What the sink answers, per request in order (the last one repeats).
#[derive(Clone)]
enum Answer {
    Status(u16, &'static str),
    /// A redirect to this URL; `{port}` is replaced by the sink's port.
    Redirect(String),
    /// 200 with a body this many bytes long.
    Big(usize),
    /// Reads the request and never answers.
    Silent,
}

struct Sink {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

async fn sink(answers: Vec<Answer>) -> Sink {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let theirs = seen.clone();
    tokio::spawn(async move {
        let mut n = 0usize;
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let answer = answers[n.min(answers.len() - 1)].clone();
            n += 1;
            let seen = theirs.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let Ok(k) = sock.read(&mut chunk).await else { return };
                    if k == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..k]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    let Ok(k) = sock.read(&mut chunk).await else { return };
                    if k == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..k]);
                }
                let body = buf[head_end..].to_vec();
                seen.lock().unwrap().push(Seen { head, body });
                let reply = match answer {
                    Answer::Status(code, text) => {
                        format!("HTTP/1.1 {code} {text}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    }
                    Answer::Redirect(to) => format!(
                        "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        to.replace("{port}", &port.to_string())
                    ),
                    Answer::Big(size) => {
                        let _ = sock
                            .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").as_bytes())
                            .await;
                        let block = vec![b'x'; 64 * 1024];
                        let mut left = size;
                        while left > 0 {
                            let k = left.min(block.len());
                            if sock.write_all(&block[..k]).await.is_err() {
                                return;
                            }
                            left -= k;
                        }
                        return;
                    }
                    Answer::Silent => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                };
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Sink { port, seen }
}

impl Sink {
    fn url(&self, path: &str) -> String {
        format!("http://sink.test:{}{path}", self.port)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn loopback() -> UnsubscribePolicy {
    UnsubscribePolicy::loopback_for_tests()
        .with_host("sink.test", "127.0.0.1".parse().unwrap())
        .with_host("other.test", "127.0.0.1".parse().unwrap())
}

#[tokio::test]
async fn it_posts_one_click_and_nothing_else() {
    let s = sink(vec![Answer::Status(200, "OK")]).await;
    one_click_unsubscribe_with(&s.url("/u?list=7&token=abc"), &loopback()).await.unwrap();
    let seen = s.seen();
    assert_eq!(seen.len(), 1);
    let r = &seen[0];
    assert_eq!(r.request_line(), "POST /u?list=7&token=abc HTTP/1.1");
    assert_eq!(r.body, b"List-Unsubscribe=One-Click");
    assert_eq!(r.header("content-type").as_deref(), Some("application/x-www-form-urlencoded"));
    for absent in ["cookie", "authorization", "referer", "proxy-authorization"] {
        assert_eq!(r.header(absent), None, "{absent} must not be sent");
    }
    assert!(r.header("user-agent").unwrap().starts_with("doormat/"));
}

#[tokio::test]
async fn answers_map_to_done_refused_or_try_again() {
    for (answer, expect) in [
        (Answer::Status(202, "Accepted"), "ok"),
        (Answer::Status(204, "No Content"), "ok"),
        (Answer::Status(404, "Not Found"), "refused"),
        (Answer::Status(410, "Gone"), "refused"),
        (Answer::Status(429, "Too Many Requests"), "network"),
        (Answer::Status(500, "Internal Server Error"), "network"),
        (Answer::Status(503, "Service Unavailable"), "network"),
    ] {
        let s = sink(vec![answer]).await;
        let got = match one_click_unsubscribe_with(&s.url("/u"), &loopback()).await {
            Ok(()) => "ok",
            Err(BackendError::Refused(_)) => "refused",
            Err(BackendError::Network(_)) => "network",
            Err(e) => panic!("unexpected {e}"),
        };
        assert_eq!(got, expect);
    }
}

#[tokio::test]
async fn redirects_go_only_to_the_same_host() {
    // The same host: followed.
    let s = sink(vec![Answer::Redirect("/done".into()), Answer::Status(200, "OK")]).await;
    one_click_unsubscribe_with(&s.url("/u"), &loopback()).await.unwrap();
    assert_eq!(s.seen().len(), 2);

    // Another host, even one that resolves to the same place: refused,
    // and never requested.
    let s = sink(vec![Answer::Redirect("http://other.test:{port}/x".into()), Answer::Status(200, "OK")]).await;
    let e = one_click_unsubscribe_with(&s.url("/u"), &loopback()).await.unwrap_err();
    assert!(matches!(e, BackendError::Refused(_)), "{e}");
    assert_eq!(s.seen().len(), 1);

    // An IP literal on the same port: refused.
    let s = sink(vec![Answer::Redirect("http://127.0.0.1:{port}/x".into()), Answer::Status(200, "OK")]).await;
    assert!(matches!(one_click_unsubscribe_with(&s.url("/u"), &loopback()).await, Err(BackendError::Refused(_))));
    assert_eq!(s.seen().len(), 1);

    // Endless redirects end.
    let s = sink(vec![Answer::Redirect("/again".into())]).await;
    assert!(matches!(one_click_unsubscribe_with(&s.url("/u"), &loopback()).await, Err(BackendError::Refused(_))));
    assert!(s.seen().len() <= 4);
}

#[tokio::test]
async fn a_huge_answer_is_not_read() {
    let s = sink(vec![Answer::Big(200 * 1024 * 1024)]).await;
    let t = Instant::now();
    one_click_unsubscribe_with(&s.url("/u"), &loopback()).await.unwrap();
    assert!(t.elapsed() < Duration::from_secs(5), "200 MB must not be downloaded");
}

#[tokio::test]
async fn a_silent_server_times_out() {
    let s = sink(vec![Answer::Silent]).await;
    let policy = loopback().with_timeout(Duration::from_millis(300));
    let t = Instant::now();
    let e = one_click_unsubscribe_with(&s.url("/u"), &policy).await.unwrap_err();
    assert!(matches!(e, BackendError::Network(_)), "{e}");
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn addresses_that_are_not_public_are_refused_before_connecting() {
    let s = sink(vec![Answer::Status(200, "OK")]).await;
    // The app's policy: the sink's loopback address is refused, and so is
    // plain http.
    let strict = |ip: &str| UnsubscribePolicy::default().with_host("sink.test", ip.parse::<IpAddr>().unwrap());
    let https = format!("https://sink.test:{}/u", s.port);
    for ip in ["127.0.0.1", "10.0.0.7", "192.168.1.1", "172.20.0.1", "169.254.169.254", "100.64.1.1", "0.0.0.0", "::1", "fe80::1", "fd00::1", "::ffff:127.0.0.1", "64:ff9b::a00:1"] {
        let e = one_click_unsubscribe_with(&https, &strict(ip)).await.unwrap_err();
        match e {
            BackendError::Refused(why) => assert!(why.contains("not on the public internet"), "{ip}: {why}"),
            other => panic!("{ip}: {other}"),
        }
    }
    assert!(matches!(one_click_unsubscribe_with(&s.url("/u"), &strict("8.8.8.8")).await, Err(BackendError::Refused(_))), "http");
    // Even the test policy reaches only loopback, never the network around.
    let lan = UnsubscribePolicy::loopback_for_tests().with_host("lan.test", "192.168.0.10".parse().unwrap());
    assert!(matches!(one_click_unsubscribe_with("http://lan.test/u", &lan).await, Err(BackendError::Refused(_))));
    // A name that resolves to loopback, and IP literals, under the app's own entry point.
    for url in ["https://localhost/u", "https://127.0.0.1/u", "https://[::1]/u", "https://10.1.1.1/u", "https://2130706433/u", "http://shop.example/u", "mailto:u@shop.example"] {
        assert!(matches!(one_click_unsubscribe(url).await, Err(BackendError::Refused(_))), "{url}");
    }
    assert!(s.seen().is_empty(), "nothing reached the sink");
}
