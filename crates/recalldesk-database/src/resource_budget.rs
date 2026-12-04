use crate::{Error, Result};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ResourceBudgetLimits {
    pub max_input_bytes: u64,
    pub max_output_text_bytes: u64,
    pub max_document_pages: u32,
    pub max_archive_entries: u32,
    pub max_decompressed_bytes: u64,
    pub max_compression_ratio: u32,
    pub max_nested_archive_depth: u16,
    pub parsing_duration: Duration,
    pub max_concurrent_jobs: u16,
    pub max_queued_jobs: u16,
    pub max_retained_results: u16,
    pub max_worker_memory_bytes: u64,
    pub max_ipc_request_bytes: u32,
    pub max_ipc_response_bytes: u32,
    pub max_decoded_text_bytes: u64,
    pub max_segments: u32,
    pub max_pdf_objects: u32,
    pub max_pdf_stream_bytes: u64,
    pub max_pdf_decompressed_stream_bytes: u64,
    pub max_archive_entry_bytes: u64,
    pub max_xml_depth: u16,
    pub max_xml_events: u64,
    pub max_xml_token_bytes: u32,
    pub max_xml_attributes: u16,
    pub max_relationships: u32,
    pub max_relationship_depth: u16,
}

impl Default for ResourceBudgetLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024,
            max_output_text_bytes: 32 * 1024 * 1024,
            max_document_pages: 2_000,
            max_archive_entries: 10_000,
            max_decompressed_bytes: 256 * 1024 * 1024,
            max_compression_ratio: 500,
            max_nested_archive_depth: 8,
            parsing_duration: Duration::from_secs(30),
            max_concurrent_jobs: 2,
            max_queued_jobs: 16,
            max_retained_results: 32,
            max_worker_memory_bytes: 256 * 1024 * 1024,
            max_ipc_request_bytes: 4 * 1024 * 1024,
            max_ipc_response_bytes: 32 * 1024 * 1024,
            max_decoded_text_bytes: 32 * 1024 * 1024,
            max_segments: 4096,
            max_pdf_objects: 100_000,
            max_pdf_stream_bytes: 16 * 1024 * 1024,
            max_pdf_decompressed_stream_bytes: 64 * 1024 * 1024,
            max_archive_entry_bytes: 16 * 1024 * 1024,
            max_xml_depth: 128,
            max_xml_events: 1_000_000,
            max_xml_token_bytes: 64 * 1024,
            max_xml_attributes: 128,
            max_relationships: 10_000,
            max_relationship_depth: 64,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ResourceBudget {
    pub limits: ResourceBudgetLimits,
}

impl ResourceBudget {
    pub fn validate(&self) -> Result<()> {
        let l = &self.limits;
        if !(1024..=512 * 1024 * 1024).contains(&l.max_input_bytes) {
            return Err(Error::InvalidInput("invalid maximum input bytes"));
        }
        if !(1024..=256 * 1024 * 1024).contains(&l.max_output_text_bytes) {
            return Err(Error::InvalidInput("invalid maximum output text bytes"));
        }
        if !(1..=10_000).contains(&l.max_document_pages) {
            return Err(Error::InvalidInput("invalid maximum document pages"));
        }
        if !(1..=100_000).contains(&l.max_archive_entries) {
            return Err(Error::InvalidInput("invalid maximum archive entries"));
        }
        if !(1024..=2 * 1024 * 1024 * 1024).contains(&l.max_decompressed_bytes) {
            return Err(Error::InvalidInput("invalid maximum decompressed bytes"));
        }
        if !(1..=10_000).contains(&l.max_compression_ratio) {
            return Err(Error::InvalidInput("invalid maximum compression ratio"));
        }
        if !(1..=32).contains(&l.max_nested_archive_depth) {
            return Err(Error::InvalidInput("invalid maximum nested archive depth"));
        }
        if l.parsing_duration.is_zero() || l.parsing_duration > Duration::from_secs(300) {
            return Err(Error::InvalidInput("invalid parsing duration"));
        }
        if !(1..=16).contains(&l.max_concurrent_jobs) {
            return Err(Error::InvalidInput("invalid maximum concurrent jobs"));
        }
        if !(1..=64).contains(&l.max_queued_jobs) {
            return Err(Error::InvalidInput("invalid maximum queued jobs"));
        }
        if !(1..=128).contains(&l.max_retained_results) {
            return Err(Error::InvalidInput("invalid retained result limit"));
        }
        if !(32 * 1024 * 1024..=1024 * 1024 * 1024).contains(&l.max_worker_memory_bytes) {
            return Err(Error::InvalidInput("invalid worker memory limit"));
        }
        if !(1024..=16 * 1024 * 1024).contains(&l.max_ipc_request_bytes) {
            return Err(Error::InvalidInput("invalid maximum IPC request bytes"));
        }
        if !(1024..=64 * 1024 * 1024).contains(&l.max_ipc_response_bytes) {
            return Err(Error::InvalidInput("invalid maximum IPC response bytes"));
        }
        if !(1024..=256 * 1024 * 1024).contains(&l.max_decoded_text_bytes) {
            return Err(Error::InvalidInput("invalid maximum decoded text bytes"));
        }
        if !(1..=100_000).contains(&l.max_segments) {
            return Err(Error::InvalidInput("invalid maximum segment count"));
        }
        if !(1..=1_000_000).contains(&l.max_pdf_objects) {
            return Err(Error::InvalidInput("invalid maximum PDF object count"));
        }
        if !(1024..=256 * 1024 * 1024).contains(&l.max_pdf_stream_bytes) {
            return Err(Error::InvalidInput("invalid maximum PDF stream bytes"));
        }
        if !(1024..=512 * 1024 * 1024).contains(&l.max_pdf_decompressed_stream_bytes) {
            return Err(Error::InvalidInput(
                "invalid maximum PDF decompressed stream bytes",
            ));
        }
        if !(1024..=256 * 1024 * 1024).contains(&l.max_archive_entry_bytes)
            || !(1..=256).contains(&l.max_xml_depth)
            || !(1..=10_000_000).contains(&l.max_xml_events)
            || !(64..=1024 * 1024).contains(&l.max_xml_token_bytes)
            || !(1..=1024).contains(&l.max_xml_attributes)
            || !(1..=100_000).contains(&l.max_relationships)
            || !(1..=256).contains(&l.max_relationship_depth)
        {
            return Err(Error::InvalidInput("invalid Office package/XML limits"));
        }
        Ok(())
    }

    pub fn reject_input_size(&self, size: u64) -> Result<()> {
        self.validate()?;
        if size > self.limits.max_input_bytes {
            return Err(Error::ResourceLimit("input bytes"));
        }
        Ok(())
    }
}
