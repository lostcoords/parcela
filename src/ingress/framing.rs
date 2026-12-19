//! Hyper normalizes equal Content-Length fields and removes Content-Length
//! when Transfer-Encoding is present. Preserve a bounded copy of the wire
//! head so we can reject such messages before the backend sees any bytes.
//! Only the HTTP library decodes bodies. Close after a chunked request so
//! the next request never depends on a second implementation of chunk parsing.
use std::sync::{Arc, Mutex};

const MAX_HEAD: usize = 64 * 1024;

#[derive(Default)]
struct State {
    head: Vec<u8>,
    remaining: u64,
    finished: bool,
}

#[derive(Clone, Default)]
pub(super) struct Framing(Arc<Mutex<State>>);

impl Framing {
    pub fn record(&self, bytes: &[u8]) {
        let mut guard = self.0.lock().expect("header capture");
        let state = &mut *guard;
        if state.finished {
            return;
        }
        let body = state.remaining.min(bytes.len() as u64) as usize;
        state.remaining -= body as u64;
        let rest = &bytes[body..];
        if rest.len() > MAX_HEAD - state.head.len() {
            state.finished = true;
            return;
        }
        state.head.extend_from_slice(rest);
    }

    /// Returns true when this connection must close after the response.
    pub fn check(&self) -> Result<bool, ()> {
        let mut guard = self.0.lock().expect("header capture");
        let state = &mut *guard;
        if state.finished || state.remaining != 0 {
            return Err(());
        }
        let mut fields = [httparse::EMPTY_HEADER; 100];
        let mut head = httparse::Request::new(&mut fields);
        let httparse::Status::Complete(consumed) = head.parse(&state.head).map_err(|_| ())? else {
            return Err(());
        };
        let mut length = None;
        let mut chunked = false;
        let mut upgrade = false;
        for field in head.headers.iter() {
            if field.name.eq_ignore_ascii_case("content-length") {
                if length.is_some() || chunked {
                    return Err(());
                }
                length = Some(
                    std::str::from_utf8(field.value)
                        .map_err(|_| ())?
                        .parse::<u64>()
                        .map_err(|_| ())?,
                );
            } else if field.name.eq_ignore_ascii_case("transfer-encoding") {
                if length.is_some() || chunked || !field.value.eq_ignore_ascii_case(b"chunked") {
                    return Err(());
                }
                chunked = true;
            } else if field.name.eq_ignore_ascii_case("upgrade") {
                upgrade = true;
            }
        }
        if chunked || upgrade {
            state.finished = true;
            state.head.clear();
        } else {
            let body = length.unwrap_or_default();
            let seen = body.min((state.head.len() - consumed) as u64);
            state.remaining = body - seen;
            state.head.drain(..consumed + seen as usize);
        }
        Ok(chunked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipelining_and_read_ahead_do_not_hide_a_second_framing_field() {
        let capture = Framing::default();
        capture.record(b"POST / HTTP/1.1\r\nContent-Length: 3\r\n\r\na");
        assert_eq!(capture.check(), Ok(false));
        capture.record(b"bcGET / HTTP/1.1\r\n\r\nPOST / HTTP/1.1\r\nContent-Length: 1\r\n");
        assert_eq!(capture.check(), Ok(false));
        capture.record(b"Transfer-Encoding: chunked\r\n\r\n");
        assert_eq!(capture.check(), Err(()));
    }
}
