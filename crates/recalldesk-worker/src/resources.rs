//! Aggregate conservative reservations, not measured allocations or an RSS ceiling.
//!
//! M4.G.1 introduced the ledger; M4.G.2 wires it into `JobManager` admission,
//! queued/active dispatch, workers and shared result ownership. These are
//! conservative reservations, not measured allocations or an RSS ceiling.
//! Reserve before acquiring a resource and keep each token with its owner.
//! Cancellation alone is not a release condition. See
//! `docs/EXTRACTION_RESOURCES.md` for ownership boundaries and limitations.

use std::sync::{Arc, Mutex, MutexGuard};

/// Explicit byte unit. Values describe reservations, not allocator measurements.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResourceBytes(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum ResourceCategory {
    QueuedInput,
    ActiveInput,
    ModelBytes,
    RuntimeMemory,
    WorkerMemory,
    TensorBytes,
    IpcStaging,
    RetainedResults,
}

impl ResourceCategory {
    pub const ALL: [Self; 8] = [
        Self::QueuedInput,
        Self::ActiveInput,
        Self::ModelBytes,
        Self::RuntimeMemory,
        Self::WorkerMemory,
        Self::TensorBytes,
        Self::IpcStaging,
        Self::RetainedResults,
    ];
}

/// Fixed-size category vector; the managed total is always its checked sum.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ResourceAmounts([u64; 8]);

impl ResourceAmounts {
    pub const ZERO: Self = Self([0; 8]);

    pub const fn with(mut self, category: ResourceCategory, bytes: ResourceBytes) -> Self {
        self.0[category as usize] = bytes.0;
        self
    }

    pub const fn get(self, category: ResourceCategory) -> ResourceBytes {
        ResourceBytes(self.0[category as usize])
    }

    pub fn total(self) -> Result<ResourceBytes, ResourceError> {
        self.0
            .into_iter()
            .try_fold(0u64, |sum, bytes| sum.checked_add(bytes))
            .map(ResourceBytes)
            .ok_or(ResourceError::ArithmeticOverflow)
    }

    fn checked_add(self, other: Self) -> Result<Self, ResourceError> {
        let mut result = Self::ZERO;
        for category in ResourceCategory::ALL {
            result.0[category as usize] = self
                .get(category)
                .0
                .checked_add(other.get(category).0)
                .ok_or(ResourceError::ArithmeticOverflow)?;
        }
        Ok(result)
    }

    fn checked_sub(self, other: Self) -> Result<Self, ResourceError> {
        let mut result = Self::ZERO;
        for category in ResourceCategory::ALL {
            result.0[category as usize] = self
                .get(category)
                .0
                .checked_sub(other.get(category).0)
                .ok_or(ResourceError::AccountingUnavailable)?;
        }
        Ok(result)
    }

    fn maximum(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i].max(other.0[i])))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceScope {
    Category(ResourceCategory),
    ManagedTotal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceError {
    ZeroLimit(ResourceScope),
    CategoryExceedsManaged(ResourceCategory),
    ManagedExceedsCategorySum,
    ArithmeticOverflow,
    LimitExceeded {
        scope: ResourceScope,
        requested: ResourceBytes,
        limit: ResourceBytes,
    },
    /// Poisoned ledger or broken private accounting invariant; admission stops.
    AccountingUnavailable,
}

impl std::fmt::Display for ResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "aggregate resource accounting: {self:?}")
    }
}

impl std::error::Error for ResourceError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AggregateResourceLimits {
    pub categories: ResourceAmounts,
    pub managed_total: ResourceBytes,
}

impl Default for AggregateResourceLimits {
    fn default() -> Self {
        const MIB: u64 = 1024 * 1024;
        Self {
            categories: ResourceAmounts::ZERO
                .with(ResourceCategory::QueuedInput, ResourceBytes(64 * MIB))
                .with(ResourceCategory::ActiveInput, ResourceBytes(128 * MIB))
                .with(ResourceCategory::ModelBytes, ResourceBytes(128 * MIB))
                .with(ResourceCategory::RuntimeMemory, ResourceBytes(256 * MIB))
                .with(ResourceCategory::WorkerMemory, ResourceBytes(512 * MIB))
                .with(ResourceCategory::TensorBytes, ResourceBytes(64 * MIB))
                .with(ResourceCategory::IpcStaging, ResourceBytes(160 * MIB))
                .with(ResourceCategory::RetainedResults, ResourceBytes(128 * MIB)),
            managed_total: ResourceBytes(768 * MIB),
        }
    }
}

impl AggregateResourceLimits {
    pub fn validate(self) -> Result<(), ResourceError> {
        if self.managed_total.0 == 0 {
            return Err(ResourceError::ZeroLimit(ResourceScope::ManagedTotal));
        }
        // Even the sum of configured category ceilings must be representable.
        let sum = self.categories.total()?;
        for category in ResourceCategory::ALL {
            let limit = self.categories.get(category);
            if limit.0 == 0 {
                return Err(ResourceError::ZeroLimit(ResourceScope::Category(category)));
            }
            if limit > self.managed_total {
                return Err(ResourceError::CategoryExceedsManaged(category));
            }
        }
        if self.managed_total > sum {
            return Err(ResourceError::ManagedExceedsCategorySum);
        }
        Ok(())
    }
}

/// Bounded, content-free diagnostics. Rejection count saturates at u64::MAX.
/// Category peaks are independent; their sum need not equal the total peak.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceSnapshot {
    pub limits: AggregateResourceLimits,
    pub current: ResourceAmounts,
    pub current_total: ResourceBytes,
    pub available: ResourceAmounts,
    pub available_total: ResourceBytes,
    pub high_water: ResourceAmounts,
    pub high_water_total: ResourceBytes,
    pub rejected_operations: u64,
    pub last_rejection: Option<ResourceError>,
    pub accounting_unavailable: bool,
}

#[derive(Default)]
struct State {
    current: ResourceAmounts,
    total: ResourceBytes,
    high_water: ResourceAmounts,
    high_water_total: ResourceBytes,
    rejected_operations: u64,
    last_rejection: Option<ResourceError>,
    unavailable: bool,
}

struct Inner {
    limits: AggregateResourceLimits,
    state: Mutex<State>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                // No user callbacks execute under this lock. Fail closed if an
                // internal panic nevertheless poisons it, but permit RAII release.
                let mut state = poisoned.into_inner();
                state.unavailable = true;
                state
            }
        }
    }

    fn candidate(
        &self,
        state: &State,
        previous: ResourceAmounts,
        next: ResourceAmounts,
    ) -> Result<(ResourceAmounts, ResourceBytes), ResourceError> {
        if state.unavailable {
            return Err(ResourceError::AccountingUnavailable);
        }
        let next_total = next.total()?;
        let current = state.current.checked_sub(previous)?.checked_add(next)?;
        let total = state
            .total
            .0
            .checked_sub(previous.total()?.0)
            .ok_or(ResourceError::AccountingUnavailable)?
            .checked_add(next_total.0)
            .ok_or(ResourceError::ArithmeticOverflow)?;
        for category in ResourceCategory::ALL {
            let requested = current.get(category);
            let limit = self.limits.categories.get(category);
            if requested > limit {
                return Err(ResourceError::LimitExceeded {
                    scope: ResourceScope::Category(category),
                    requested,
                    limit,
                });
            }
        }
        if total > self.limits.managed_total.0 {
            return Err(ResourceError::LimitExceeded {
                scope: ResourceScope::ManagedTotal,
                requested: ResourceBytes(total),
                limit: self.limits.managed_total,
            });
        }
        Ok((current, ResourceBytes(total)))
    }

    fn replace(
        &self,
        previous: ResourceAmounts,
        next: ResourceAmounts,
    ) -> Result<(), ResourceError> {
        let mut state = self.lock();
        match self.candidate(&state, previous, next) {
            Ok((current, total)) => {
                state.current = current;
                state.total = total;
                state.high_water = state.high_water.maximum(current);
                state.high_water_total = state.high_water_total.max(total);
                Ok(())
            }
            Err(error) => {
                state.rejected_operations = state.rejected_operations.saturating_add(1);
                state.last_rejection = Some(error);
                if error == ResourceError::AccountingUnavailable {
                    state.unavailable = true;
                }
                Err(error)
            }
        }
    }

    fn release(&self, previous: ResourceAmounts) {
        let mut state = self.lock();
        // Calculate everything before mutation; broken invariants fail closed,
        // never wrap, zero unrelated charges, or panic during unwinding.
        let candidate = state.current.checked_sub(previous).and_then(|current| {
            state
                .total
                .0
                .checked_sub(previous.total()?.0)
                .map(|total| (current, ResourceBytes(total)))
                .ok_or(ResourceError::AccountingUnavailable)
        });
        match candidate {
            Ok((current, total)) => {
                state.current = current;
                state.total = total;
            }
            Err(_) => state.unavailable = true,
        }
    }
}

/// Cloneable handle to one accounting boundary; clones share limits and counters.
#[derive(Clone)]
pub struct ResourceLedger {
    inner: Arc<Inner>,
}

impl ResourceLedger {
    pub fn new(limits: AggregateResourceLimits) -> Result<Self, ResourceError> {
        limits.validate()?;
        Ok(Self {
            inner: Arc::new(Inner {
                limits,
                state: Mutex::new(State::default()),
            }),
        })
    }

    pub fn reserve(&self, amounts: ResourceAmounts) -> Result<ResourceReservation, ResourceError> {
        self.inner.replace(ResourceAmounts::ZERO, amounts)?;
        Ok(ResourceReservation {
            inner: self.inner.clone(),
            amounts,
        })
    }

    pub fn snapshot(&self) -> Result<ResourceSnapshot, ResourceError> {
        let state = self.inner.lock();
        Ok(ResourceSnapshot {
            limits: self.inner.limits,
            current: state.current,
            current_total: state.total,
            available: self.inner.limits.categories.checked_sub(state.current)?,
            available_total: ResourceBytes(
                self.inner
                    .limits
                    .managed_total
                    .0
                    .checked_sub(state.total.0)
                    .ok_or(ResourceError::AccountingUnavailable)?,
            ),
            high_water: state.high_water,
            high_water_total: state.high_water_total,
            rejected_operations: state.rejected_operations,
            last_rejection: state.last_rejection,
            accounting_unavailable: state.unavailable,
        })
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn poison_for_test(&self) {
        let inner = self.inner.clone();
        let _ = std::thread::spawn(move || {
            let _state = inner.state.lock().unwrap();
            panic!("test ledger poison");
        })
        .join();
    }
}

/// Unique reservation owner. Moving it transfers accounting without a gap.
/// Drop releases exactly once. Leaking a token conservatively leaks its charge.
/// The token does not own or inspect the actual resource: callers must keep it
/// alive until the corresponding payload/worker/I/O ownership ends.
#[must_use = "keep the reservation alive for the entire resource lifetime"]
pub struct ResourceReservation {
    inner: Arc<Inner>,
    amounts: ResourceAmounts,
}

impl ResourceReservation {
    pub fn amounts(&self) -> ResourceAmounts {
        self.amounts
    }

    /// Atomically replace this owner's categories, including growth/shrinkage.
    /// Failure preserves the entire previous reservation. This does not free or
    /// terminate actual resources; reserve overlap before allocating new data.
    pub fn replace(&mut self, next: ResourceAmounts) -> Result<(), ResourceError> {
        self.inner.replace(self.amounts, next)?;
        self.amounts = next;
        Ok(())
    }
}

impl Drop for ResourceReservation {
    fn drop(&mut self) {
        self.inner.release(self.amounts);
    }
}

#[cfg(test)]
mod tests;
