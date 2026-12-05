//! System observations and bounded native dispatch policy; never a RAM sandbox.
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation<T> {
    Known(T),
    Unavailable,
    Failed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observations {
    pub available_memory: Observation<u64>,
    pub total_memory: Observation<u64>,
    pub cpu_percent: Observation<u8>,
    pub logical_processors: Observation<usize>,
    pub power: Observation<PowerSource>,
    pub battery_saver: Observation<bool>,
}
impl Default for Observations {
    fn default() -> Self {
        Self {
            available_memory: Observation::Unavailable,
            total_memory: Observation::Unavailable,
            cpu_percent: Observation::Unavailable,
            logical_processors: Observation::Unavailable,
            power: Observation::Unavailable,
            battery_saver: Observation::Unavailable,
        }
    }
}
/// Implementations must return promptly; callbacks run outside manager state.
pub trait ObservationProvider: Send {
    fn observe(&mut self) -> Observations;
}
pub trait SchedulingClock: Send + Sync {
    fn now(&self) -> Duration;
}
pub struct MonotonicClock(Instant);
impl Default for MonotonicClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}
impl SchedulingClock for MonotonicClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulingMode {
    Fixed,
    Adaptive,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulingConfig {
    pub mode: SchedulingMode,
    pub observation_interval: Duration,
    pub recovery_interval: Duration,
    pub critical_memory_bytes: u64,
    pub low_memory_bytes: u64,
    pub recovery_memory_bytes: u64,
    pub critical_cpu_percent: u8,
    pub high_cpu_percent: u8,
    pub recovery_cpu_percent: u8,
}
impl Default for SchedulingConfig {
    fn default() -> Self {
        Self {
            mode: SchedulingMode::Fixed,
            observation_interval: Duration::from_secs(1),
            recovery_interval: Duration::from_secs(10),
            critical_memory_bytes: 512 * 1024 * 1024,
            low_memory_bytes: 1024 * 1024 * 1024,
            recovery_memory_bytes: 2 * 1024 * 1024 * 1024,
            critical_cpu_percent: 98,
            high_cpu_percent: 85,
            recovery_cpu_percent: 65,
        }
    }
}
impl SchedulingConfig {
    pub fn validate(self) -> Result<(), &'static str> {
        if self.observation_interval < Duration::from_millis(100)
            || self.observation_interval > Duration::from_secs(60)
            || self.recovery_interval < self.observation_interval
            || self.recovery_interval > Duration::from_secs(300)
            || self.critical_memory_bytes == 0
            || self.critical_memory_bytes >= self.low_memory_bytes
            || self.low_memory_bytes >= self.recovery_memory_bytes
            || self.recovery_cpu_percent >= self.high_cpu_percent
            || self.high_cpu_percent >= self.critical_cpu_percent
            || self.critical_cpu_percent > 100
        {
            return Err("invalid scheduling policy");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchRestriction {
    None,
    CriticalMemory,
    CriticalCpu,
    LowMemory,
    HighCpu,
    Power,
    Observations,
    Recovery,
    Aggregate,
    Shutdown,
    Unavailable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulingSnapshot {
    pub mode: SchedulingMode,
    pub configured_maximum: usize,
    pub target: usize,
    pub active_workers: usize,
    pub restriction: DispatchRestriction,
    pub observations: Observations,
}
struct State {
    provider: Box<dyn ObservationProvider>,
    last_sample: Option<Duration>,
    healthy_since: Option<Duration>,
    snapshot: SchedulingSnapshot,
}
pub(crate) struct Scheduler {
    config: SchedulingConfig,
    clock: std::sync::Arc<dyn SchedulingClock>,
    state: Mutex<State>,
}
impl Scheduler {
    pub(crate) fn new(
        maximum: usize,
        config: SchedulingConfig,
        provider: Box<dyn ObservationProvider>,
        clock: std::sync::Arc<dyn SchedulingClock>,
    ) -> Result<Self, &'static str> {
        config.validate()?;
        Ok(Self {
            config,
            clock,
            state: Mutex::new(State {
                provider,
                last_sample: None,
                healthy_since: None,
                snapshot: SchedulingSnapshot {
                    mode: config.mode,
                    configured_maximum: maximum,
                    target: if config.mode == SchedulingMode::Fixed {
                        maximum
                    } else {
                        1
                    },
                    active_workers: 0,
                    restriction: DispatchRestriction::None,
                    observations: Observations::default(),
                },
            }),
        })
    }
    pub(crate) fn snapshot(&self) -> SchedulingSnapshot {
        let Ok(mut state) = self.state.lock() else {
            return SchedulingSnapshot {
                mode: self.config.mode,
                configured_maximum: 0,
                target: 0,
                active_workers: 0,
                restriction: DispatchRestriction::Unavailable,
                observations: Observations::default(),
            };
        };
        if self.config.mode == SchedulingMode::Fixed {
            return state.snapshot;
        }
        let now = self.clock.now();
        if state
            .last_sample
            .is_some_and(|last| now.saturating_sub(last) < self.config.observation_interval)
        {
            return state.snapshot;
        }
        state.last_sample = Some(now);
        let o = state.provider.observe();
        state.snapshot.observations = o;
        use Observation::Known;
        let mut cap = state.snapshot.configured_maximum;
        let mut reason = DispatchRestriction::None;
        let mut restrict = |limit, why| {
            if limit < cap || (limit == cap && reason == DispatchRestriction::None) {
                cap = limit;
                reason = why;
            }
        };
        let mut healthy = true;
        match (o.available_memory, o.total_memory) {
            (Known(available), Known(total)) if total > 0 && available <= total => {
                if available < self.config.critical_memory_bytes {
                    restrict(0, DispatchRestriction::CriticalMemory);
                } else if available < self.config.low_memory_bytes {
                    restrict(1, DispatchRestriction::LowMemory);
                }
                healthy &= available >= self.config.recovery_memory_bytes;
            }
            _ => {
                restrict(1, DispatchRestriction::Observations);
                healthy = false;
            }
        }
        match o.cpu_percent {
            Known(cpu) if cpu <= 100 => {
                if cpu >= self.config.critical_cpu_percent {
                    restrict(0, DispatchRestriction::CriticalCpu);
                } else if cpu >= self.config.high_cpu_percent {
                    restrict(1, DispatchRestriction::HighCpu);
                }
                healthy &= cpu <= self.config.recovery_cpu_percent;
            }
            _ => {
                restrict(1, DispatchRestriction::Observations);
                healthy = false;
            }
        }
        match o.logical_processors {
            Known(n) if n > 0 => restrict(n, DispatchRestriction::None),
            _ => {
                restrict(1, DispatchRestriction::Observations);
                healthy = false;
            }
        }
        if o.power == Known(PowerSource::Battery) || o.battery_saver == Known(true) {
            restrict(1, DispatchRestriction::Power);
            healthy = false;
        }
        if !matches!(o.power, Known(_)) || !matches!(o.battery_saver, Known(_)) {
            restrict(1, DispatchRestriction::Observations);
            healthy = false;
        }
        if cap < state.snapshot.target {
            state.snapshot.target = cap;
            state.healthy_since = None;
        }
        if !healthy {
            state.healthy_since = None;
        } else if cap > state.snapshot.target {
            let since = *state.healthy_since.get_or_insert(now);
            if now.saturating_sub(since) >= self.config.recovery_interval {
                state.snapshot.target += 1;
                state.healthy_since = Some(now);
            } else {
                reason = DispatchRestriction::Recovery;
            }
        }
        state.snapshot.restriction = reason;
        state.snapshot
    }
}

#[derive(Default)]
pub struct SystemObservationProvider {
    #[cfg(windows)]
    previous_cpu: Option<(u64, u64)>,
}
impl ObservationProvider for SystemObservationProvider {
    fn observe(&mut self) -> Observations {
        #[allow(unused_mut)] // Only the Windows provider adds platform observations.
        let mut o = Observations {
            logical_processors: match std::thread::available_parallelism() {
                Ok(n) => Observation::Known(n.get()),
                Err(_) => Observation::Failed,
            },
            ..Observations::default()
        };
        #[cfg(windows)]
        {
            use windows_sys::Win32::{
                Foundation::FILETIME,
                System::{
                    Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
                    SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
                    Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
                },
            };
            // SAFETY: initialized native PODs with their required size, valid out-pointers.
            let mut memory: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
            memory.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if unsafe { GlobalMemoryStatusEx(&mut memory) } != 0 {
                o.available_memory = Observation::Known(memory.ullAvailPhys);
                o.total_memory = Observation::Known(memory.ullTotalPhys);
            } else {
                o.available_memory = Observation::Failed;
                o.total_memory = Observation::Failed;
            }
            let mut power: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
            if unsafe { GetSystemPowerStatus(&mut power) } != 0 {
                o.power = match power.ACLineStatus {
                    0 => Observation::Known(PowerSource::Battery),
                    1 => Observation::Known(PowerSource::Ac),
                    _ => Observation::Unavailable,
                };
                o.battery_saver = match power.SystemStatusFlag {
                    0 => Observation::Known(false),
                    1 => Observation::Known(true),
                    _ => Observation::Unavailable,
                };
            } else {
                o.power = Observation::Failed;
                o.battery_saver = Observation::Failed;
            }
            // GetSystemTimes is group-scoped on multi-group machines; do not
            // mislabel that sample as whole-system CPU utilization.
            if unsafe { GetActiveProcessorGroupCount() } != 1 {
                return o;
            }
            let mut idle = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
                let ticks =
                    |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
                let total = ticks(kernel).checked_add(ticks(user));
                if let Some(total) = total {
                    let current = (ticks(idle), total);
                    if let Some((old_idle, old_total)) = self.previous_cpu {
                        o.cpu_percent = match (
                            current.0.checked_sub(old_idle),
                            total.checked_sub(old_total),
                        ) {
                            (Some(idle), Some(total)) if total > 0 && idle <= total => {
                                Observation::Known(
                                    (((total - idle) as u128 * 100) / u128::from(total)) as u8,
                                )
                            }
                            _ => Observation::Unavailable,
                        };
                    }
                    self.previous_cpu = Some(current);
                } else {
                    o.cpu_percent = Observation::Failed;
                }
            } else {
                self.previous_cpu = None;
                o.cpu_percent = Observation::Failed;
            }
        }
        o
    }
}

#[cfg(test)]
pub(crate) mod tests;
