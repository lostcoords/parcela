//! SDK-free guest fixture. Compile on the builder with rustc --edition=2024.
//! No interpreter, package manager or development tools are needed in the VM.
use std::{
    env,
    io::{self, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream},
    process,
    time::Duration,
};

unsafe extern "C" {
    fn geteuid() -> u32;
}

fn reply(mut stream: TcpStream, body: &str) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut bytes = [0; 8192];
    let mut n = 0;
    while n < bytes.len() {
        let count = stream.read(&mut bytes[n..])?;
        if count == 0 {
            break;
        }
        n += count;
        if bytes[..n].windows(4).any(|v| v == b"\r\n\r\n") {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            break;
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no arguments.
    let uid = unsafe { geteuid() };
    assert!(uid >= 501);
    let args = env::args().skip(1).collect::<Vec<_>>();
    if let [flag, value] = args.as_slice() {
        let port = value.parse::<u16>()?;
        assert!(flag == "--probe-loopback" && matches!(port, 38436 | 38437));
        let _v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let _v6 = TcpListener::bind((Ipv6Addr::LOCALHOST, port))?;
        return Ok(());
    }
    assert!(args.is_empty());
    let port = env::var("PORT")?.parse::<u16>()?;
    assert!((38300..=38331).contains(&port));
    let body = format!("uid={uid} pid={}", process::id());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    for stream in listener.incoming() {
        let _ = reply(stream?, &body);
    }
    Ok(())
}
