//! Share one fresh observation among callers already waiting for it.
//! The batch belongs to a single source. Retiring the batch *before*
//! reading that source prevents a later caller borrowing an older result.
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) struct ScanBatch<T> {
    next: Mutex<Arc<OnceLock<T>>>,
    running: Mutex<()>,
}

impl<T> Default for ScanBatch<T> {
    fn default() -> Self {
        Self {
            next: Mutex::default(),
            running: Mutex::default(),
        }
    }
}

impl<T: Clone> ScanBatch<T> {
    pub fn read(&self, scan: impl FnOnce() -> T) -> T {
        let batch = self.next.lock().expect("next scan").clone();
        batch
            .get_or_init(|| {
                let _turn = self.running.lock().expect("scan in progress");
                *self.next.lock().expect("next scan") = Arc::default();
                scan()
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn a_check_arriving_mid_scan_never_inherits_that_result() {
        let scans = ScanBatch::default();
        std::thread::scope(|scope| {
            let (start, started) = std::sync::mpsc::channel();
            let (finish, done) = std::sync::mpsc::channel();
            let first = scope.spawn(|| {
                scans.read(move || {
                    start.send(()).unwrap();
                    done.recv_timeout(Duration::from_secs(5)).unwrap();
                    true
                })
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let next = scans.next.lock().unwrap().clone();
            assert!(next.get().is_none());
            finish.send(()).unwrap();
            assert!(first.join().unwrap());
            assert!(!scans.read(|| false));
            assert_eq!(next.get(), Some(&false));
            assert!(scans.read(|| true));
        });
    }
}
