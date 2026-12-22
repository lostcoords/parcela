//! Only enabled by the opt-in benchmarks, run serially. These samples
//! never leave the fixture and don't change the production wire format.
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

type Samples = BTreeMap<&'static str, Vec<u128>>;
static SAMPLES: Mutex<Option<Samples>> = Mutex::new(None);

pub(super) struct Profile;
pub(super) fn start() -> Profile {
    *SAMPLES.lock().unwrap() = Some(BTreeMap::new());
    Profile
}

pub(in crate::machine::account::routes) fn record(stage: &'static str, duration: Duration) {
    if let Some(samples) = SAMPLES.lock().unwrap().as_mut() {
        samples.entry(stage).or_default().push(duration.as_micros());
    }
}
pub(in crate::machine::account::routes) fn lap(start: &mut Instant, stage: &'static str) {
    record(stage, start.elapsed());
    *start = Instant::now();
}

impl Drop for Profile {
    fn drop(&mut self) {
        for (stage, mut samples) in SAMPLES.lock().unwrap().take().unwrap_or_default() {
            samples.sort_unstable();
            let n = samples.len();
            let [p50, p95, p99, max] =
                [50, 95, 99, 100].map(|p| samples[(n * p).div_ceil(100) - 1]);
            eprintln!("profile {stage} n={n} p50/p95/p99/max us={p50}/{p95}/{p99}/{max}");
        }
    }
}
