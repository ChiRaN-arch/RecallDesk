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
pub const CHUNKER_REVISION: &str = "minilm-single-container-sentence-paragraph-v2";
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

#[derive(Debug, Default)]
pub struct ChunkingBudget {
    attempts: usize,
    bytes: usize,
    normalized_input_bytes: usize,
    output_chunks: usize,
}

impl ChunkingBudget {
    pub fn charge_normalized_input(&mut self, bytes: usize) -> Result<(), Error> {
        self.normalized_input_bytes = self
            .normalized_input_bytes
            .checked_add(bytes)
            .ok_or(Error::ResourceExhausted)?;
        if self.normalized_input_bytes > MAX_INPUT_BYTES {
            return Err(Error::ResourceExhausted);
        }
        Ok(())
    }

    pub fn charge_tokenization(&mut self, bytes: usize) -> Result<(), Error> {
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

    pub fn record_output_chunk(&mut self) -> Result<(), Error> {
        self.output_chunks = self
            .output_chunks
            .checked_add(1)
            .ok_or(Error::ResourceExhausted)?;
        if self.output_chunks > MAX_OUTPUT_CHUNKS {
            return Err(Error::ResourceExhausted);
        }
        Ok(())
    }

    pub fn output_chunks(&self) -> usize {
        self.output_chunks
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

/// Stream one bounded chunk at a time. The sink owns any chunks it retains;
/// this routine never retains a document-wide chunk list or token matrix.
pub fn stream_text_chunks(
    tokenizer: &MiniLmTokenizer,
    input: &str,
    config: ChunkConfig,
    cancellation: &Cancellation,
    sink: impl FnMut(TextChunk) -> Result<(), Error>,
) -> Result<usize, Error> {
    let mut budget = ChunkingBudget::default();
    stream_text_chunks_with_budget(
        tokenizer,
        input,
        config,
        cancellation,
        &mut budget,
        MINILM_CONTENT_TOKENS,
        sink,
    )
}

/// Stream chunks while sharing cumulative work/output limits with the caller.
/// `content_token_limit` reserves part of the fixed sequence width for
/// separately represented context; special tokens are still added by the
/// tokenizer and remain inside the 128-token contract.
pub fn stream_text_chunks_with_budget(
    tokenizer: &MiniLmTokenizer,
    input: &str,
    config: ChunkConfig,
    cancellation: &Cancellation,
    budget: &mut ChunkingBudget,
    content_token_limit: usize,
    mut sink: impl FnMut(TextChunk) -> Result<(), Error>,
) -> Result<usize, Error> {
    config.validate()?;
    cancellation.check()?;
    if content_token_limit == 0 || content_token_limit > MINILM_CONTENT_TOKENS {
        return Err(Error::InvalidRequest("chunk content token limit"));
    }
    if input.len() > MAX_INPUT_BYTES {
        return Err(Error::InvalidRequest("chunk input bytes"));
    }
    if estimate_workspace_bytes(input.len())? > MAX_PLANNER_MEMORY_BYTES {
        return Err(Error::ResourceExhausted);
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
        budget
            .charge_normalized_input(normalized.len())
            .map_err(|_| Error::ResourceExhausted)?;
        return Ok(0);
    }
    budget.charge_normalized_input(normalized.len())?;
    let exact_source = normalized == input;
    let source_scalars = input.chars().count();
    let input = normalized.as_str();
    // Conservative logical budget for the scalar index, source/LF/NFC strings,
    // tokenizer scratch and one retained record. It is not a process RSS cap.
    let workspace_estimate = estimate_workspace_bytes(input.len())?;
    if workspace_estimate > MAX_PLANNER_MEMORY_BYTES {
        return Err(Error::ResourceExhausted);
    }
    let mut scalar_bytes = Vec::with_capacity(input.len() + 1);
    scalar_bytes.extend(input.char_indices().map(|(byte, _)| byte));
    scalar_bytes.push(input.len());
    let mut start = 0;
    let mut last_end = 0;
    let mut chunks = 0;
    while start < scalar_bytes.len() - 1 {
        cancellation.check()?;
        if budget.output_chunks() >= MAX_OUTPUT_CHUNKS {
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
            budget.charge_tokenization(candidate.len())?;
            match tokenizer.count_with_offsets(candidate, cancellation) {
                Ok(counted) => Ok(counted.offsets.len() <= content_token_limit),
                Err(Error::InvalidRequest("tokenizer token limit")) => Ok(false),
                Err(error) => Err(error),
            }
        };
        let upper_fits = try_end(upper)?;
        let split_required = !upper_fits || upper < scalar_bytes.len() - 1;
        let mut end = if upper_fits {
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
        let mut preferred_sentence = false;
        if split_required && end > start + 1 {
            for candidate_end in (start + 1..end).rev() {
                if is_sentence_boundary(input, &scalar_bytes, candidate_end)
                    && try_end(candidate_end)?
                {
                    end = candidate_end;
                    preferred_sentence = true;
                    break;
                }
            }
        }
        if split_required && !preferred_sentence && end > start + 1 {
            for candidate_end in (start + 1..end).rev() {
                if is_paragraph_boundary(input, &scalar_bytes, candidate_end)
                    && try_end(candidate_end)?
                {
                    end = candidate_end;
                    break;
                }
            }
        }
        drop(try_end);
        if end <= last_end && last_end > start {
            start = last_end;
            continue;
        }
        let text = &input[byte_start..scalar_bytes[end]];
        budget.charge_tokenization(text.len())?;
        let counted = tokenizer.count_with_offsets(text, cancellation)?;
        if counted.offsets.len() > content_token_limit {
            return Err(Error::IncompatibleModel);
        }
        budget.charge_tokenization(text.len())?;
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
        let retained =
            estimate_retained_record_bytes(text.len(), ids.len(), counted.offsets.len())?;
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
                budget,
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
        budget.record_output_chunk()?;
        cancellation.check()?;
        chunks += 1;
        last_end = end;
        start = next;
    }
    Ok(chunks)
}

fn estimate_workspace_bytes(input_bytes: usize) -> Result<usize, Error> {
    let positions_bytes = input_bytes
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<usize>()))
        .ok_or(Error::ResourceExhausted)?;
    positions_bytes
        .checked_add(input_bytes.checked_mul(3).ok_or(Error::ResourceExhausted)?)
        .and_then(|n| n.checked_add(MAX_COUNT_INPUT_BYTES * 256))
        .and_then(|n| n.checked_add(MAX_RETAINED_BATCH_BYTES))
        .ok_or(Error::ResourceExhausted)
}

fn estimate_retained_record_bytes(
    text_bytes: usize,
    token_count: usize,
    offset_count: usize,
) -> Result<usize, Error> {
    let token_bytes = token_count
        .checked_mul(std::mem::size_of::<u32>())
        .ok_or(Error::ResourceExhausted)?;
    let offset_bytes = offset_count
        .checked_mul(std::mem::size_of::<TokenOffset>())
        .ok_or(Error::ResourceExhausted)?;
    std::mem::size_of::<TextChunk>()
        .checked_add(text_bytes)
        .and_then(|n| n.checked_add(token_bytes))
        .and_then(|n| n.checked_add(offset_bytes))
        .ok_or(Error::ResourceExhausted)
}

fn is_sentence_boundary(input: &str, scalar_bytes: &[usize], end: usize) -> bool {
    let byte = scalar_bytes[end];
    let Some(previous) = input[..byte].chars().next_back() else {
        return false;
    };
    if !matches!(
        previous,
        '.' | '!'
            | '?'
            | '\u{0589}'
            | '\u{061f}'
            | '\u{06d4}'
            | '\u{0964}'
            | '\u{0965}'
            | '\u{2025}'
            | '\u{2026}'
            | '\u{3002}'
            | '\u{ff01}'
            | '\u{ff1f}'
            | '\u{ff61}'
    ) {
        return false;
    }
    input[byte..].chars().next().is_none_or(char::is_whitespace)
}

fn is_paragraph_boundary(input: &str, scalar_bytes: &[usize], end: usize) -> bool {
    let byte = scalar_bytes[end];
    input[..byte].ends_with('\n')
}

struct OverlapContext<'a> {
    scalar_bytes: &'a [usize],
    input: &'a str,
    tokenizer: &'a MiniLmTokenizer,
    cancellation: &'a Cancellation,
    budget: &'a mut ChunkingBudget,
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
    let budget = &mut context.budget;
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
        budget.charge_tokenization(suffix.len())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_budget_limits_do_not_reset_between_charges() {
        let mut normalized = ChunkingBudget::default();
        normalized
            .charge_normalized_input(MAX_INPUT_BYTES - 1)
            .unwrap();
        normalized.charge_normalized_input(1).unwrap();
        assert_eq!(
            normalized.charge_normalized_input(1),
            Err(Error::ResourceExhausted)
        );

        let mut tokenizations = ChunkingBudget::default();
        for _ in 0..MAX_TOKENIZATION_ATTEMPTS {
            tokenizations.charge_tokenization(0).unwrap();
        }
        assert_eq!(
            tokenizations.charge_tokenization(0),
            Err(Error::ResourceExhausted)
        );

        let mut work_bytes = ChunkingBudget::default();
        work_bytes
            .charge_tokenization(MAX_TOKENIZATION_WORK_BYTES)
            .unwrap();
        assert_eq!(
            work_bytes.charge_tokenization(1),
            Err(Error::ResourceExhausted)
        );

        let mut chunks = ChunkingBudget::default();
        for _ in 0..MAX_OUTPUT_CHUNKS {
            chunks.record_output_chunk().unwrap();
        }
        assert_eq!(chunks.record_output_chunk(), Err(Error::ResourceExhausted));
    }

    #[test]
    fn budget_counter_overflow_fails_closed() {
        let mut attempts = ChunkingBudget {
            attempts: usize::MAX,
            ..ChunkingBudget::default()
        };
        assert_eq!(
            attempts.charge_tokenization(0),
            Err(Error::ResourceExhausted)
        );

        let mut work = ChunkingBudget {
            bytes: usize::MAX,
            ..ChunkingBudget::default()
        };
        assert_eq!(work.charge_tokenization(1), Err(Error::ResourceExhausted));

        let mut normalized = ChunkingBudget {
            normalized_input_bytes: usize::MAX,
            ..ChunkingBudget::default()
        };
        assert_eq!(
            normalized.charge_normalized_input(1),
            Err(Error::ResourceExhausted)
        );

        let mut output = ChunkingBudget {
            output_chunks: usize::MAX,
            ..ChunkingBudget::default()
        };
        assert_eq!(output.record_output_chunk(), Err(Error::ResourceExhausted));
    }

    #[test]
    fn legal_input_workspace_estimate_stays_within_the_admission_cap() {
        assert!(estimate_workspace_bytes(MAX_INPUT_BYTES).unwrap() <= MAX_PLANNER_MEMORY_BYTES);
        assert!(estimate_workspace_bytes(MAX_INPUT_BYTES * 2).unwrap() > MAX_PLANNER_MEMORY_BYTES);
        assert_eq!(
            estimate_workspace_bytes(usize::MAX),
            Err(Error::ResourceExhausted)
        );
    }

    #[test]
    fn maximum_legal_chunk_record_is_below_its_estimated_retention_cap() {
        let maximum = estimate_retained_record_bytes(
            MAX_CHUNK_TEXT_BYTES,
            MINILM_MAX_TOKENS,
            MINILM_CONTENT_TOKENS,
        )
        .unwrap();
        assert!(maximum <= MAX_RETAINED_BATCH_BYTES);
        assert!(
            estimate_retained_record_bytes(MAX_RETAINED_BATCH_BYTES + 1, 0, 0).unwrap()
                > MAX_RETAINED_BATCH_BYTES
        );
        assert_eq!(
            estimate_retained_record_bytes(1, usize::MAX, 1),
            Err(Error::ResourceExhausted)
        );
    }
}
