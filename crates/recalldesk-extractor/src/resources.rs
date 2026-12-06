//! Compatibility facade for the workload-independent worker resource ledger.

pub use recalldesk_worker::resources::{
    AggregateResourceLimits, ResourceAmounts, ResourceBytes, ResourceCategory, ResourceError,
    ResourceLedger, ResourceReservation, ResourceScope, ResourceSnapshot,
};
