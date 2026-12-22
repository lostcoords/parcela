//! A live quota can shrink without revoking an existing stream. Only the
//! next admission is affected. Permits follow transport work through drain.
use std::sync::{Arc, Mutex};

struct Count {
    limit: usize,
    used: usize,
}
// Idle local sockets have their own small account budget. They cannot
// consume permits reserved for active requests or dashboard controls.
pub(super) struct Quota {
    active: Mutex<Count>,
    pub idle: Arc<tokio::sync::Semaphore>,
}
pub(super) struct Permit(Arc<Quota>);
impl Quota {
    pub fn new(limit: usize) -> Self {
        Self {
            active: Mutex::new(Count { limit, used: 0 }),
            idle: Arc::new(tokio::sync::Semaphore::new(super::IDLE_UPSTREAMS)),
        }
    }
    pub fn limit(&self) -> usize {
        self.active.lock().expect("quota").limit
    }
    pub fn used(&self) -> usize {
        self.active.lock().expect("quota").used
    }
    pub fn resize(&self, limit: usize) {
        self.active.lock().expect("quota").limit = limit;
    }
    pub fn take(self: &Arc<Self>) -> Option<Permit> {
        let mut count = self.active.lock().expect("quota");
        if count.used >= count.limit {
            return None;
        }
        count.used += 1;
        Some(Permit(self.clone()))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.active.lock().expect("quota").used -= 1;
    }
}

#[test]
fn lower_a_live_quota_without_losing_or_overcommitting_permits() {
    let q = Arc::new(Quota::new(2));
    let first = q.take().unwrap();
    let second = q.take().unwrap();
    assert_eq!(q.used(), 2);
    assert!(q.take().is_none());
    q.resize(1);
    drop(first);
    assert_eq!(q.used(), 1);
    assert!(q.take().is_none());
    drop(second);
    assert_eq!(q.used(), 0);
    let _next = q.take().unwrap();
    q.resize(2);
    let _last = q.take().unwrap();
    assert!(q.take().is_none());
}
