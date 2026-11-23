//! Checks the TLS stack (reqwest + rustls + the platform verifier, the same
//! features the backend is built with) against a real JMAP server. Ignored
//! by default: it needs the internet. It makes one unauthenticated GET of the
//! public session resource and never signs in.
//!
//! `DOORMAT_TLS_CHECK_URL=https://mail.example.com cargo test -p doormat-jmap --test tls -- --ignored`

#[tokio::test]
#[ignore = "needs the internet and DOORMAT_TLS_CHECK_URL"]
async fn public_session_resource_over_tls() {
    let Ok(base) = std::env::var("DOORMAT_TLS_CHECK_URL") else {
        eprintln!("SKIPPED: set DOORMAT_TLS_CHECK_URL to a JMAP server's https base URL");
        return;
    };
    let r = reqwest::get(format!("{base}/jmap/session"))
        .await
        .expect("TLS handshake");
    assert!(r.status().is_success(), "HTTP {}", r.status());
    let v: serde_json::Value = r.json().await.unwrap();
    // Behind a correctly configured proxy, Stalwart advertises the public
    // origin itself, so the backend has nothing to rewrite.
    assert_eq!(v["apiUrl"], format!("{base}/jmap/"));
    assert!(v["capabilities"]["urn:ietf:params:jmap:core"]["maxObjectsInGet"].is_u64());
}
