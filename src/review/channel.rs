//! One socket pair per verified QEMU child. Only the broker opens streams.
//! The guest has exactly one possible destination. See specs/native-review-channel.md.
use crate::{
    ingress::{Backend, Channel, Opening},
    process::VerifiedListener,
};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    future::{pending, poll_fn},
    io::{self, Read, Write},
    net::Ipv4Addr,
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{
        AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, unix::AsyncFd,
    },
    net::UnixStream,
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Sleep, sleep, timeout},
};
use uuid::Uuid;

/// The guest recipe and bridge must agree. There is no forwarding address on the wire.
pub const APP_PORT: u16 = 32500;
pub const MAX_STREAMS: usize = 16;
const CHUNK: usize = 8192;
const BOOT: Duration = Duration::from_secs(20);
const PROGRESS: Duration = Duration::from_secs(3);
const PREFACE: &[u8; 8] = b"PRVW0001";
const OPEN: u8 = 1;
const READY: u8 = 2;
const DATA: u8 = 3;
const ACK: u8 = 4;
const FIN: u8 = 5;
const RESET: u8 = 6;
const CLOSE: u8 = 7;
const CLOSED: u8 = 8;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid review frame")
}

fn disconnected() -> io::Error {
    io::ErrorKind::ConnectionAborted.into()
}

/// A launch is never reattached. Its owner must first verify the process,
/// image and budget, then pass the sole broker end of the child's socket pair.
pub struct ReviewChannel {
    launch: Uuid,
    requests: mpsc::Sender<Request>,
    stopped: Arc<AtomicBool>,
    stop: watch::Sender<()>,
}

impl ReviewChannel {
    pub async fn attach(launch: Uuid, mut peer: UnixStream) -> io::Result<Self> {
        if launch.is_nil() {
            return Err(invalid());
        }
        let session = Uuid::new_v4();
        timeout(BOOT, async {
            // Wait until the kernel has opened the virtio port before writing.
            let mut magic = [0; 8];
            peer.read_exact(&mut magic).await?;
            if &magic != PREFACE {
                return Err(invalid());
            }
            let mut challenge = [0; 32];
            challenge[..16].copy_from_slice(launch.as_bytes());
            challenge[16..].copy_from_slice(session.as_bytes());
            peer.write_all(&challenge).await?;
            let mut echo = [0; 32];
            peer.read_exact(&mut echo).await?;
            if echo != challenge {
                return Err(invalid());
            }
            Ok(())
        })
        .await??;
        let (requests, mut queue) = mpsc::channel(MAX_STREAMS);
        let (stop, mut shutdown) = watch::channel(());
        let stopped = Arc::new(AtomicBool::new(false));
        let done = stopped.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = shutdown.changed() => (),
                _ = run(peer, session, Side::Broker(&mut queue)) => (),
            }
            done.store(true, Ordering::Release);
        });
        Ok(Self {
            launch,
            requests,
            stop,
            stopped,
        })
    }

    pub fn launch(&self) -> Uuid {
        self.launch
    }

    /// Revoke both buffered and future I/O, even if the serial port is blocked.
    pub fn close(&self) {
        self.stopped.store(true, Ordering::Release);
        self.stop.send_replace(());
    }

    pub async fn closed(&self) {
        self.requests.closed().await;
    }
}

impl Drop for ReviewChannel {
    fn drop(&mut self) {
        self.close();
    }
}

impl Backend for ReviewChannel {
    fn available(&self) -> bool {
        !self.stopped.load(Ordering::Acquire) && !self.requests.is_closed()
    }

    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            if !self.available() {
                return Err(disconnected());
            }
            let slot = self
                .requests
                .try_reserve()
                .map_err(|_| io::ErrorKind::WouldBlock)?;
            let (ready, reply) = oneshot::channel();
            let (cancel, ended) = oneshot::channel();
            let (io, endpoint) = tokio::io::duplex(CHUNK);
            slot.send(Request {
                ready,
                ended,
                endpoint,
            });
            let reset = timeout(PROGRESS, reply)
                .await?
                .map_err(|_| disconnected())??;
            if !self.available() {
                return Err(disconnected());
            }
            Ok(Box::new(AppStream {
                io,
                stopped: self.stopped.clone(),
                reset,
                _cancel: cancel,
            }) as Channel)
        })
    }
}

type Ready = oneshot::Sender<io::Result<Arc<AtomicBool>>>;

struct Request {
    ready: Ready,
    ended: oneshot::Receiver<()>,
    endpoint: DuplexStream,
}

struct AppStream {
    io: DuplexStream,
    stopped: Arc<AtomicBool>,
    reset: Arc<AtomicBool>,
    // Dropping the edge's stream cancels a stalled write or read as well.
    _cancel: oneshot::Sender<()>,
}

impl AppStream {
    fn active(&mut self) -> io::Result<Pin<&mut DuplexStream>> {
        if self.reset.load(Ordering::Acquire) {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(disconnected());
        }
        Ok(Pin::new(&mut self.io))
    }
}

impl AsyncRead for AppStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = buf.filled().len();
        let result = self.active()?.poll_read(cx, buf);
        // The actor may have dropped the endpoint between the first
        // check and this read. Never turn a concurrent RESET into EOF.
        if result.is_ready() && buf.filled().len() == start {
            self.active()?;
        }
        result
    }
}

impl AsyncWrite for AppStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.active()?.poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.active()?.poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.active()?.poll_shutdown(cx)
    }
}

struct Frame {
    id: u32,
    kind: u8,
    bytes: Vec<u8>,
}

impl Frame {
    fn control(id: u32, kind: u8) -> Self {
        Self {
            id,
            kind,
            bytes: Vec::new(),
        }
    }

    async fn read(port: &mut (impl AsyncRead + Unpin), session: Uuid) -> io::Result<Self> {
        let mut header = [0u8; 23];
        // Quiet streams may stay open. A partially written frame may not.
        port.read_exact(&mut header[..1]).await?;
        timeout(PROGRESS, async {
            port.read_exact(&mut header[1..]).await?;
            let id = u32::from_be_bytes(header[16..20].try_into().unwrap());
            let kind = header[20];
            let len = u16::from_be_bytes([header[21], header[22]]) as usize;
            if &header[..16] != session.as_bytes()
                || id == 0
                || !(OPEN..=CLOSED).contains(&kind)
                || len > CHUNK
                || (len != 0) != (kind == DATA)
            {
                return Err(invalid());
            }
            let mut bytes = vec![0; len];
            port.read_exact(&mut bytes).await?;
            Ok(Self { id, kind, bytes })
        })
        .await?
    }

    async fn send(self, port: &mut (impl AsyncWrite + Unpin), session: Uuid) -> io::Result<()> {
        let mut header = [0; 23];
        header[..16].copy_from_slice(session.as_bytes());
        header[16..20].copy_from_slice(&self.id.to_be_bytes());
        header[20] = self.kind;
        header[21..].copy_from_slice(&(self.bytes.len() as u16).to_be_bytes());
        timeout(PROGRESS, async {
            port.write_all(&header).await?;
            port.write_all(&self.bytes).await
        })
        .await?
    }
}

enum Endpoint {
    Verifying,
    Open(Channel),
    Closing,
}

/// One DATA in flight per direction. ACK means the *local endpoint* consumed
/// this whole chunk. Never wait on one stream while another could progress.
struct Stream {
    id: u32,
    endpoint: Endpoint,
    opening: Option<Ready>,
    cancelled: Option<oneshot::Receiver<()>>,
    deadline: Option<Pin<Box<Sleep>>>,
    waiting_ack: bool,
    sent_fin: bool,
    incoming: Vec<u8>,
    offset: usize,
    received_fin: bool,
    shutdown: bool,
    reset: Arc<AtomicBool>,
}

impl Stream {
    fn new(id: u32, endpoint: Endpoint) -> Self {
        Self {
            id,
            endpoint,
            opening: None,
            cancelled: None,
            deadline: None,
            waiting_ack: false,
            sent_fin: false,
            incoming: Vec::new(),
            offset: 0,
            received_fin: false,
            shutdown: false,
            reset: Arc::default(),
        }
    }

    /// Keep the ID and flow-control state until CLOSE/CLOSED crosses the
    /// wire. Earlier frames in the opposite direction can still be in flight.
    fn cancel(&mut self) -> Frame {
        self.endpoint = Endpoint::Closing;
        self.deadline = Some(Box::pin(sleep(PROGRESS)));
        let kind = if self.cancelled.is_some() {
            CLOSE
        } else {
            RESET
        };
        Frame::control(self.id, kind)
    }

    fn receive(&mut self, frame: Frame) -> io::Result<Option<Frame>> {
        if self.reset.load(Ordering::Acquire) || matches!(self.endpoint, Endpoint::Verifying) {
            return Err(invalid());
        }
        if frame.kind == RESET && self.cancelled.is_some() {
            // Publish the error before dropping the duplex peer wakes
            // readers. A failed guest verification may precede READY.
            self.reset.store(true, Ordering::Release);
            if let Some(ready) = self.opening.take() {
                let _ = ready.send(Err(io::ErrorKind::ConnectionReset.into()));
            }
            return Ok(matches!(self.endpoint, Endpoint::Open(_)).then(|| self.cancel()));
        }
        if let Some(ready) = self.opening.take() {
            if frame.kind != READY {
                return Err(invalid());
            }
            if matches!(self.endpoint, Endpoint::Open(_)) {
                self.deadline = None;
                if ready.send(Ok(self.reset.clone())).is_err() {
                    return Ok(Some(self.cancel()));
                }
            }
            return Ok(None);
        }
        match frame.kind {
            DATA if !self.received_fin && self.incoming.is_empty() => {
                self.incoming = frame.bytes;
                self.offset = 0;
            }
            ACK if self.waiting_ack => self.waiting_ack = false,
            FIN if !self.received_fin && self.incoming.is_empty() => self.received_fin = true,
            _ => return Err(invalid()),
        }
        Ok(None)
    }

    fn poll(&mut self, cx: &mut Context<'_>, scratch: &mut [u8]) -> Poll<io::Result<Frame>> {
        if let Some(timer) = &mut self.deadline
            && timer.as_mut().poll(cx).is_ready()
        {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        let Endpoint::Open(io) = &mut self.endpoint else {
            return Poll::Pending;
        };
        if let Some(cancel) = &mut self.cancelled
            && Pin::new(cancel).poll(cx).is_ready()
        {
            return Poll::Ready(Ok(self.cancel()));
        }
        if self.opening.is_some() {
            return Poll::Pending;
        }
        let mut io = Pin::new(io);
        while self.offset < self.incoming.len() {
            match io.as_mut().poll_write(cx, &self.incoming[self.offset..]) {
                Poll::Ready(Ok(0) | Err(_)) => return Poll::Ready(Ok(self.cancel())),
                Poll::Ready(Ok(n)) => self.offset += n,
                Poll::Pending => break,
            }
        }
        if !self.incoming.is_empty() && self.offset == self.incoming.len() {
            self.incoming.clear();
            self.offset = 0;
            return Poll::Ready(Ok(Frame::control(self.id, ACK)));
        }
        if self.received_fin && !self.shutdown {
            match io.as_mut().poll_shutdown(cx) {
                Poll::Ready(Ok(())) => self.shutdown = true,
                Poll::Ready(Err(_)) => return Poll::Ready(Ok(self.cancel())),
                Poll::Pending => (),
            }
        }
        if !self.waiting_ack && !self.sent_fin {
            let mut buf = ReadBuf::new(scratch);
            match io.poll_read(cx, &mut buf) {
                Poll::Ready(Ok(())) if buf.filled().is_empty() => {
                    self.sent_fin = true;
                    return Poll::Ready(Ok(Frame::control(self.id, FIN)));
                }
                Poll::Ready(Ok(())) => {
                    self.waiting_ack = true;
                    return Poll::Ready(Ok(Frame {
                        id: self.id,
                        kind: DATA,
                        bytes: buf.filled().to_vec(),
                    }));
                }
                Poll::Ready(Err(_)) => return Poll::Ready(Ok(self.cancel())),
                Poll::Pending => (),
            }
        }
        Poll::Pending
    }
}

#[derive(Default)]
struct Streams {
    active: VecDeque<Stream>,
    last: u32,
}

impl Streams {
    fn next_id(&mut self) -> io::Result<u32> {
        self.last = self.last.checked_add(1).ok_or_else(invalid)?;
        Ok(self.last)
    }

    fn open(&mut self, request: Request) -> io::Result<Option<Frame>> {
        if self.active.len() == MAX_STREAMS {
            let _ = request.ready.send(Err(io::ErrorKind::WouldBlock.into()));
            return Ok(None);
        }
        if request.ready.is_closed() {
            return Ok(None);
        }
        let id = self.next_id()?;
        let mut stream = Stream::new(id, Endpoint::Open(Box::new(request.endpoint)));
        stream.opening = Some(request.ready);
        stream.cancelled = Some(request.ended);
        stream.deadline = Some(Box::pin(sleep(PROGRESS)));
        self.active.push_back(stream);
        Ok(Some(Frame::control(id, OPEN)))
    }

    fn receive(
        &mut self,
        frame: Frame,
        side: &Side<'_>,
        checks: &mut Verifications,
    ) -> io::Result<Option<Frame>> {
        let id = frame.id;
        if let Side::Guest(connect) = side
            && frame.kind == OPEN
        {
            if self.active.len() == MAX_STREAMS || id != self.next_id()? {
                return Err(invalid());
            }
            // Reserve before starting the check. Cancellation can free this
            // stream before blocking socket verification has finished, so
            // independently cap the checks, including cancelled ones.
            let mut stream = Stream::new(id, Endpoint::Verifying);
            let reply = if checks.len() == MAX_STREAMS {
                Some(stream.cancel())
            } else {
                let check = connect();
                checks.spawn(async move { (id, check.await) });
                None
            };
            self.active.push_back(stream);
            return Ok(reply);
        }
        let index = self
            .active
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(invalid)?;
        if matches!(side, Side::Guest(_)) && frame.kind == CLOSE {
            self.active.remove(index);
            return Ok(Some(Frame::control(id, CLOSED)));
        }
        let stream = &mut self.active[index];
        if matches!(side, Side::Broker(_))
            && frame.kind == CLOSED
            && matches!(stream.endpoint, Endpoint::Closing)
        {
            self.active.remove(index);
            return Ok(None);
        }
        stream.receive(frame)
    }

    fn verified(&mut self, (id, result): (u32, io::Result<Channel>)) -> Option<Frame> {
        // A CLOSE can win the race. IDs never repeat, so a late socket
        // cannot be attached to a replacement stream.
        let stream = self.active.iter_mut().find(|s| s.id == id)?;
        Some(match result {
            Ok(app) => {
                stream.endpoint = Endpoint::Open(app);
                Frame::control(id, READY)
            }
            Err(_) => stream.cancel(),
        })
    }

    fn poll(&mut self, cx: &mut Context<'_>, scratch: &mut [u8]) -> Poll<io::Result<Frame>> {
        for _ in 0..self.active.len() {
            let ready = self.active[0].poll(cx, scratch);
            self.active.rotate_left(1);
            if ready.is_ready() {
                return ready;
            }
        }
        Poll::Pending
    }
}

type Verifications = JoinSet<(u32, io::Result<Channel>)>;

enum Side<'a> {
    Broker(&'a mut mpsc::Receiver<Request>),
    Guest(&'a (dyn Fn() -> Opening<'static> + Sync)),
}

async fn run(
    port: impl AsyncRead + AsyncWrite + Unpin,
    session: Uuid,
    mut side: Side<'_>,
) -> io::Result<()> {
    let (mut read, mut write) = tokio::io::split(port);
    // Either side can write while the other is blocked on a full serial
    // buffer. Drain up to the outstanding open, ACK, data and close per ID.
    let (send, mut frames) = mpsc::channel(MAX_STREAMS * 4);
    let reader = async {
        loop {
            let frame = Frame::read(&mut read, session).await?;
            send.send(frame).await.map_err(|_| disconnected())?;
        }
    };
    let actor = async {
        let mut streams = Streams::default();
        let mut checks = Verifications::new();
        let mut scratch = vec![0; CHUNK];
        loop {
            let frame = tokio::select! {
                incoming = frames.recv() => streams.receive(incoming.ok_or_else(disconnected)?, &side, &mut checks)?,
                Some(result) = checks.join_next() => streams.verified(result.map_err(|_| disconnected())?),
                request = async {
                    match &mut side {
                        Side::Broker(queue) => queue.recv().await,
                        Side::Guest(_) => pending().await,
                    }
                } => streams.open(request.ok_or_else(disconnected)?)?,
                ready = poll_fn(|cx| streams.poll(cx, &mut scratch)) => Some(ready?),
            };
            if let Some(frame) = frame {
                frame.send(&mut write, session).await?;
            }
        }
    };
    tokio::select! {
        result = reader => result,
        result = actor => result,
    }
}

/// Called by the private guest launcher only after the supervised listener is ready.
pub async fn serve_guest(listener: &VerifiedListener) -> io::Result<()> {
    if listener.address() != (Ipv4Addr::LOCALHOST, APP_PORT).into() {
        return Err(invalid());
    }
    if std::fs::read_to_string("/sys/class/virtio-ports/vport0p1/name")?.trim() != "parcela.review"
    {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open("/dev/vport0p1")?;
    if !file.metadata()?.file_type().is_char_device() {
        return Err(invalid());
    }
    // SAFETY: File owns this descriptor and keeps it open and unchanged
    // for the registration's lifetime. Port only borrows it for read/write.
    let mut port = Port(unsafe { AsyncFd::register(file)? });
    let mut challenge = [0; 32];
    timeout(PROGRESS, async {
        port.write_all(PREFACE).await?;
        port.read_exact(&mut challenge).await?;
        port.write_all(&challenge).await
    })
    .await??;
    let session = Uuid::from_bytes(challenge[16..].try_into().unwrap());
    let connect = || -> Opening<'static> {
        let listener = listener.clone();
        Box::pin(async move {
            let app = listener.connect().await.map_err(|_| disconnected())?;
            app.set_nodelay(true)?;
            Ok(Box::new(app) as Channel)
        })
    };
    run(port, session, Side::Guest(&connect)).await
}

// A virtio port is a non-blocking character device, not a network socket.
struct Port(AsyncFd<File>);

impl AsyncRead for Port {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut ready = std::task::ready!(self.0.poll_read_ready(cx))?;
            if let Ok(result) = ready.try_io(|fd| fd.get_ref().read(buf.initialize_unfilled())) {
                buf.advance(result?);
                return Poll::Ready(Ok(()));
            }
        }
    }
}

impl AsyncWrite for Port {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut ready = std::task::ready!(self.0.poll_write_ready(cx))?;
            if let Ok(result) = ready.try_io(|fd| fd.get_ref().write(buf)) {
                return Poll::Ready(result);
            }
        }
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::review) struct Peer {
        port: UnixStream,
        session: Uuid,
    }

    impl Peer {
        pub(in crate::review) async fn attach() -> (ReviewChannel, Self) {
            let (broker, mut port) = UnixStream::pair().unwrap();
            let launch = Uuid::new_v4();
            let (backend, session) = tokio::join!(ReviewChannel::attach(launch, broker), async {
                port.write_all(PREFACE).await.unwrap();
                let mut hello = [0; 32];
                port.read_exact(&mut hello).await.unwrap();
                assert_eq!(&hello[..16], launch.as_bytes());
                port.write_all(&hello).await.unwrap();
                Uuid::from_slice(&hello[16..]).unwrap()
            });
            let backend = backend.unwrap();
            assert_eq!(backend.launch(), launch);
            assert_ne!(launch, session);
            (backend, Self { port, session })
        }

        async fn receive(&mut self, id: u32, kind: u8) -> Vec<u8> {
            let frame = timeout(
                Duration::from_secs(1),
                Frame::read(&mut self.port, self.session),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!((frame.id, frame.kind), (id, kind));
            frame.bytes
        }

        async fn send(&mut self, id: u32, kind: u8, bytes: &[u8]) {
            Frame {
                id,
                kind,
                bytes: bytes.to_vec(),
            }
            .send(&mut self.port, self.session)
            .await
            .unwrap();
        }

        pub(in crate::review) async fn accept(&mut self, id: u32) {
            self.receive(id, OPEN).await;
            self.send(id, READY, &[]).await;
        }

        async fn open(&mut self, backend: &ReviewChannel, id: u32) -> Channel {
            let (stream, _) = tokio::join!(backend.open(), self.accept(id));
            stream.unwrap()
        }
    }

    async fn rejected(backend: &ReviewChannel) {
        timeout(Duration::from_secs(1), backend.closed())
            .await
            .unwrap();
        assert!(!backend.available());
        assert!(backend.open().await.is_err());
    }

    #[tokio::test]
    async fn invalid_guest_messages_tear_down_all_streams() {
        for (id, kind, bytes) in [
            (0, DATA, vec![1]),
            (1, OPEN, vec![]),
            (1, DATA, vec![]),
            (1, DATA, vec![0; CHUNK + 1]),
            (1, READY, vec![]),
            (1, ACK, vec![]),
            (1, CLOSE, vec![]),
            (1, CLOSED, vec![]),
            (1, FIN, vec![0]),
            (1, 255, vec![]),
            (4, DATA, vec![1]),
        ] {
            let (backend, mut peer) = Peer::attach().await;
            let _first = peer.open(&backend, 1).await;
            let mut second = peer.open(&backend, 2).await;
            peer.send(id, kind, &bytes).await;
            rejected(&backend).await;
            assert!(second.write_all(b"after failure").await.is_err());
        }
    }

    #[tokio::test]
    async fn old_session_and_closed_id_cannot_reach_the_next_stream() {
        for old_session in [false, true] {
            let (backend, mut peer) = Peer::attach().await;
            drop(peer.open(&backend, 1).await);
            peer.receive(1, CLOSE).await;
            // A valid response already in flight may cross the close.
            peer.send(1, DATA, b"late").await;
            peer.send(1, CLOSED, &[]).await;
            let _second = peer.open(&backend, 2).await;
            if old_session {
                peer.session = Uuid::new_v4();
                peer.send(2, DATA, b"wrong session").await;
            } else {
                peer.send(1, DATA, b"stale").await;
            }
            rejected(&backend).await;
        }
    }

    #[tokio::test]
    async fn half_close_preserves_responses_but_data_after_fin_is_fatal() {
        let (backend, mut peer) = Peer::attach().await;
        let mut stream = peer.open(&backend, 1).await;
        stream.shutdown().await.unwrap();
        peer.receive(1, FIN).await;
        peer.send(1, DATA, b"hello").await;
        peer.receive(1, ACK).await;
        peer.send(1, FIN, &[]).await;
        let mut body = Vec::new();
        timeout(Duration::from_secs(1), stream.read_to_end(&mut body))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(body, b"hello");
        peer.send(1, DATA, b"too late").await;
        rejected(&backend).await;
    }

    #[tokio::test]
    async fn unread_stream_does_not_ack_extra_data_and_can_be_cancelled() {
        let (backend, mut peer) = Peer::attach().await;
        let first = peer.open(&backend, 1).await;
        peer.send(1, DATA, &vec![1; CHUNK]).await;
        peer.receive(1, ACK).await;
        peer.send(1, DATA, b"blocked").await;
        let mut second = peer.open(&backend, 2).await;
        second.write_all(b"pass").await.unwrap();
        assert_eq!(peer.receive(2, DATA).await, b"pass");
        drop(first);
        peer.receive(1, CLOSE).await;
        peer.send(1, CLOSED, &[]).await;
        peer.send(2, ACK, &[]).await;
        second.write_all(b"again").await.unwrap();
        assert_eq!(peer.receive(2, DATA).await, b"again");
        drop(backend);
        assert!(second.write_all(b"after drop").await.is_err());
        assert_eq!(
            timeout(Duration::from_secs(1), peer.port.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn excess_credit_or_peer_exit_stops_the_channel() {
        for disconnect in [false, true] {
            let (backend, mut peer) = Peer::attach().await;
            let _stream = peer.open(&backend, 1).await;
            peer.send(1, DATA, &vec![0; CHUNK]).await;
            peer.receive(1, ACK).await;
            peer.send(1, DATA, b"no space").await;
            if disconnect {
                drop(peer);
            } else {
                peer.send(1, DATA, b"over credit").await;
            }
            rejected(&backend).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_guest_cannot_hold_boot_open() {
        let (broker, _guest) = UnixStream::pair().unwrap();
        assert_eq!(
            ReviewChannel::attach(Uuid::new_v4(), broker)
                .await
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::TimedOut
        );
    }
    #[tokio::test]
    async fn a_different_launch_or_session_cannot_answer_the_challenge() {
        for index in [0, 16] {
            let (broker, mut guest) = UnixStream::pair().unwrap();
            let (result, _) = tokio::join!(ReviewChannel::attach(Uuid::new_v4(), broker), async {
                guest.write_all(PREFACE).await.unwrap();
                let mut hello = [0; 32];
                guest.read_exact(&mut hello).await.unwrap();
                hello[index] ^= 1;
                guest.write_all(&hello).await.unwrap();
            });
            assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[tokio::test]
    async fn cancelled_open_releases_the_id_with_or_without_a_late_ready() {
        for late_ready in [true, false] {
            let (backend, mut peer) = Peer::attach().await;
            let mut opening = backend.open();
            tokio::select! {
                _ = peer.receive(1, OPEN) => (),
                _ = &mut opening => panic!("admitted before READY"),
            }
            drop(opening);
            peer.receive(1, CLOSE).await;
            if late_ready {
                peer.send(1, READY, &[]).await;
            }
            peer.send(1, CLOSED, &[]).await;
            let _stream = peer.open(&backend, 2).await;
        }
    }

    #[tokio::test]
    async fn reset_interrupts_pending_body_and_releases_only_that_slot_after_closed() {
        let (backend, mut peer) = Peer::attach().await;
        let mut stream = peer.open(&backend, 1).await;
        let mut sibling = peer.open(&backend, 2).await;
        let mut held = Vec::new();
        for id in 3..=MAX_STREAMS as u32 {
            held.push(peer.open(&backend, id).await);
        }
        peer.send(1, DATA, b"x").await;
        peer.receive(1, ACK).await;
        assert_eq!(stream.read_u8().await.unwrap(), b'x');
        let mut pending = Box::pin(stream.read_u8());
        assert!(
            poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        peer.send(1, RESET, &[]).await;
        peer.receive(1, CLOSE).await;
        assert_eq!(
            pending.await.unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
        assert_eq!(
            stream.write_all(b"y").await.unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
        assert!(matches!(backend.open().await, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        peer.send(1, CLOSED, &[]).await;
        peer.send(2, DATA, b"z").await;
        peer.receive(2, ACK).await;
        assert_eq!(sibling.read_u8().await.unwrap(), b'z');
        let _replacement = peer.open(&backend, MAX_STREAMS as u32 + 1).await;
    }

    #[tokio::test]
    async fn reset_before_ready_refuses_only_the_failed_open() {
        let (backend, mut peer) = Peer::attach().await;
        let (result, _) = tokio::join!(backend.open(), async {
            peer.receive(1, OPEN).await;
            peer.send(1, RESET, &[]).await;
            peer.receive(1, CLOSE).await;
            peer.send(1, CLOSED, &[]).await;
        });
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::ConnectionReset));
        let _next = peer.open(&backend, 2).await;
    }

    type Check = oneshot::Sender<io::Result<Channel>>;

    // Hold each verification at an explicit barrier. Only the guest test
    // supplies a fake connector. The actual guest requires a pinned listener.
    fn guest() -> (Peer, mpsc::Receiver<Check>) {
        let (port, guest) = UnixStream::pair().unwrap();
        let session = Uuid::new_v4();
        let (start, checks) = mpsc::channel(MAX_STREAMS);
        tokio::spawn(async move {
            let connect = || -> Opening<'static> {
                let (finish, result) = oneshot::channel();
                start.try_send(finish).unwrap();
                Box::pin(async move { result.await.unwrap() })
            };
            let _ = run(guest, session, Side::Guest(&connect)).await;
        });
        (Peer { port, session }, checks)
    }

    async fn begin(peer: &mut Peer, checks: &mut mpsc::Receiver<Check>, id: u32) -> Check {
        peer.send(id, OPEN, &[]).await;
        timeout(Duration::from_secs(1), checks.recv())
            .await
            .unwrap()
            .unwrap()
    }

    fn finish(check: Check) -> DuplexStream {
        let (app, endpoint) = tokio::io::duplex(CHUNK);
        assert!(check.send(Ok(Box::new(endpoint))).is_ok());
        app
    }

    #[tokio::test]
    async fn slow_verification_does_not_block_other_opens_data_acks_or_close() {
        let (mut peer, mut checks) = guest();
        let slow = begin(&mut peer, &mut checks, 1).await;
        let mut app = finish(begin(&mut peer, &mut checks, 2).await);
        peer.receive(2, READY).await;
        peer.send(2, DATA, b"x").await;
        peer.receive(2, ACK).await;
        assert_eq!(app.read_u8().await.unwrap(), b'x');
        app.write_all(b"reply").await.unwrap();
        assert_eq!(peer.receive(2, DATA).await, b"reply");
        peer.send(2, ACK, &[]).await;
        peer.send(1, CLOSE, &[]).await;
        peer.receive(1, CLOSED).await;

        // Its late connection must be dropped without a READY.
        let mut late = finish(slow);
        assert_eq!(
            timeout(Duration::from_secs(1), late.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        let failed = begin(&mut peer, &mut checks, 3).await;
        assert!(failed.send(Err(disconnected())).is_ok());
        peer.receive(3, RESET).await;
        peer.send(3, CLOSE, &[]).await;
        peer.receive(3, CLOSED).await;
        app.write_all(b"still open").await.unwrap();
        assert_eq!(peer.receive(2, DATA).await, b"still open");
    }

    #[tokio::test]
    async fn cancellation_churn_cannot_exceed_the_verification_budget() {
        let (mut peer, mut checks) = guest();
        let mut held = Vec::new();
        for id in 1..=MAX_STREAMS as u32 {
            held.push(begin(&mut peer, &mut checks, id).await);
            peer.send(id, CLOSE, &[]).await;
            peer.receive(id, CLOSED).await;
        }
        let id = MAX_STREAMS as u32 + 1;
        peer.send(id, OPEN, &[]).await;
        peer.receive(id, RESET).await;
        assert!(checks.try_recv().is_err());
        peer.send(id, CLOSE, &[]).await;
        peer.receive(id, CLOSED).await;
        let mut late = finish(held.pop().unwrap());
        assert_eq!(
            timeout(Duration::from_secs(1), late.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        let _app = finish(begin(&mut peer, &mut checks, id + 1).await);
        peer.receive(id + 1, READY).await;
    }

    #[tokio::test]
    async fn partial_frames_and_unacknowledged_closes_expire() {
        async fn abandoned(partial: bool) {
            let (backend, mut peer) = Peer::attach().await;
            let stream = peer.open(&backend, 1).await;
            if partial {
                peer.port
                    .write_all(&peer.session.as_bytes()[..1])
                    .await
                    .unwrap();
            } else {
                drop(stream);
                peer.receive(1, CLOSE).await;
            }
            timeout(PROGRESS + Duration::from_secs(1), backend.closed())
                .await
                .unwrap();
            assert!(!backend.available());
        }
        tokio::join!(abandoned(false), abandoned(true));
    }
}
