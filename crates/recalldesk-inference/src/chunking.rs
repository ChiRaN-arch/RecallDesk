//! M6.C.2 single-container foundation. Extraction structure and document
//! identity remain app-owned work for M6.C.3.

use crate::{
    Cancellation, Error,
    tokenizer::{
        MAX_COUNT_INPUT_BYTES, MINILM_CONTENT_TOKENS, MINILM_MAX_TOKENS, MiniLmTokenizer,
        ScalarProvenance, TokenOffset,
    },
};
use std::ops::Range;
use unicode_normalization::UnicodeNormalization;

pub const MAX_INPUT_BYTES: usize = 1 << 20;
pub const TEXT_NORMALIZATION_REVISION: &str = "nfc-lf-v1";
pub const CHUNKER_REVISION: &str = "minilm-single-container-v1";
pub const MAX_CHUNK_TEXT_BYTES: usize = 8 << 10;
pub const MAX_OUTPUT_CHUNKS: usize = 1024;
pub const MAX_TOKENIZATION_ATTEMPTS: usize = 32_768;
pub const MAX_TOKENIZATION_WORK_BYTES: usize = 64 << 20;
pub const MAX_PLANNER_MEMORY_BYTES: usize = 16 << 20;
pub const MAX_RETAINED_BATCH_BYTES: usize = 256 << 10;
pub const MAX_OVERLAP_CONTENT_TOKENS: usize = 32;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChunkConfig {
    pub overlap_content_tokens: usize,
}

impl ChunkConfig {
    pub fn validate(self) -> Result<(), Error> {
        if self.overlap_content_tokens > MAX_OVERLAP_CONTENT_TOKENS
            || self.overlap_content_tokens >= MINILM_CONTENT_TOKENS
        {
            return Err(Error::InvalidRequest("chunk overlap"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub text: String,
    /// Position in the NFC/LF-normalized text, including repeated overlap.
    pub normalized_scalar_range: Range<usize>,
    pub normalized_utf8_byte_range: Range<usize>,
    /// Position in the supplied input. Changed normalization uses a safe
    /// enclosing range; it is never represented as an exact file byte span.
    pub input_scalar_provenance: ScalarProvenance,
    pub input_utf8_byte_range: Option<Range<usize>>,
    /// Complete, independently encoded sequence including CLS and SEP.
    pub token_ids: Vec<u32>,
    /// Content token offsets relative to this chunk's text.
    pub token_offsets: Vec<TokenOffset>,
}

struct Work {
    attempts: usize,
    bytes: usize,
}
impl Work {
    fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.attempts = self
            .attempts
            .checked_add(1)
            .ok_or(Error::ResourceExhausted)?;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or(Error::ResourceExhausted)?;
        if self.attempts > MAX_TOKENIZATION_ATTEMPTS || self.bytes > MAX_TOKENIZATION_WORK_BYTES {
            return Err(Error::ResourceExhausted);
        }
        Ok(())
    }
}

/// Stream one bounded chunk at a time. The sink owns any chunks it retains;
/// this routine never retains a document-wide chunk list or token matrix.
pub fn stream_text_chunks(
    tokenizer: &MiniLmTokenizer,
    input: &str,
    config: ChunkConfig,
    cancellation: &Cancellation,
    mut sink: impl FnMut(TextChunk) -> Result<(), Error>,
) -> Result<usize, Error> {
    config.validate()?;
    cancellation.check()?;
    if input.len() > MAX_INPUT_BYTES {
        return Err(Error::InvalidRequest("chunk input bytes"));
    }
    let mut line_normalized = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        cancellation.check()?;
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            line_normalized.push('\n');
        } else {
            line_normalized.push(ch);
        }
    }
    let mut normalized = String::with_capacity(line_normalized.len());
    for ch in line_normalized.nfc() {
        cancellation.check()?;
        if normalized
            .len()
            .checked_add(ch.len_utf8())
            .ok_or(Error::ResourceExhausted)?
            > MAX_INPUT_BYTES
        {
            return Err(Error::InvalidRequest("chunk normalized bytes"));
        }
        normalized.push(ch);
    }
    if normalized.trim().is_empty() {
        return Ok(0);
    }
    let exact_source = normalized == input;
    let source_scalars = input.chars().count();
    let input = normalized.as_str();
    let positions_bytes = input
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<usize>()))
        .ok_or(Error::ResourceExhausted)?;
    // Conservative logical budget for the scalar index, source/LF/NFC strings,
    // tokenizer scratch and one retained record. It is not a process RSS cap.
    let workspace_estimate = positions_bytes
        .checked_add(input.len().checked_mul(3).ok_or(Error::ResourceExhausted)?)
        .and_then(|n| n.checked_add(MAX_COUNT_INPUT_BYTES * 256))
        .and_then(|n| n.checked_add(MAX_RETAINED_BATCH_BYTES))
        .ok_or(Error::ResourceExhausted)?;
    if workspace_estimate > MAX_PLANNER_MEMORY_BYTES {
        return Err(Error::ResourceExhausted);
    }
    let mut scalar_bytes = Vec::with_capacity(input.len() + 1);
    scalar_bytes.extend(input.char_indices().map(|(byte, _)| byte));
    scalar_bytes.push(input.len());
    let mut start = 0;
    let mut last_end = 0;
    let mut chunks = 0;
    let mut work = Work {
        attempts: 0,
        bytes: 0,
    };
    while start < scalar_bytes.len() - 1 {
        cancellation.check()?;
        if chunks >= MAX_OUTPUT_CHUNKS {
            return Err(Error::ResourceExhausted);
        }
        let byte_start = scalar_bytes[start];
        let byte_limit = byte_start
            .saturating_add(MAX_CHUNK_TEXT_BYTES)
            .min(input.len());
        let upper = scalar_bytes.partition_point(|byte| *byte <= byte_limit) - 1;
        if upper <= start {
            return Err(Error::InvalidRequest("unchunkable scalar"));
        }
        let mut try_end = |end: usize| -> Result<bool, Error> {
            cancellation.check()?;
            let candidate = &input[byte_start..scalar_bytes[end]];
            work.charge(candidate.len())?;
            match tokenizer.count_with_offsets(candidate, cancellation) {
                Ok(_) => Ok(true),
                Err(Error::InvalidRequest("tokenizer token limit")) => Ok(false),
                Err(error) => Err(error),
            }
        };
        let end = if try_end(upper)? {
            upper
        } else {
            let mut low = start;
            let mut high = upper;
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                if try_end(middle)? {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            if low == start {
                return Err(Error::InvalidRequest("unchunkable scalar"));
            }
            low
        };
        if end <= last_end && last_end > start {
            start = last_end;
            continue;
        }
        let text = &input[byte_start..scalar_bytes[end]];
        work.charge(text.len())?;
        let counted = tokenizer.count_with_offsets(text, cancellation)?;
        work.charge(text.len())?;
        let ids = tokenizer.encode(text, cancellation)?;
        if ids.len() != counted.count
            || ids.len() > MINILM_MAX_TOKENS
            || ids[1..ids.len() - 1]
                .iter()
                .copied()
                .ne(counted.offsets.iter().map(|offset| offset.id))
        {
            return Err(Error::IncompatibleModel);
        }
        // The existing embedding TokenBatch contract reserves ID 0 for
        // padding, even when the tokenizer recognizes literal [PAD].
        if ids[1..ids.len() - 1].contains(&0) {
            return Err(Error::InvalidRequest("active pad token"));
        }
        // A single streamed record and its offsets fit below the batch budget.
        let retained = text
            .len()
            .checked_add(ids.len() * std::mem::size_of::<u32>())
            .and_then(|n| n.checked_add(counted.offsets.len() * std::mem::size_of::<TokenOffset>()))
            .ok_or(Error::ResourceExhausted)?;
        if retained > MAX_RETAINED_BATCH_BYTES {
            return Err(Error::ResourceExhausted);
        }
        let next = overlap_start(
            &counted.offsets,
            start..end,
            config,
            &mut OverlapContext {
                scalar_bytes: &scalar_bytes,
                input,
                tokenizer,
                cancellation,
                work: &mut work,
            },
        )?;
        sink(TextChunk {
            text: text.to_owned(),
            normalized_scalar_range: start..end,
            normalized_utf8_byte_range: byte_start..scalar_bytes[end],
            input_scalar_provenance: if exact_source {
                ScalarProvenance::Exact(start..end)
            } else {
                ScalarProvenance::Containing(0..source_scalars)
            },
            input_utf8_byte_range: exact_source.then_some(byte_start..scalar_bytes[end]),
            token_ids: ids,
            token_offsets: counted.offsets,
        })?;
        chunks += 1;
        last_end = end;
        start = next;
    }
    Ok(chunks)
}

struct OverlapContext<'a> {
    scalar_bytes: &'a [usize],
    input: &'a str,
    tokenizer: &'a MiniLmTokenizer,
    cancellation: &'a Cancellation,
    work: &'a mut Work,
}

fn overlap_start(
    offsets: &[TokenOffset],
    range: Range<usize>,
    config: ChunkConfig,
    context: &mut OverlapContext<'_>,
) -> Result<usize, Error> {
    let start = range.start;
    let end = range.end;
    let scalar_bytes = context.scalar_bytes;
    let input = context.input;
    let tokenizer = context.tokenizer;
    let cancellation = context.cancellation;
    let work = &mut context.work;
    if end == scalar_bytes.len() - 1 || config.overlap_content_tokens == 0 {
        return Ok(end);
    }
    let count = config.overlap_content_tokens.min(offsets.len());
    for offset in offsets.iter().rev().take(count).rev() {
        cancellation.check()?;
        let relative = match &offset.input_scalar_provenance {
            ScalarProvenance::Exact(range) | ScalarProvenance::Containing(range) => range.start,
        };
        let candidate = start + relative;
        if candidate <= start || candidate >= end {
            continue;
        }
        let suffix = &input[scalar_bytes[candidate]..scalar_bytes[end]];
        work.charge(suffix.len())?;
        match tokenizer.count_with_offsets(suffix, cancellation) {
            Ok(result) if result.offsets.len() <= config.overlap_content_tokens => {
                return Ok(candidate);
            }
            Ok(_) | Err(Error::InvalidRequest("tokenizer token limit")) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(end)
}
