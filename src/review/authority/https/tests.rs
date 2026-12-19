use super::*;
use fixture::{json, server, with_names};
use std::{
    io::Write,
    time::{Duration, Instant},
};

const GIT: &str = "/repos/team/shop/git/blobs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn end() -> Window {
    Window::after(Duration::from_secs(3)).unwrap()
}

#[test]
fn paths_and_credentials_are_validated_before_connect() -> Result<()> {
    let (server, client) = server()?;
    for path in [
        "//api.github.com/user",
        "https://api.github.com/user",
        "/repos/acme/../pulls/1",
        "/repos/a/b/collaborators/../permission",
        "/repos/a/b/pulls?state=open&per_page=100&page=2",
        "/repos/a/b/pulls?state=all&per_page=100",
        "/repos/a/b/pulls/+1",
        "/repos/a/b/pulls/01",
        "/repos/a/b/pulls/0",
        "/repos/a/b/pulls/9007199254740992",
        "/repos/a/b/pulls/42/reviews?per_page=100&page=2",
        "/repos/a/b/pulls/42/reviews?per_page=101",
        "/repos/a/%2f",
        "/repos/a/b/git/blobs/main",
        "/repos/a/b/git/refs/heads",
        "/app/installations/3/access_tokens",
        "/installation/token",
        "/user\r\nAuthorization: x",
    ] {
        assert!(client.get(path, "fake", 32, end()).is_err());
    }
    for path in [
        "/app/installations/../access_tokens",
        GIT,
        "/repos/a/b",
        "/user",
    ] {
        assert!(
            client
                .post(path, "fake", b"{}".to_vec(), 32, end())
                .is_err()
        );
    }
    for token in ["", "x\r\nX: request", "token space", &"a".repeat(4097)] {
        assert!(client.get(GIT, token, 32, end()).is_err());
    }
    assert!(
        client
            .get(GIT, "fake", 32, Window::after(Duration::ZERO)?)
            .is_err()
    );
    assert!(client.get(GIT, "fake", MAX_BODY + 1, end()).is_err());
    server.listener.set_nonblocking(true)?;
    assert_eq!(
        server.listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn verified_tls_and_only_the_exact_rest_operation() -> Result<()> {
    let (server, client) = server()?;
    let calls = server.serve(vec![
        json("{}").replace("200 OK", "201 Created"),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n{\r\n1\r\n}\r\n0\r\n\r\n".into(),
        "HTTP/1.1 204 No Content\r\n\r\n".into(),
        json("{}"),
    ]);
    let path = "/app/installations/14/access_tokens";
    client.post(path, "synthetic.jwt.part", b"{}".to_vec(), 2, end())?;
    assert_eq!(client.get(GIT, "ghs_fixture", 2, end())?, b"{}");
    client.revoke("ghs_fixture", end())?;
    assert!(client.revoke("ghs_fixture", end()).is_err());
    let requests = calls.join().unwrap()?;
    assert_eq!(requests[0].line, format!("POST {path} HTTP/1.1"));
    assert_eq!(
        requests[0].headers["authorization"],
        "Bearer synthetic.jwt.part"
    );
    assert_eq!(requests[1].line, format!("GET {GIT} HTTP/1.1"));
    assert_eq!(requests[2].line, "DELETE /installation/token HTTP/1.1");
    for request in requests {
        assert_eq!(request.sni, API);
        assert_eq!(request.headers["host"], API);
    }

    // The test CA cannot authorize the wrong name. The fixture never
    // receives an HTTP request with the bearer in that case.
    let (wrong, client) = with_names(vec![OAUTH.into()])?;
    let observed = thread::spawn(move || wrong.receive().is_ok());
    assert!(client.get(GIT, "ghs_fixture", 2, end()).is_err());
    assert!(!observed.join().unwrap());
    Ok(())
}

#[test]
fn redirects_partial_ambiguous_oversize_and_paginated_responses_fail_closed() -> Result<()> {
    let (server, client) = server()?;
    let valid = json("{}");
    let extra = |header: &str| valid.replace("200 OK", &format!("200 OK\r\n{header}"));
    let cases = vec![
        "HTTP/1.1 302 Found\r\nLocation: https://outside.invalid/private\r\nContent-Length: 0\r\n\r\n".into(),
        valid.replace("200 OK", "403 Forbidden"),
        valid.replace("200 OK", "206 Partial Content"),
        valid.replace("application/json", "text/html"),
        extra("Link: <https://outside.invalid/private>; rel=next"),
        extra("Link: malformed"),
        extra("Content-Range: bytes 0-1/99"),
        extra("Content-Encoding: gzip"),
        extra(&format!("X-Too-Large: {}", "x".repeat(33 * 1024))),
        extra(&"X-Many: x\r\n".repeat(97)),
        valid.replace("utf-8", "utf-16"),
        extra("Content-Type: application/json"),
        extra("Content-Length: 2"),
        extra("Transfer-Encoding: chunked"),
        extra("Trailer: Link"),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\nLink: <https://outside.invalid/page>; rel=next\r\n\r\n".into(),
        valid.replace("Content-Length: 2\r\n", ""),
        valid.replace("Content-Length: 2", "Content-Length: 3"),
        json("{\"private\":true}"),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n3\r\nabc\r\n0\r\n\r\n".into(),
    ];
    let count = cases.len();
    let calls = server.serve(cases);
    for i in 0..count {
        let result = client.get("/user", "ghu_private", 4, end());
        let error = result.expect_err(&format!("unexpected acceptance at index {i}"));
        assert_eq!(format!("{error:#}"), FAILED);
    }
    assert_eq!(calls.join().unwrap()?.len(), count);
    Ok(())
}

#[test]
fn tls_handshake_and_slow_progress_use_the_same_absolute_timeout() -> Result<()> {
    for handshake in [true, false] {
        let (server, client) = server()?;
        let delay = thread::spawn(move || -> Result<()> {
            if handshake {
                let _tcp = server.accept()?;
                thread::sleep(Duration::from_millis(500));
            } else {
                let (_, mut stream) = server.receive()?;
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n")?;
                for _ in 0..15 {
                    if stream.write_all(b" ").is_err() || stream.flush().is_err() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            }
            Ok(())
        });
        let start = Instant::now();
        let deadline = Window::after(Duration::from_millis(150))?;
        assert!(client.get("/user", "ghu_fixture", 32, deadline).is_err());
        assert!(start.elapsed() < Duration::from_millis(450));
        delay.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn timed_out_dns_keeps_its_slot_without_retaining_a_request() {
    let (tx, rx) = mpsc::channel();
    let mut wake = Vec::new();
    for _ in 0..2 {
        let (release, wait) = mpsc::channel::<()>();
        wake.push(release);
        let started = tx.clone();
        let deadline = Window::after(Duration::from_millis(50)).unwrap();
        assert!(
            resolve_with(&deadline, move || {
                started.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(2));
                None
            })
            .is_err()
        );
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }
    assert!(
        resolve_with(&end(), move || {
            tx.send(()).unwrap();
            None
        })
        .is_err()
    );
    assert!(rx.try_recv().is_err());
    drop(wake);
}

#[test]
fn every_trusted_service_has_a_fixed_nonblocking_https_limit() -> Result<()> {
    let (server, client) = server()?;
    let all = client.capacity().try_acquire_many(MAX_CALLS as u32)?;
    assert!(client.get("/user", "fake", 16, end()).is_err());
    server.listener.set_nonblocking(true)?;
    assert_eq!(
        server.listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(all);
    let calls = server.serve(vec![json("{}")]);
    assert_eq!(client.get("/user", "fake", 16, end())?, b"{}");
    calls.join().unwrap()?;
    Ok(())
}
