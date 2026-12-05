use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
pub(crate) struct ManualClock(pub AtomicU64);
impl SchedulingClock for ManualClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
pub(crate) struct Injected(pub Arc<Mutex<Observations>>);
impl ObservationProvider for Injected {
    fn observe(&mut self) -> Observations {
        *self.0.lock().unwrap()
    }
}
pub(crate) fn healthy() -> Observations {
    Observations {
        available_memory: Observation::Known(8 * 1024 * 1024 * 1024),
        total_memory: Observation::Known(16 * 1024 * 1024 * 1024),
        cpu_percent: Observation::Known(20),
        logical_processors: Observation::Known(8),
        power: Observation::Known(PowerSource::Ac),
        battery_saver: Observation::Known(false),
    }
}
fn setup() -> (Scheduler, Arc<Mutex<Observations>>, Arc<ManualClock>) {
    let observations = Arc::new(Mutex::new(healthy()));
    let clock = Arc::new(ManualClock(AtomicU64::new(0)));
    let scheduler = Scheduler::new(
        4,
        SchedulingConfig {
            mode: SchedulingMode::Adaptive,
            ..SchedulingConfig::default()
        },
        Box::new(Injected(observations.clone())),
        clock.clone(),
    )
    .unwrap();
    (scheduler, observations, clock)
}
#[test]
fn fixed_never_observes() {
    struct Forbidden;
    impl ObservationProvider for Forbidden {
        fn observe(&mut self) -> Observations {
            panic!("fixed mode must not observe")
        }
    }
    let s = Scheduler::new(
        4,
        SchedulingConfig::default(),
        Box::new(Forbidden),
        Arc::new(MonotonicClock::default()),
    )
    .unwrap();
    assert_eq!(s.snapshot().target, 4);
}
#[test]
fn healthy_recovery_ramps_and_never_exceeds_maximum() {
    let (s, _, c) = setup();
    assert_eq!(s.snapshot().target, 1);
    for seconds in [10, 20, 30, 40, 50] {
        c.0.store(seconds, Ordering::SeqCst);
        assert_eq!(s.snapshot().target, ((seconds / 10 + 1) as usize).min(4));
    }
}
#[test]
fn low_memory_caps_dispatch() {
    let (s, o, _) = setup();
    o.lock().unwrap().available_memory = Observation::Known(768 * 1024 * 1024);
    let snapshot = s.snapshot();
    assert_eq!(snapshot.target, 1);
    assert_eq!(snapshot.restriction, DispatchRestriction::LowMemory);
}
#[test]
fn critical_memory_pauses_and_recovers_only_after_hold() {
    let (s, o, c) = setup();
    o.lock().unwrap().available_memory = Observation::Known(128 * 1024 * 1024);
    assert_eq!(s.snapshot().target, 0);
    *o.lock().unwrap() = healthy();
    c.0.store(1, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 0);
    c.0.store(10, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 0);
    c.0.store(11, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 1);
}
#[test]
fn cpu_pressure_caps_and_critical_cpu_pauses() {
    let (s, o, c) = setup();
    o.lock().unwrap().cpu_percent = Observation::Known(90);
    assert_eq!(s.snapshot().restriction, DispatchRestriction::HighCpu);
    o.lock().unwrap().cpu_percent = Observation::Known(99);
    c.0.store(1, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 0);
}
#[test]
fn unknown_and_failed_signals_use_bounded_fallback() {
    for failed in [false, true] {
        let (s, o, _) = setup();
        let mut obs = Observations::default();
        if failed {
            obs.available_memory = Observation::Failed;
            obs.cpu_percent = Observation::Failed;
        }
        *o.lock().unwrap() = obs;
        assert_eq!(s.snapshot().target, 1);
        assert_eq!(s.snapshot().restriction, DispatchRestriction::Observations);
    }
}
#[test]
fn power_and_battery_saver_restrict_dispatch() {
    for battery in [false, true] {
        let (s, o, _) = setup();
        if battery {
            o.lock().unwrap().power = Observation::Known(PowerSource::Battery);
        } else {
            o.lock().unwrap().battery_saver = Observation::Known(true);
        }
        assert_eq!(s.snapshot().target, 1);
        assert_eq!(s.snapshot().restriction, DispatchRestriction::Power);
    }
}
#[test]
fn observation_frequency_is_bounded() {
    let (s, o, c) = setup();
    assert_eq!(s.snapshot().target, 1);
    o.lock().unwrap().available_memory = Observation::Known(1);
    for _ in 0..100 {
        assert_eq!(s.snapshot().target, 1);
    }
    c.0.store(1, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 0);
}
#[test]
fn hysteresis_resets_recovery_on_borderline_observations() {
    let (s, o, c) = setup();
    assert_eq!(s.snapshot().target, 1);
    o.lock().unwrap().cpu_percent = Observation::Known(75);
    c.0.store(9, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 1);
    *o.lock().unwrap() = healthy();
    c.0.store(10, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 1);
    c.0.store(19, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 1);
    c.0.store(20, Ordering::SeqCst);
    assert_eq!(s.snapshot().target, 2);
}
#[test]
fn invalid_thresholds_and_intervals_are_rejected() {
    let base = SchedulingConfig::default();
    for config in [
        SchedulingConfig {
            observation_interval: Duration::ZERO,
            ..base
        },
        SchedulingConfig {
            recovery_interval: Duration::ZERO,
            ..base
        },
        SchedulingConfig {
            critical_memory_bytes: base.low_memory_bytes,
            ..base
        },
        SchedulingConfig {
            high_cpu_percent: 101,
            ..base
        },
    ] {
        assert!(config.validate().is_err());
    }
}
#[test]
fn malformed_observations_cannot_enable_unrestricted_dispatch() {
    let (s, o, _) = setup();
    let mut obs = healthy();
    obs.available_memory = Observation::Known(u64::MAX);
    obs.cpu_percent = Observation::Known(255);
    obs.logical_processors = Observation::Known(0);
    *o.lock().unwrap() = obs;
    assert_eq!(s.snapshot().target, 1);
}
#[cfg(windows)]
#[test]
fn windows_observation_smoke_is_non_destructive() {
    let mut provider = SystemObservationProvider::default();
    let first = provider.observe();
    assert!(matches!(first.available_memory,Observation::Known(n) if n>0));
    assert!(matches!(first.total_memory,Observation::Known(n) if n>0));
    assert!(matches!(first.logical_processors,Observation::Known(n) if n>0));
    assert_eq!(first.cpu_percent, Observation::Unavailable);
    let second = provider.observe();
    assert!(!matches!(second.cpu_percent,Observation::Known(n) if n>100));
}
