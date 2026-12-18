//! One dashboard session, one worker and one outstanding frame. No guest
//! listener, URL, HTML, browser protocol or input strings cross this boundary.
use super::{
    Github, Reply, Result, Uuid, admission::Plan, checks::Report, expired, guest, json, reply,
};
use crate::process::OwnedChild;
use std::{
    io::{Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const CLOSED: &str = "Interactive preview ended. Inspect the pull request again.";
const FAILED: &str = "Could not open the offline browser. Check KVM and rebuild the review image.";
const MAX: Duration = Duration::from_secs(300);
const IDLE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(150);

pub(super) fn boottime() -> Result<Duration> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is writable for the duration of clock_gettime.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) } != 0 {
        return Err(CLOSED);
    }
    Ok(Duration::new(t.tv_sec as u64, t.tv_nsec as u32))
}

fn input(value: &str) -> Option<[u8; 5]> {
    if value.len() > 12 {
        return None;
    }
    let mut parts = value.split(',');
    let mut number = || {
        let n = parts.next()?;
        if !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        n.parse::<u16>().ok()
    };
    let (op, x, y) = (number()?, number()?, number()?);
    if parts.next().is_some() {
        return None;
    }
    match (op, x, y) {
        (0 | 5..=8, 0, 0) | (1..=3, 0..=959, 0..=599) | (4, 32..=126, 0) => {
            let [a, b] = x.to_be_bytes();
            let [c, d] = y.to_be_bytes();
            Some([op as u8, a, b, c, d])
        }
        _ => None,
    }
}

type Frame = Result<Vec<u8>>;
pub(super) struct Live {
    owner: String,
    id: Uuid,
    pending: Option<Uuid>,
    sequence: u32,
    deadline: Duration,
    idle: Option<Duration>,
    commands: SyncSender<[u8; 5]>,
    frames: Receiver<Frame>,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    finished_at: Option<Duration>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Live {
    pub(super) fn start(owner: &str, plan: Plan, config: Github) -> Result<Self> {
        let deadline = boottime()? + MAX;
        let (commands, actions) = mpsc::sync_channel(1);
        let (send, frames) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker = thread::Builder::new()
            .name("parcela-review".into())
            .spawn(move || {
                let controller = Controller {
                    deadline,
                    stop: cancelled,
                    actions,
                    send,
                };
                if let Err(msg) = plan.interact(&config, &controller) {
                    let _ = controller.send.try_send(Err(msg));
                }
            })
            .map_err(|_| FAILED)?;
        let id = Uuid::new_v4();
        Ok(Self {
            owner: owner.into(),
            id,
            pending: Some(id),
            sequence: 1,
            deadline,
            idle: None,
            commands,
            frames,
            stop,
            worker,
            finished_at: None,
        })
    }

    pub(super) fn accepted(&self) -> Reply {
        reply(202, json!({"job":self.pending}))
    }

    pub(super) fn cancel(&mut self) {
        self.pending = None;
        self.stop.store(true, Ordering::Release);
    }

    pub(super) fn id(&self) -> Uuid {
        self.id
    }
    pub(super) fn open(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && !self.worker.is_finished()
    }
    pub(super) fn owner(&self) -> &str {
        &self.owner
    }

    pub(super) fn finished(&mut self) -> bool {
        if !boottime().is_ok_and(|now| now < self.deadline && self.idle.is_none_or(|end| now < end))
        {
            self.cancel();
        }
        if !self.worker.is_finished() {
            return false;
        }
        // Preserve an error briefly for the next poll, without letting
        // an abandoned tab monopolize the proxy after failed startup.
        let Ok(now) = boottime() else {
            return true;
        };
        self.pending.is_none()
            || now.saturating_sub(*self.finished_at.get_or_insert(now)) >= Duration::from_secs(5)
    }

    pub(super) fn handle(
        &mut self,
        method: &str,
        route: &str,
        owner: &str,
        header: Option<&str>,
    ) -> Reply {
        if owner != self.owner || self.stop.load(Ordering::Acquire) {
            return expired();
        }
        if method == "GET" && self.pending.is_some_and(|id| route == format!("?job={id}")) {
            let frame = match self.frames.try_recv() {
                Ok(frame) => frame,
                Err(mpsc::TryRecvError::Empty) => return self.accepted(),
                Err(mpsc::TryRecvError::Disconnected) => Err(CLOSED),
            };
            self.pending = None;
            match frame {
                Ok(bytes) if !self.worker.is_finished() => {
                    self.idle = boottime().ok().map(|now| now + IDLE);
                    if self.idle.is_some() {
                        return (200, "application/octet-stream", bytes);
                    }
                }
                Err(error) => {
                    self.cancel();
                    return reply(409, json!({"error":error}));
                }
                _ => {}
            }
            self.cancel();
            return expired();
        }
        if method != "POST" {
            return expired();
        }
        if route == format!("?stop={}", self.id) {
            self.cancel();
            return reply(200, json!({}));
        }
        if self.pending.is_some() || route != format!("?input={}&seq={}", self.id, self.sequence) {
            return reply(
                409,
                json!({"error":"A preview is active or this input has expired."}),
            );
        }
        let Some(packet) = header.and_then(input) else {
            return reply(400, json!({"error":"Invalid review input."}));
        };
        if self.commands.try_send(packet).is_err() {
            self.cancel();
            return expired();
        }
        self.idle = None;
        self.sequence += 1;
        self.pending = Some(Uuid::new_v4());
        self.accepted()
    }
}

pub(super) struct Controller {
    deadline: Duration,
    stop: Arc<AtomicBool>,
    actions: Receiver<[u8; 5]>,
    send: SyncSender<Frame>,
}

impl Controller {
    pub(super) fn active(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) || boottime()? >= self.deadline {
            Err(CLOSED)
        } else {
            Ok(())
        }
    }

    pub(super) fn run(
        &self,
        cmd: &mut Command,
        check: impl Fn() -> Result<()>,
        report: &Report,
    ) -> Result<()> {
        self.active()?;
        let (mut channel, peer) = UnixStream::pair().map_err(|_| FAILED)?;
        channel.set_read_timeout(Some(TICK)).map_err(|_| FAILED)?;
        channel.set_write_timeout(Some(TICK)).map_err(|_| FAILED)?;
        cmd.stdin(OwnedFd::from(peer))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = OwnedChild::from_child(cmd.spawn().map_err(|_| FAILED)?);
        cmd.stdin(Stdio::null());
        // Keep shutdown independent of network calls in the admission check.
        // Only this monitor owns the unreaped child and may signal it.
        let stop = self.stop.clone();
        let expiry = self.deadline;
        let result = thread::scope(|scope| {
            let (done, monitor) = mpsc::channel::<()>();
            scope.spawn(move || {
                while !stop.load(Ordering::Acquire) && boottime().is_ok_and(|now| now < expiry) {
                    if !matches!(child.poll(), Ok(None))
                        || !matches!(
                            monitor.recv_timeout(TICK),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        )
                    {
                        break;
                    }
                }
                child.kill_now();
            });
            let result = self.drive(&mut channel, check, report);
            drop(done);
            result
        });
        // A requested stop can close the socket while a frame is being
        // read. Classify that EOF as cancellation, not a guest failure.
        if result == Err(CLOSED) || self.stop.load(Ordering::Acquire) {
            report.ended();
        }
        result
    }

    fn drive(
        &self,
        channel: &mut UnixStream,
        check: impl Fn() -> Result<()>,
        report: &Report,
    ) -> Result<()> {
        let mut first = true;
        loop {
            let limit = boottime()? + Duration::from_secs(if first { 65 } else { 30 });
            let mut frame = vec![0; guest::FRAME];
            let mut rest = &mut frame[..];
            while !rest.is_empty() {
                self.active()?;
                if boottime()? >= limit {
                    return Err(FAILED);
                }
                match channel.read(rest) {
                    Ok(0) => return Err(FAILED),
                    Ok(n) => rest = &mut rest[n..],
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => return Err(FAILED),
                }
            }
            // Do not disclose a frame after a changed review, even if the
            // app already rendered it. Only the admitted tab can poll it.
            check()?;
            self.active()?;
            self.send.try_send(Ok(frame)).map_err(|_| CLOSED)?;
            if first {
                report.ready();
            }
            let mut checked = boottime()?;
            let idle = checked + IDLE;
            loop {
                self.active()?;
                if boottime()? >= idle {
                    return Err(CLOSED);
                }
                match self.actions.recv_timeout(TICK) {
                    Ok(packet) => {
                        // Input can mutate guest state. Revalidate authorization
                        // even if the last frame was only just issued.
                        check()?;
                        if boottime()? >= idle {
                            return Err(CLOSED);
                        }
                        channel.write_all(&packet).map_err(|_| CLOSED)?;
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(CLOSED),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if boottime()?.saturating_sub(checked) >= Duration::from_secs(20) {
                            check()?;
                            checked = boottime()?;
                        }
                    }
                }
            }
            first = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_sessions_and_idle_sessions_drop_queued_frames() {
        for (deadline, idle) in [
            (Duration::ZERO, None),
            (boottime().unwrap() + MAX, Some(Duration::ZERO)),
        ] {
            let (commands, _) = mpsc::sync_channel(1);
            let (send, frames) = mpsc::sync_channel(1);
            send.send(Ok(vec![1])).unwrap();
            let id = Uuid::new_v4();
            let mut live = Live {
                owner: "owner".into(),
                id,
                pending: Some(id),
                sequence: 1,
                deadline,
                idle,
                commands,
                frames,
                stop: Arc::new(AtomicBool::new(false)),
                worker: thread::spawn(|| {}),
                finished_at: None,
            };
            live.finished();
            assert!(live.stop.load(Ordering::Acquire));
            assert_eq!(
                live.handle("GET", &format!("?job={id}"), "owner", None).0,
                404
            );
        }
    }

    #[test]
    fn only_finite_input_commands_cross_the_boundary() {
        assert_eq!(input("1,959,599"), Some([1, 3, 191, 2, 87]));
        assert_eq!(input("4,65,0"), Some([4, 0, 65, 0, 0]));
        for bad in [
            "1,960,2", "2,1,600", "3,-1,10", "4,31,0", "4,127,0", "4,65,1", "5,1,0", "9,0,0",
            "0,0,0,0", "0,0", "+1,2,3",
        ] {
            assert!(input(bad).is_none(), "{bad}");
        }
    }
}
