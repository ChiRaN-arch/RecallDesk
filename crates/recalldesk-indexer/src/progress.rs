use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanState {
    Running,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct ScanProgress {
    pub directories_visited: u64,
    pub files_discovered: u64,
    pub files_skipped: u64,
    pub errors: u64,
    pub total_bytes: u64,
    pub elapsed: Duration,
    pub state: ScanState,
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self {
            directories_visited: 0,
            files_discovered: 0,
            files_skipped: 0,
            errors: 0,
            total_bytes: 0,
            elapsed: Duration::ZERO,
            state: ScanState::Running,
        }
    }
}
