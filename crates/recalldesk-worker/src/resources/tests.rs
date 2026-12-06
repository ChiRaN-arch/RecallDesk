use super::*;
use std::sync::{
    Barrier,
    atomic::{AtomicUsize, Ordering},
};

fn bytes(category: ResourceCategory, value: u64) -> ResourceAmounts {
    ResourceAmounts::ZERO.with(category, ResourceBytes(value))
}

fn limits(category_limit: u64, total: u64) -> AggregateResourceLimits {
    AggregateResourceLimits {
        categories: ResourceCategory::ALL
            .into_iter()
            .fold(ResourceAmounts::ZERO, |a, c| {
                a.with(c, ResourceBytes(category_limit))
            }),
        managed_total: ResourceBytes(total),
    }
}

fn ledger() -> ResourceLedger {
    ResourceLedger::new(limits(10, 30)).unwrap()
}

fn assert_unchanged(before: ResourceSnapshot, after: ResourceSnapshot, error: ResourceError) {
    assert_eq!(
        after,
        ResourceSnapshot {
            rejected_operations: before.rejected_operations + 1,
            last_rejection: Some(error),
            ..before
        }
    );
}

#[test]
fn default_and_small_configurations_are_valid() {
    let defaults = AggregateResourceLimits::default();
    defaults.validate().unwrap();
    assert_eq!(defaults.managed_total, ResourceBytes(768 * 1024 * 1024));
    assert_eq!(
        defaults.categories.total().unwrap(),
        ResourceBytes(1440 * 1024 * 1024)
    );
    // The total can be tighter than the sum: simultaneous peaks are not promised.
    limits(1, 1).validate().unwrap();
    limits(1, 5).validate().unwrap();
}

#[test]
fn mixed_extraction_and_inference_reservations_release_atomically() {
    let ledger = ledger();
    let extraction = ledger
        .reserve(
            bytes(ResourceCategory::QueuedInput, 3)
                .with(ResourceCategory::WorkerMemory, ResourceBytes(2)),
        )
        .unwrap();
    let inference = ledger
        .reserve(
            bytes(ResourceCategory::ModelBytes, 2)
                .with(ResourceCategory::RuntimeMemory, ResourceBytes(3))
                .with(ResourceCategory::TensorBytes, ResourceBytes(2))
                .with(ResourceCategory::IpcStaging, ResourceBytes(2))
                .with(ResourceCategory::RetainedResults, ResourceBytes(1)),
        )
        .unwrap();
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(
        snapshot.current.get(ResourceCategory::QueuedInput),
        ResourceBytes(3)
    );
    assert_eq!(
        snapshot.current.get(ResourceCategory::ModelBytes),
        ResourceBytes(2)
    );
    assert_eq!(snapshot.current_total, ResourceBytes(15));
    drop(inference);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(5));
    drop(extraction);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
}

#[test]
fn zero_limits_are_rejected_in_every_scope() {
    assert_eq!(
        limits(10, 0).validate(),
        Err(ResourceError::ZeroLimit(ResourceScope::ManagedTotal))
    );
    for category in ResourceCategory::ALL {
        let invalid = AggregateResourceLimits {
            categories: limits(10, 30).categories.with(category, ResourceBytes(0)),
            ..limits(10, 30)
        };
        assert_eq!(
            invalid.validate(),
            Err(ResourceError::ZeroLimit(ResourceScope::Category(category)))
        );
        assert!(ResourceLedger::new(invalid).is_err());
    }
}

#[test]
fn contradictory_configurations_are_rejected() {
    for category in ResourceCategory::ALL {
        let invalid = AggregateResourceLimits {
            categories: limits(10, 30).categories.with(category, ResourceBytes(31)),
            ..limits(10, 30)
        };
        assert_eq!(
            invalid.validate(),
            Err(ResourceError::CategoryExceedsManaged(category))
        );
    }
    assert_eq!(
        limits(10, 81).validate(),
        Err(ResourceError::ManagedExceedsCategorySum)
    );
}

#[test]
fn overflowing_configuration_sum_is_rejected() {
    assert_eq!(
        limits(u64::MAX, u64::MAX).validate(),
        Err(ResourceError::ArithmeticOverflow)
    );
}

#[test]
fn exact_category_and_managed_limits_are_admitted() {
    let ledger = ledger();
    let amounts = bytes(ResourceCategory::QueuedInput, 10)
        .with(ResourceCategory::ActiveInput, ResourceBytes(10))
        .with(ResourceCategory::WorkerMemory, ResourceBytes(10));
    let reservation = ledger.reserve(amounts).unwrap();
    assert_eq!(reservation.amounts(), amounts);
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(snapshot.current_total, ResourceBytes(30));
    assert_eq!(snapshot.available_total, ResourceBytes(0));
    assert_eq!(
        snapshot.available.get(ResourceCategory::QueuedInput),
        ResourceBytes(0)
    );
}

#[test]
fn one_byte_over_each_category_is_rejected_without_partial_admission() {
    for category in ResourceCategory::ALL {
        let ledger = ledger();
        let before = ledger.snapshot().unwrap();
        let error = ResourceError::LimitExceeded {
            scope: ResourceScope::Category(category),
            requested: ResourceBytes(11),
            limit: ResourceBytes(10),
        };
        assert!(matches!(ledger.reserve(bytes(category, 11)), Err(e) if e == error));
        assert_unchanged(before, ledger.snapshot().unwrap(), error);
    }
}

#[test]
fn one_byte_over_managed_total_is_rejected() {
    let ledger = ledger();
    let _held = ledger
        .reserve(
            bytes(ResourceCategory::QueuedInput, 10)
                .with(ResourceCategory::ActiveInput, ResourceBytes(10))
                .with(ResourceCategory::WorkerMemory, ResourceBytes(10)),
        )
        .unwrap();
    let before = ledger.snapshot().unwrap();
    let error = ResourceError::LimitExceeded {
        scope: ResourceScope::ManagedTotal,
        requested: ResourceBytes(31),
        limit: ResourceBytes(30),
    };
    assert!(matches!(ledger.reserve(bytes(ResourceCategory::IpcStaging, 1)), Err(e) if e == error));
    assert_unchanged(before, ledger.snapshot().unwrap(), error);
}

#[test]
fn multi_category_failure_rolls_back_all_categories() {
    let ledger = ledger();
    let _held = ledger
        .reserve(bytes(ResourceCategory::RetainedResults, 10))
        .unwrap();
    let before = ledger.snapshot().unwrap();
    let attempt = bytes(ResourceCategory::QueuedInput, 5)
        .with(ResourceCategory::WorkerMemory, ResourceBytes(5))
        .with(ResourceCategory::RetainedResults, ResourceBytes(1));
    let error = match ledger.reserve(attempt) {
        Err(error) => error,
        Ok(_) => panic!("over-limit reservation admitted"),
    };
    assert_unchanged(before, ledger.snapshot().unwrap(), error);
}

#[test]
fn overflowing_request_and_accumulation_are_rejected() {
    let ledger = ledger();
    let overflowing = bytes(ResourceCategory::QueuedInput, u64::MAX)
        .with(ResourceCategory::ActiveInput, ResourceBytes(1));
    let before = ledger.snapshot().unwrap();
    assert!(matches!(
        ledger.reserve(overflowing),
        Err(ResourceError::ArithmeticOverflow)
    ));
    assert_unchanged(
        before,
        ledger.snapshot().unwrap(),
        ResourceError::ArithmeticOverflow,
    );
}

#[test]
fn queued_active_overlap_and_retained_transitions_are_atomic() {
    let ledger = ledger();
    let queued = bytes(ResourceCategory::QueuedInput, 10);
    let mut token = ledger.reserve(queued).unwrap();
    // Reserve active resources while the queue input still exists; then move
    // the same bytes to active ownership without releasing and reacquiring.
    let overlap = queued
        .with(ResourceCategory::WorkerMemory, ResourceBytes(10))
        .with(ResourceCategory::IpcStaging, ResourceBytes(5));
    token.replace(overlap).unwrap();
    let active = bytes(ResourceCategory::ActiveInput, 10)
        .with(ResourceCategory::WorkerMemory, ResourceBytes(10))
        .with(ResourceCategory::IpcStaging, ResourceBytes(5));
    token.replace(active).unwrap();
    assert_eq!(ledger.snapshot().unwrap().current, active);
    // Simulated cleanup has completed; only output ownership remains.
    token
        .replace(bytes(ResourceCategory::RetainedResults, 7))
        .unwrap();
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(7));
    assert_eq!(
        ledger.snapshot().unwrap().high_water_total,
        ResourceBytes(25)
    );
    drop(token);
    assert_eq!(ledger.snapshot().unwrap().current, ResourceAmounts::ZERO);
}

#[test]
fn failed_transitions_keep_token_and_all_prior_charges() {
    let ledger = ledger();
    let previous = bytes(ResourceCategory::QueuedInput, 10);
    let mut token = ledger.reserve(previous).unwrap();
    let _other = ledger
        .reserve(
            bytes(ResourceCategory::WorkerMemory, 10)
                .with(ResourceCategory::IpcStaging, ResourceBytes(10)),
        )
        .unwrap();
    for next in [
        bytes(ResourceCategory::ActiveInput, 11),
        bytes(ResourceCategory::ActiveInput, 10)
            .with(ResourceCategory::RetainedResults, ResourceBytes(1)),
        bytes(ResourceCategory::ActiveInput, u64::MAX)
            .with(ResourceCategory::RetainedResults, ResourceBytes(1)),
    ] {
        let before = ledger.snapshot().unwrap();
        let error = token.replace(next).unwrap_err();
        assert_eq!(token.amounts(), previous);
        assert_unchanged(before, ledger.snapshot().unwrap(), error);
    }
}

#[test]
fn transition_can_reuse_own_capacity_at_exact_limit() {
    let ledger = ResourceLedger::new(limits(10, 10)).unwrap();
    let mut token = ledger
        .reserve(bytes(ResourceCategory::QueuedInput, 10))
        .unwrap();
    token
        .replace(bytes(ResourceCategory::ActiveInput, 10))
        .unwrap();
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(10));
    token.replace(ResourceAmounts::ZERO).unwrap();
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    drop(token); // zero replacement cannot cause a second release
    assert!(!ledger.snapshot().unwrap().accounting_unavailable);
}

#[test]
fn snapshots_are_shared_bounded_and_report_independent_peaks() {
    let ledger = ledger();
    let clone = ledger.clone();
    let initial = ledger.snapshot().unwrap();
    assert_eq!(initial.limits, limits(10, 30));
    assert_eq!(initial.available, initial.limits.categories);
    assert_eq!(initial.current, ResourceAmounts::ZERO);
    assert_eq!(initial.rejected_operations, 0);
    assert_eq!(initial.last_rejection, None);
    let mut token = clone
        .reserve(bytes(ResourceCategory::QueuedInput, 8))
        .unwrap();
    token
        .replace(bytes(ResourceCategory::RetainedResults, 6))
        .unwrap();
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(snapshot, clone.snapshot().unwrap());
    assert_eq!(snapshot.current_total, ResourceBytes(6));
    assert_eq!(snapshot.available_total, ResourceBytes(24));
    assert_eq!(
        snapshot.available.get(ResourceCategory::RetainedResults),
        ResourceBytes(4)
    );
    assert_eq!(
        snapshot.high_water.get(ResourceCategory::QueuedInput),
        ResourceBytes(8)
    );
    assert_eq!(
        snapshot.high_water.get(ResourceCategory::RetainedResults),
        ResourceBytes(6)
    );
    assert_eq!(snapshot.high_water_total, ResourceBytes(8));
}

#[test]
fn raii_release_preserves_other_owners_and_outlives_ledger_handles() {
    let ledger = ledger();
    let observer = ledger.clone();
    let first = ledger
        .reserve(bytes(ResourceCategory::ActiveInput, 4))
        .unwrap();
    {
        let _second = ledger
            .reserve(bytes(ResourceCategory::ActiveInput, 3))
            .unwrap();
        assert_eq!(observer.snapshot().unwrap().current_total, ResourceBytes(7));
    }
    drop(ledger);
    assert_eq!(observer.snapshot().unwrap().current_total, ResourceBytes(4));
    drop(first);
    assert_eq!(observer.snapshot().unwrap().current_total, ResourceBytes(0));
}

#[test]
fn moving_result_ownership_does_not_release_its_reservation() {
    let ledger = ledger();
    let token = ledger
        .reserve(bytes(ResourceCategory::RetainedResults, 6))
        .unwrap();
    // Synthetic stand-in for moving (payload, token) out of a future job record.
    let mut slot = Some((vec![0u8; 6], token));
    let caller_owned = slot.take().unwrap();
    assert!(slot.is_none());
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(6));
    drop(caller_owned);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
}

#[test]
fn cancellation_request_keeps_worker_charge_until_owner_cleanup() {
    let ledger = ledger();
    let token = ledger
        .reserve(bytes(ResourceCategory::WorkerMemory, 10))
        .unwrap();
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    assert!(cancelled.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(10));
    drop(token); // simulated confirmed worker/I/O cleanup
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
}

#[test]
fn failure_return_and_panic_unwind_release_only_owned_reservations() {
    fn fails(ledger: &ResourceLedger) -> Result<(), &'static str> {
        let _token = ledger
            .reserve(bytes(ResourceCategory::IpcStaging, 5))
            .unwrap();
        Err("synthetic failure")
    }
    let ledger = ledger();
    let _other = ledger
        .reserve(bytes(ResourceCategory::QueuedInput, 3))
        .unwrap();
    assert!(fails(&ledger).is_err());
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(3));
    let panic = std::panic::catch_unwind(|| {
        let _token = ledger
            .reserve(bytes(ResourceCategory::WorkerMemory, 7))
            .unwrap();
        panic!("synthetic unwind");
    });
    assert!(panic.is_err());
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(3));
    assert!(!ledger.snapshot().unwrap().accounting_unavailable);
}

#[test]
fn repeated_cycles_never_leak_or_double_release() {
    let ledger = ledger();
    for _ in 0..1000 {
        let mut token = ledger
            .reserve(bytes(ResourceCategory::QueuedInput, 10))
            .unwrap();
        token
            .replace(bytes(ResourceCategory::ActiveInput, 8))
            .unwrap();
        drop(token);
        assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    }
    assert_eq!(
        ledger.snapshot().unwrap().high_water_total,
        ResourceBytes(10)
    );
    assert_eq!(ledger.snapshot().unwrap().rejected_operations, 0);
}

#[test]
fn concurrent_admission_never_oversubscribes_category_or_total() {
    for managed_tighter in [false, true] {
        let capacity = if managed_tighter { 12 } else { 6 };
        let ledger = ResourceLedger::new(limits(capacity, capacity)).unwrap();
        // Two categories compete for a total of 12, or one category for 6.
        let parties = if managed_tighter { 24 } else { 12 };
        let attempted = Barrier::new(parties + 1);
        let release = Barrier::new(parties + 1);
        let admitted = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for i in 0..parties {
                let (ledger, attempted, release, admitted) =
                    (&ledger, &attempted, &release, &admitted);
                scope.spawn(move || {
                    let category = if managed_tighter && i % 2 == 0 {
                        ResourceCategory::ActiveInput
                    } else {
                        ResourceCategory::QueuedInput
                    };
                    let reservation = ledger.reserve(bytes(category, 1));
                    if reservation.is_ok() {
                        admitted.fetch_add(1, Ordering::SeqCst);
                    }
                    attempted.wait();
                    release.wait();
                    assert!(
                        reservation.is_ok()
                            || matches!(reservation, Err(ResourceError::LimitExceeded { .. }))
                    );
                });
            }
            attempted.wait();
            let snapshot = ledger.snapshot();
            // Always release workers before assertions so a test failure cannot
            // strand scoped threads behind the barrier.
            let count = admitted.load(Ordering::SeqCst);
            release.wait();
            let snapshot = snapshot.unwrap();
            let expected = if managed_tighter { 12 } else { 6 };
            assert_eq!(count, expected);
            assert_eq!(snapshot.current_total, ResourceBytes(expected as u64));
            assert_eq!(snapshot.rejected_operations, (parties - expected) as u64);
        });
        assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    }
}

#[test]
fn concurrent_transitions_preserve_losing_owners_charge() {
    // Two queued owners compete for a single active-input byte.
    let ledger = ResourceLedger::new(AggregateResourceLimits {
        categories: limits(2, 2)
            .categories
            .with(ResourceCategory::ActiveInput, ResourceBytes(1)),
        ..limits(2, 2)
    })
    .unwrap();
    let queued = ledger
        .reserve(bytes(ResourceCategory::QueuedInput, 1))
        .unwrap();
    let other = ledger
        .reserve(bytes(ResourceCategory::QueuedInput, 1))
        .unwrap();
    let attempted = Barrier::new(3);
    let release = Barrier::new(3);
    let successes = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for mut token in [queued, other] {
            let (attempted, release, successes) = (&attempted, &release, &successes);
            scope.spawn(move || {
                let result = token.replace(bytes(ResourceCategory::ActiveInput, 1));
                if result.is_ok() {
                    successes.fetch_add(1, Ordering::SeqCst);
                }
                attempted.wait();
                release.wait();
                assert_eq!(
                    token.amounts(),
                    bytes(
                        if result.is_ok() {
                            ResourceCategory::ActiveInput
                        } else {
                            ResourceCategory::QueuedInput
                        },
                        1
                    )
                );
            });
        }
        attempted.wait();
        let snapshot = ledger.snapshot();
        let count = successes.load(Ordering::SeqCst);
        release.wait();
        let snapshot = snapshot.unwrap();
        assert_eq!(count, 1);
        assert_eq!(snapshot.current_total, ResourceBytes(2));
        assert_eq!(
            snapshot.current.get(ResourceCategory::ActiveInput),
            ResourceBytes(1)
        );
        assert_eq!(
            snapshot.current.get(ResourceCategory::QueuedInput),
            ResourceBytes(1)
        );
    });
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
}

#[test]
fn poisoned_ledger_fails_closed_but_drop_can_release() {
    let ledger = ledger();
    let token = ledger
        .reserve(bytes(ResourceCategory::ActiveInput, 5))
        .unwrap();
    let _ = std::panic::catch_unwind(|| {
        let _lock = ledger.inner.state.lock().unwrap();
        panic!("synthetic internal poison");
    });
    assert!(matches!(
        ledger.reserve(bytes(ResourceCategory::QueuedInput, 1)),
        Err(ResourceError::AccountingUnavailable)
    ));
    assert!(ledger.snapshot().unwrap().accounting_unavailable);
    drop(token);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
}

#[test]
fn underflow_fails_closed_without_wrapping_or_clearing_other_charges() {
    let ledger = ledger();
    let token = ledger
        .reserve(bytes(ResourceCategory::ActiveInput, 5))
        .unwrap();
    // Test-only invariant violation; safe public ownership cannot double-drop.
    ledger
        .inner
        .release(bytes(ResourceCategory::WorkerMemory, 1));
    let snapshot = ledger.snapshot().unwrap();
    assert!(snapshot.accounting_unavailable);
    assert_eq!(snapshot.current, token.amounts());
    assert_eq!(snapshot.current_total, ResourceBytes(5));
    drop(token);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
    assert!(matches!(
        ledger.reserve(ResourceAmounts::ZERO),
        Err(ResourceError::AccountingUnavailable)
    ));
}

#[test]
fn diagnostic_rejection_counter_saturates_without_affecting_accounting() {
    let ledger = ledger();
    ledger.inner.state.lock().unwrap().rejected_operations = u64::MAX;
    assert!(
        ledger
            .reserve(bytes(ResourceCategory::QueuedInput, 11))
            .is_err()
    );
    assert_eq!(ledger.snapshot().unwrap().rejected_operations, u64::MAX);
    assert_eq!(ledger.snapshot().unwrap().current_total, ResourceBytes(0));
}
