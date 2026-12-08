//! Bounded WordPiece tokenizer for the pinned MiniLM package.
//!
//! This intentionally implements only the verified BERT tokenizer contract. It
//! does not execute tokenizer JSON or any remotely supplied code.

use std::collections::HashMap;
use std::ops::Range;

use recalldesk_worker::resources::{
    ResourceAmounts, ResourceBytes, ResourceCategory, ResourceLedger, ResourceReservation,
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::{Cancellation, Error, TokenBatch};

const MAX_INPUT_BYTES: usize = 1 << 20;
pub const MAX_COUNT_INPUT_BYTES: usize = 8 << 10;
pub const TOKENIZER_IMPLEMENTATION_REVISION: &str = "minilm-wordpiece-count-offsets-v1";
/// Pinned MiniLM sequence width, including CLS and SEP.
pub const MINILM_MAX_TOKENS: usize = 128;
pub const MINILM_CONTENT_TOKENS: usize = MINILM_MAX_TOKENS - 2;
const MAX_WORD_CHARS: usize = 100;
const MAX_VOCAB: usize = 30_522;
const CLS: u32 = 101;
const SEP: u32 = 102;
const PAD: u32 = 0;
const UNK: u32 = 100;
const ADDED_TOKENS: [(&str, u32); 5] = [
    ("[PAD]", PAD),
    ("[UNK]", UNK),
    ("[CLS]", CLS),
    ("[SEP]", SEP),
    ("[MASK]", 103),
];

/// Fixed-shape tensors consumed by the MiniLM ONNX contract.
pub struct MiniLmEncoding {
    pub input_ids: Vec<Vec<u32>>,
    pub attention_mask: Vec<Vec<u32>>,
    pub token_type_ids: Vec<Vec<u32>>,
    pub(crate) _lease: ResourceReservation,
}

impl MiniLmEncoding {
    pub fn batch(&self) -> usize {
        self.input_ids.len()
    }

    pub fn token_batch(&self) -> TokenBatch {
        TokenBatch {
            token_ids: self
                .input_ids
                .iter()
                .zip(&self.attention_mask)
                .map(|(ids, mask)| {
                    let length = mask
                        .iter()
                        .position(|value| *value == 0)
                        .unwrap_or(ids.len());
                    ids[..length].to_vec()
                })
                .collect(),
        }
    }
}

/// Verified MiniLM WordPiece tokenizer. The vocabulary is copied only after
/// the package has passed the pinned artifact verifier.
pub struct MiniLmTokenizer {
    vocab: HashMap<String, u32>,
    _lease: ResourceReservation,
}

/// Coordinates are relative to the supplied UTF-8 string, never to a file.
/// `Exact` means the token's normalized characters correspond one-to-one to
/// this contiguous input scalar range. `Containing` is a safe enclosing range
/// after case folding, accent removal, controls or other lossy normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarProvenance {
    Exact(Range<usize>),
    Containing(Range<usize>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenOffset {
    pub id: u32,
    /// Scalar positions in the tokenizer's compact normalized token stream.
    /// Whitespace separators and removed characters are excluded.
    pub normalized_scalar_range: Range<usize>,
    pub input_scalar_provenance: ScalarProvenance,
    /// Byte positions in the supplied string only, present for exact mapping.
    pub input_utf8_byte_range: Option<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountedTokens {
    /// Includes the two required special tokens.
    pub count: usize,
    /// Content tokens only; CLS and SEP have no source offset.
    pub offsets: Vec<TokenOffset>,
}

impl MiniLmTokenizer {
    /// Count with the same WordPiece rules as `encode`, refusing any sequence
    /// above the pinned width. The caller must retry a shorter complete text.
    pub fn count_with_offsets(
        &self,
        input: &str,
        cancellation: &Cancellation,
    ) -> Result<CountedTokens, Error> {
        cancellation.check()?;
        if input.len() > MAX_COUNT_INPUT_BYTES {
            return Err(Error::InvalidRequest("tokenizer count input bytes"));
        }
        let mut offsets = Vec::new();
        let mut normalized_scalar = 0;
        let mut remaining = input;
        let mut base_bytes = 0;
        let mut base_scalars = 0;
        while !remaining.is_empty() {
            cancellation.check()?;
            let next = ADDED_TOKENS
                .iter()
                .filter_map(|(token, id)| remaining.find(token).map(|at| (at, *token, *id)))
                .min_by_key(|(at, _, _)| *at);
            let (ordinary, special, id) = match next {
                Some((at, token, id)) => (&remaining[..at], Some(token), Some(id)),
                None => (remaining, None, None),
            };
            let ordinary_first_offset = offsets.len();
            for word in tracked_basic_tokens(ordinary, base_scalars, base_bytes, cancellation)? {
                cancellation.check()?;
                tracked_wordpiece(&word, &self.vocab, &mut offsets, &mut normalized_scalar);
                if offsets.len() > MINILM_CONTENT_TOKENS {
                    return Err(Error::InvalidRequest("tokenizer token limit"));
                }
            }
            // A deleted scalar cannot be assigned to a particular WordPiece
            // after normalization. Enclose the ordinary run instead of
            // inventing a precise offset for its surviving tokens.
            if ordinary
                .chars()
                .any(|ch| is_control(ch) || is_combining_mark(ch))
            {
                let range = base_scalars..base_scalars + ordinary.chars().count();
                for offset in &mut offsets[ordinary_first_offset..] {
                    offset.input_scalar_provenance = ScalarProvenance::Containing(range.clone());
                    offset.input_utf8_byte_range = None;
                }
            }
            if let (Some(token), Some(id)) = (special, id) {
                let start = base_scalars + ordinary.chars().count();
                let end = start + token.chars().count();
                let byte_start = base_bytes + ordinary.len();
                offsets.push(TokenOffset {
                    id,
                    normalized_scalar_range: normalized_scalar
                        ..normalized_scalar + token.chars().count(),
                    input_scalar_provenance: ScalarProvenance::Exact(start..end),
                    input_utf8_byte_range: Some(byte_start..byte_start + token.len()),
                });
                normalized_scalar += token.chars().count();
                let consumed = ordinary.len() + token.len();
                base_scalars = end;
                base_bytes += consumed;
                remaining = &remaining[consumed..];
            } else {
                remaining = "";
            }
            if offsets.len() > MINILM_CONTENT_TOKENS {
                return Err(Error::InvalidRequest("tokenizer token limit"));
            }
        }
        Ok(CountedTokens {
            count: offsets.len() + 2,
            offsets,
        })
    }

    /// Load only tokenizer assets from a verified package and reserve memory
    /// before constructing the vocabulary map.
    pub fn from_verified(
        package: &crate::minilm::VerifiedMiniLm,
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<Self, Error> {
        cancellation.check()?;
        let manifest = package.manifest();
        if manifest.tokenizer.max_tokens != 128
            || manifest.tokenizer.vocabulary_size as usize != MAX_VOCAB
            || package.artifact("tokenizer.json").is_none()
            || package.artifact("tokenizer_config.json").is_none()
            || package.artifact("special_tokens_map.json").is_none()
        {
            return Err(Error::ArtifactRejected);
        }
        validate_assets(
            package
                .artifact("tokenizer.json")
                .ok_or(Error::ArtifactRejected)?,
            package
                .artifact("tokenizer_config.json")
                .ok_or(Error::ArtifactRejected)?,
            package
                .artifact("special_tokens_map.json")
                .ok_or(Error::ArtifactRejected)?,
        )?;
        let vocab_bytes = package
            .artifact("vocab.txt")
            .ok_or(Error::ArtifactRejected)?;
        let lease = ledger
            .reserve(ResourceAmounts::ZERO.with(
                ResourceCategory::RuntimeMemory,
                ResourceBytes((MAX_VOCAB as u64).saturating_mul(128)),
            ))
            .map_err(|_| Error::ResourceExhausted)?;
        let vocab = parse_vocab(vocab_bytes, cancellation)?;
        Ok(Self {
            vocab,
            _lease: lease,
        })
    }

    pub fn encode(&self, input: &str, cancellation: &Cancellation) -> Result<Vec<u32>, Error> {
        cancellation.check()?;
        if input.len() > MAX_INPUT_BYTES {
            return Err(Error::InvalidRequest("tokenizer input bytes"));
        }
        let mut ids = Vec::new();
        ids.push(CLS);
        let mut remaining = input;
        while !remaining.is_empty() {
            cancellation.check()?;
            let next = ADDED_TOKENS
                .iter()
                .filter_map(|(token, id)| remaining.find(token).map(|offset| (offset, *token, *id)))
                .min_by_key(|(offset, _, _)| *offset);
            let (ordinary, special, id) = match next {
                Some((offset, token, id)) => (&remaining[..offset], Some(token), Some(id)),
                None => (remaining, None, None),
            };
            for word in basic_tokens(ordinary)? {
                cancellation.check()?;
                wordpiece(&word, &self.vocab, &mut ids);
                if ids.len() > 127 {
                    return Err(Error::InvalidRequest("tokenizer token limit"));
                }
            }
            remaining = if let (Some(token), Some(id)) = (special, id) {
                ids.push(id);
                &remaining[ordinary.len() + token.len()..]
            } else {
                ""
            };
            if ids.len() > 127 {
                return Err(Error::InvalidRequest("tokenizer token limit"));
            }
        }
        ids.push(SEP);
        if ids.len() > 128 {
            return Err(Error::InvalidRequest("tokenizer token limit"));
        }
        Ok(ids)
    }

    /// Encode and explicitly right-pad a bounded batch to exactly 128 tokens.
    /// Tensor reservation occurs before any output vectors are allocated.
    pub fn encode_batch(
        &self,
        inputs: &[&str],
        ledger: &ResourceLedger,
        cancellation: &Cancellation,
    ) -> Result<MiniLmEncoding, Error> {
        cancellation.check()?;
        if inputs.is_empty() || inputs.len() > crate::MAX_BATCH {
            return Err(Error::InvalidRequest("tokenizer batch size"));
        }
        for input in inputs {
            if input.len() > MAX_INPUT_BYTES {
                return Err(Error::InvalidRequest("tokenizer input bytes"));
            }
        }
        let elements = (inputs.len() as u64)
            .checked_mul(128)
            .and_then(|n| n.checked_mul(12))
            .ok_or(Error::ResourceExhausted)?;
        let lease = ledger
            .reserve(
                ResourceAmounts::ZERO.with(ResourceCategory::TensorBytes, ResourceBytes(elements)),
            )
            .map_err(|_| Error::ResourceExhausted)?;
        let mut input_ids = Vec::with_capacity(inputs.len());
        let mut attention_mask = Vec::with_capacity(inputs.len());
        let mut token_type_ids = Vec::with_capacity(inputs.len());
        for input in inputs {
            cancellation.check()?;
            let ids = self.encode(input, cancellation)?;
            let length = ids.len();
            let mut padded = ids;
            padded.resize(128, PAD);
            let mut mask = vec![0; 128];
            mask[..length].fill(1);
            input_ids.push(padded);
            attention_mask.push(mask);
            token_type_ids.push(vec![0; 128]);
        }
        Ok(MiniLmEncoding {
            input_ids,
            attention_mask,
            token_type_ids,
            _lease: lease,
        })
    }
}

#[derive(Clone)]
struct TrackedChar {
    ch: char,
    scalar: usize,
    byte: Range<usize>,
    exact: bool,
}

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn synthetic_test_tokenizer(ledger: &ResourceLedger) -> Result<MiniLmTokenizer, Error> {
    let vocab = [
        ("[UNK]", 100),
        ("[PAD]", PAD),
        ("hello", 200),
        ("world", 201),
        ("a", 202),
        ("b", 203),
    ]
    .into_iter()
    .map(|(token, id)| (token.to_owned(), id))
    .collect();
    let lease = ledger
        .reserve(ResourceAmounts::ZERO.with(ResourceCategory::RuntimeMemory, ResourceBytes(1)))
        .map_err(|_| Error::ResourceExhausted)?;
    Ok(MiniLmTokenizer {
        vocab,
        _lease: lease,
    })
}

fn tracked_basic_tokens(
    input: &str,
    scalar_base: usize,
    byte_base: usize,
    cancellation: &Cancellation,
) -> Result<Vec<Vec<TrackedChar>>, Error> {
    let mut normalized = Vec::new();
    let mut work_since_check = 0usize;
    for (scalar, (byte, ch)) in input.char_indices().enumerate() {
        if work_since_check == 0 {
            cancellation.check()?;
        }
        work_since_check += 1;
        if work_since_check == 64 {
            work_since_check = 0;
        }
        if is_control(ch) {
            continue;
        }
        let source = TrackedChar {
            ch,
            scalar: scalar_base + scalar,
            byte: byte_base + byte..byte_base + byte + ch.len_utf8(),
            exact: true,
        };
        if is_chinese(ch) {
            normalized.push(TrackedChar {
                ch: ' ',
                ..source.clone()
            });
            normalized.push(source.clone());
            normalized.push(TrackedChar { ch: ' ', ..source });
        } else if ch.is_whitespace() {
            normalized.push(TrackedChar { ch: ' ', ..source });
        } else {
            for lowered in ch.to_lowercase() {
                for decomposed in lowered.nfd().filter(|mark| !is_combining_mark(*mark)) {
                    normalized.push(TrackedChar {
                        ch: decomposed,
                        exact: decomposed == ch,
                        ..source.clone()
                    });
                }
            }
        }
    }
    let mut tokens = Vec::new();
    let mut current = Vec::new();
    work_since_check = 0;
    for item in normalized {
        if work_since_check == 0 {
            cancellation.check()?;
        }
        work_since_check += 1;
        if work_since_check == 64 {
            work_since_check = 0;
        }
        if item.ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else if is_punctuation(item.ch) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            tokens.push(vec![item]);
        } else {
            current.push(item);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

fn tracked_wordpiece(
    word: &[TrackedChar],
    vocab: &HashMap<String, u32>,
    output: &mut Vec<TokenOffset>,
    normalized_scalar: &mut usize,
) {
    let mut pieces = Vec::new();
    if word.len() <= MAX_WORD_CHARS {
        let mut start = 0;
        while start < word.len() {
            let mut end = word.len();
            let mut found = None;
            while start < end {
                let mut candidate = String::new();
                if start > 0 {
                    candidate.push_str("##");
                }
                candidate.extend(word[start..end].iter().map(|item| item.ch));
                if let Some(id) = vocab.get(&candidate) {
                    found = Some(*id);
                    break;
                }
                end -= 1;
            }
            if let Some(id) = found {
                pieces.push((id, start, end));
                start = end;
            } else {
                pieces.clear();
                break;
            }
        }
    }
    if pieces.is_empty() {
        pieces.push((UNK, 0, word.len()));
    }
    for (id, start, end) in pieces {
        let slice = &word[start..end];
        let first = &slice[0];
        let last = &slice[slice.len() - 1];
        let scalar_range = first.scalar..last.scalar + 1;
        let exact = slice.iter().all(|item| item.exact)
            && slice
                .windows(2)
                .all(|pair| pair[1].scalar == pair[0].scalar + 1);
        let size = slice.len();
        output.push(TokenOffset {
            id,
            normalized_scalar_range: *normalized_scalar..*normalized_scalar + size,
            input_scalar_provenance: if exact {
                ScalarProvenance::Exact(scalar_range)
            } else {
                ScalarProvenance::Containing(scalar_range)
            },
            input_utf8_byte_range: exact.then_some(first.byte.start..last.byte.end),
        });
        *normalized_scalar += size;
    }
}

fn validate_assets(tokenizer: &[u8], config: &[u8], special: &[u8]) -> Result<(), Error> {
    let tokenizer = std::str::from_utf8(tokenizer).map_err(|_| Error::ArtifactRejected)?;
    let config = std::str::from_utf8(config).map_err(|_| Error::ArtifactRejected)?;
    let special = std::str::from_utf8(special).map_err(|_| Error::ArtifactRejected)?;
    for marker in [
        r#""type":"WordPiece""#,
        r#""unk_token":"[UNK]""#,
        "\"continuing_subword_prefix\":\"##\"",
        r#""max_length":128"#,
        r#""Fixed":128"#,
    ] {
        if !tokenizer.contains(marker) {
            return Err(Error::ArtifactRejected);
        }
    }
    for marker in [
        r#""do_lower_case": true"#,
        r#""model_max_length": 512"#,
        r#""unk_token": "[UNK]""#,
    ] {
        if !config.contains(marker) {
            return Err(Error::ArtifactRejected);
        }
    }
    for marker in [
        r#""unk_token": "[UNK]""#,
        r#""sep_token": "[SEP]""#,
        r#""pad_token": "[PAD]""#,
        r#""cls_token": "[CLS]""#,
        r#""mask_token": "[MASK]""#,
    ] {
        if !special.contains(marker) {
            return Err(Error::ArtifactRejected);
        }
    }
    Ok(())
}

fn parse_vocab(bytes: &[u8], cancellation: &Cancellation) -> Result<HashMap<String, u32>, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::ArtifactRejected)?;
    let mut vocab = HashMap::with_capacity(MAX_VOCAB);
    for (id, line) in text.lines().enumerate() {
        cancellation.check()?;
        if id >= MAX_VOCAB || line.is_empty() || line.contains('\r') {
            return Err(Error::ArtifactRejected);
        }
        if vocab.insert(line.to_owned(), id as u32).is_some() {
            return Err(Error::ArtifactRejected);
        }
    }
    if vocab.len() != MAX_VOCAB
        || vocab.get("[PAD]") != Some(&PAD)
        || vocab.get("[UNK]") != Some(&UNK)
        || vocab.get("[CLS]") != Some(&CLS)
        || vocab.get("[SEP]") != Some(&SEP)
    {
        return Err(Error::ArtifactRejected);
    }
    Ok(vocab)
}

fn basic_tokens(input: &str) -> Result<Vec<String>, Error> {
    let mut normalized = String::with_capacity(input.len());
    for ch in input.chars() {
        if is_control(ch) {
            continue;
        }
        if is_chinese(ch) {
            normalized.push(' ');
            normalized.push(ch);
            normalized.push(' ');
        } else if ch.is_whitespace() {
            normalized.push(' ');
        } else {
            for lowered in ch.to_lowercase() {
                normalized.extend(lowered.nfd().filter(|mark| !is_combining_mark(*mark)));
            }
        }
    }
    let mut tokens = Vec::new();
    for chunk in normalized.split_whitespace() {
        let mut current = String::new();
        for ch in chunk.chars() {
            if is_punctuation(ch) {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push(ch.to_string());
            } else {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            tokens.push(current);
        }
    }
    Ok(tokens)
}

fn wordpiece(word: &str, vocab: &HashMap<String, u32>, output: &mut Vec<u32>) {
    let chars: Vec<char> = word.chars().collect();
    if chars.len() > MAX_WORD_CHARS {
        output.push(UNK);
        return;
    }
    let mut start = 0;
    let mut pieces = Vec::new();
    while start < chars.len() {
        let mut end = chars.len();
        let mut found = None;
        while start < end {
            let mut candidate = String::new();
            if start > 0 {
                candidate.push_str("##");
            }
            candidate.extend(chars[start..end].iter());
            if let Some(id) = vocab.get(&candidate) {
                found = Some(*id);
                break;
            }
            end -= 1;
        }
        match found {
            Some(id) => pieces.push(id),
            None => {
                output.push(UNK);
                return;
            }
        }
        start = end;
    }
    output.extend(pieces);
}

fn is_control(ch: char) -> bool {
    (ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
        || matches!(
            ch,
            '\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}'
        )
}

fn is_chinese(ch: char) -> bool {
    matches!(ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF |
        0x2A700..=0x2B73F | 0x2B740..=0x2B81F | 0x2B820..=0x2CEAF |
        0xF900..=0xFAFF | 0x2F800..=0x2FA1F)
}

fn is_punctuation(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(ch, '¡' | '¿' | '«' | '»' | '‹' | '›')
        || matches!(ch,
        '\u{2000}'..='\u{206F}' | '\u{2E00}'..='\u{2E7F}' |
        '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FF65}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ResourceLedgerLimits;
    use crate::chunking::{
        ChunkConfig, ChunkingBudget, MAX_CHUNK_TEXT_BYTES,
        MAX_INPUT_BYTES as MAX_CHUNK_INPUT_BYTES, stream_text_chunks,
        stream_text_chunks_with_budget,
    };

    fn vocab() -> HashMap<String, u32> {
        [
            ("[UNK]", 100),
            ("hello", 200),
            ("##s", 201),
            ("!", 999),
            ("a", 1037),
            ("b", 1038),
            ("##b", 11113),
            ("world", 2088),
        ]
        .into_iter()
        .map(|(s, id)| (s.into(), id))
        .collect()
    }

    fn test_tokenizer(ledger: &ResourceLedger) -> MiniLmTokenizer {
        MiniLmTokenizer {
            vocab: vocab(),
            _lease: ledger
                .reserve(
                    ResourceAmounts::ZERO.with(ResourceCategory::RuntimeMemory, ResourceBytes(1)),
                )
                .unwrap(),
        }
    }

    #[test]
    fn counted_ids_offsets_and_special_boundaries() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = test_tokenizer(&ledger);
        let cancel = Cancellation::default();
        for text in [
            "",
            "   ",
            "hello!",
            "[MASK]",
            "[CLS] [SEP] [UNK] [PAD]",
            "[mask]",
            "hello[MASK]hello",
            "«hello»",
            "a\u{200b}b",
            "e\u{301}",
            "🧪",
            "中文",
            "a".repeat(101).as_str(),
        ] {
            let counted = tokenizer.count_with_offsets(text, &cancel).unwrap();
            let encoded = tokenizer.encode(text, &cancel).unwrap();
            assert_eq!(counted.count, encoded.len(), "{text:?}");
            assert_eq!(
                counted
                    .offsets
                    .iter()
                    .map(|offset| offset.id)
                    .collect::<Vec<_>>(),
                encoded[1..encoded.len() - 1],
                "{text:?}"
            );
        }
        let exact = tokenizer
            .count_with_offsets("hello[MASK]hello", &cancel)
            .unwrap();
        assert_eq!(
            exact.offsets[0].input_scalar_provenance,
            ScalarProvenance::Exact(0..5)
        );
        assert_eq!(exact.offsets[1].input_utf8_byte_range, Some(5..11));
        assert_eq!(
            tokenizer
                .count_with_offsets(&"[MASK]".repeat(126), &cancel)
                .unwrap()
                .count,
            128
        );
        let pieces = tokenizer.count_with_offsets("hellos", &cancel).unwrap();
        assert_eq!(
            pieces
                .offsets
                .iter()
                .map(|offset| offset.id)
                .collect::<Vec<_>>(),
            [200, 201]
        );
        assert_eq!(
            pieces.offsets[0].input_scalar_provenance,
            ScalarProvenance::Exact(0..5)
        );
        assert_eq!(
            pieces.offsets[1].input_scalar_provenance,
            ScalarProvenance::Exact(5..6)
        );
        let lossy = tokenizer.count_with_offsets("HELLO", &cancel).unwrap();
        assert!(matches!(
            lossy.offsets[0].input_scalar_provenance,
            ScalarProvenance::Containing(_)
        ));
        assert_eq!(lossy.offsets[0].input_utf8_byte_range, None);
        let removed = tokenizer.count_with_offsets("a\u{200b}b", &cancel).unwrap();
        assert_eq!(
            removed.offsets[0].input_scalar_provenance,
            ScalarProvenance::Containing(0..3)
        );
    }

    #[test]
    fn chunk_boundaries_overlap_and_determinism() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = test_tokenizer(&ledger);
        let cancel = Cancellation::default();
        let collect = |text: &str, overlap| {
            let mut chunks = Vec::new();
            stream_text_chunks(
                &tokenizer,
                text,
                ChunkConfig {
                    overlap_content_tokens: overlap,
                },
                &cancel,
                |chunk| {
                    chunks.push(chunk);
                    Ok(())
                },
            )
            .unwrap();
            chunks
        };
        assert!(collect("", 0).is_empty());
        assert!(collect(" \t\n", 0).is_empty());
        for count in [125, 126] {
            let chunks = collect(&"hello ".repeat(count), 0);
            assert_eq!(chunks.len(), 1);
            assert_eq!(chunks[0].token_ids.len(), count + 2);
        }
        let input = "hello ".repeat(127);
        let chunks = collect(&input, 0);
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| chunk.text.as_str())
                .collect::<String>(),
            input
        );
        assert!(chunks.iter().all(|chunk| chunk.token_ids.len() <= 128));
        assert_eq!(chunks, collect(&input, 0));
        let overlapped = collect(&"hello ".repeat(300), 32);
        assert!(overlapped.len() > 2);
        for pair in overlapped.windows(2) {
            assert!(pair[1].normalized_scalar_range.start < pair[0].normalized_scalar_range.end);
            assert!(pair[1].normalized_scalar_range.end > pair[0].normalized_scalar_range.end);
            assert!(pair[1].token_ids.len() <= 128);
        }
        let boundary_input = format!("a{} b", " ".repeat(MAX_CHUNK_TEXT_BYTES - 1));
        let boundary_chunks = collect(&boundary_input, 0);
        assert_eq!(boundary_chunks[0].text.len(), MAX_CHUNK_TEXT_BYTES);
        assert!(
            boundary_chunks
                .iter()
                .all(|chunk| chunk.text.len() <= MAX_CHUNK_TEXT_BYTES)
        );
        assert_eq!(
            boundary_chunks
                .iter()
                .map(|chunk| chunk.text.as_str())
                .collect::<String>(),
            boundary_input
        );
        assert!(
            stream_text_chunks(
                &tokenizer,
                "hello",
                ChunkConfig {
                    overlap_content_tokens: 33
                },
                &cancel,
                |_| Ok(())
            )
            .is_err()
        );
        assert!(matches!(
            stream_text_chunks(
                &tokenizer,
                "[PAD]",
                ChunkConfig::default(),
                &cancel,
                |_| Ok(())
            ),
            Err(Error::InvalidRequest("active pad token"))
        ));
    }

    #[test]
    fn chunking_unbroken_unicode_cancellation_and_caps() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = test_tokenizer(&ledger);
        let cancel = Cancellation::default();
        for input in [
            "a".repeat(30_000),
            "hello!".repeat(1000),
            "e\u{301}\u{200b}🧪".repeat(1200),
            "[MASK]".repeat(300),
        ] {
            let mut end = 0;
            let mut emitted_chunks = Vec::new();
            let count = stream_text_chunks(
                &tokenizer,
                &input,
                ChunkConfig::default(),
                &cancel,
                |chunk| {
                    assert_eq!(chunk.normalized_utf8_byte_range.start, end);
                    end = chunk.normalized_utf8_byte_range.end;
                    assert_eq!(
                        tokenizer.encode(&chunk.text, &cancel).unwrap(),
                        chunk.token_ids
                    );
                    emitted_chunks.push(chunk.clone());
                    Ok(())
                },
            )
            .unwrap();
            assert!(count > 0);
            assert!(
                emitted_chunks
                    .iter()
                    .all(|chunk| chunk.text.len() <= MAX_CHUNK_TEXT_BYTES)
            );
            assert_eq!(end, input.nfc().collect::<String>().len());
        }
        let mut normalized_chunks = Vec::new();
        stream_text_chunks(
            &tokenizer,
            "e\u{301}\r\nhello",
            ChunkConfig::default(),
            &cancel,
            |chunk| {
                normalized_chunks.push(chunk);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(normalized_chunks[0].text, "\u{00e9}\nhello");
        assert_eq!(
            normalized_chunks[0].input_scalar_provenance,
            ScalarProvenance::Containing(0..9)
        );
        assert_eq!(normalized_chunks[0].input_utf8_byte_range, None);
        assert!(matches!(
            stream_text_chunks(
                &tokenizer,
                &"a".repeat(MAX_CHUNK_INPUT_BYTES + 1),
                ChunkConfig::default(),
                &cancel,
                |_| Ok(())
            ),
            Err(Error::InvalidRequest("chunk input bytes"))
        ));
        cancel.cancel();
        assert!(matches!(
            stream_text_chunks(
                &tokenizer,
                "hello",
                ChunkConfig::default(),
                &cancel,
                |_| Ok(())
            ),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn cancellation_during_bounded_tokenizer_count_is_observed() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = test_tokenizer(&ledger);
        let input = format!("{} ", "z".repeat(100)).repeat(80);
        let cancellation = Cancellation::default();
        let cancel_from_thread = cancellation.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let thread_barrier = barrier.clone();
        let canceller = std::thread::spawn(move || {
            thread_barrier.wait();
            std::thread::sleep(std::time::Duration::from_micros(100));
            cancel_from_thread.cancel();
        });
        barrier.wait();
        let result = tokenizer.count_with_offsets(&input, &cancellation);
        canceller.join().unwrap();
        assert_eq!(result, Err(Error::Cancelled));
    }

    #[test]
    fn chunking_stops_after_sink_cancellation_and_output_cap() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = test_tokenizer(&ledger);
        let last_chunk_cancel = Cancellation::default();
        let cancel_after_emit = last_chunk_cancel.clone();
        let mut budget = ChunkingBudget::default();
        let mut last_chunk_emitted = 0;
        assert_eq!(
            stream_text_chunks_with_budget(
                &tokenizer,
                "hello",
                ChunkConfig::default(),
                &last_chunk_cancel,
                &mut budget,
                MINILM_CONTENT_TOKENS,
                |_| {
                    last_chunk_emitted += 1;
                    cancel_after_emit.cancel();
                    Ok(())
                }
            ),
            Err(Error::Cancelled)
        );
        assert_eq!(last_chunk_emitted, 1);
        assert_eq!(budget.output_chunks(), 1);

        let cancel = Cancellation::default();
        let mut received = 0;
        assert!(matches!(
            stream_text_chunks(
                &tokenizer,
                &"hello ".repeat(300),
                ChunkConfig::default(),
                &cancel,
                |_| {
                    received += 1;
                    cancel.cancel();
                    Ok(())
                }
            ),
            Err(Error::Cancelled)
        ));
        assert_eq!(received, 1);
        let fresh = Cancellation::default();
        let mut emitted = 0;
        let result = stream_text_chunks(
            &tokenizer,
            &"a ".repeat((crate::chunking::MAX_OUTPUT_CHUNKS + 1) * 126),
            ChunkConfig::default(),
            &fresh,
            |_| {
                emitted += 1;
                Ok(())
            },
        );
        assert_eq!(result, Err(Error::ResourceExhausted));
        assert_eq!(emitted, crate::chunking::MAX_OUTPUT_CHUNKS);
    }

    #[test]
    fn normalization_and_wordpiece_boundaries() {
        let mut out = vec![CLS];
        for word in basic_tokens("HELLO! 世界!").unwrap() {
            wordpiece(&word, &vocab(), &mut out);
        }
        out.push(SEP);
        assert_eq!(out, [CLS, 200, 999, UNK, UNK, 999, SEP]);
    }

    #[test]
    fn oversized_word_is_unknown() {
        let mut out = Vec::new();
        wordpiece(&"a".repeat(101), &vocab(), &mut out);
        assert_eq!(out, [UNK]);
    }

    #[test]
    fn pinned_added_tokens_and_unicode_boundaries() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = MiniLmTokenizer {
            vocab: vocab(),
            _lease: ledger
                .reserve(
                    ResourceAmounts::ZERO.with(ResourceCategory::RuntimeMemory, ResourceBytes(1)),
                )
                .unwrap(),
        };
        let cancel = Cancellation::default();
        assert_eq!(
            tokenizer.encode("[MASK]", &cancel).unwrap(),
            [CLS, 103, SEP]
        );
        assert_eq!(
            tokenizer.encode("hello[MASK]hello", &cancel).unwrap(),
            [CLS, 200, 103, 200, SEP]
        );
        assert_eq!(
            basic_tokens("«hello» ‹hello›").unwrap(),
            ["«", "hello", "»", "‹", "hello", "›"]
        );
        for format in [
            '\u{00ad}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{2060}',
            '\u{feff}',
        ] {
            assert_eq!(basic_tokens(&format!("a{format}b")).unwrap(), ["ab"]);
        }
        assert!(matches!(
            tokenizer.encode(&"[MASK]".repeat(127), &cancel),
            Err(Error::InvalidRequest("tokenizer token limit"))
        ));
        let padded = tokenizer
            .encode_batch(&["[MASK]"], &ledger, &cancel)
            .unwrap();
        assert_eq!(&padded.input_ids[0][..3], &[CLS, 103, SEP]);
        assert_eq!(&padded.attention_mask[0][..3], &[1, 1, 1]);
        assert!(padded.input_ids[0][3..].iter().all(|id| *id == PAD));
        assert!(padded.attention_mask[0][3..].iter().all(|id| *id == 0));
    }

    #[test]
    fn encoding_reserves_and_pads() {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = MiniLmTokenizer {
            vocab: vocab(),
            _lease: ledger
                .reserve(
                    ResourceAmounts::ZERO.with(ResourceCategory::RuntimeMemory, ResourceBytes(1)),
                )
                .unwrap(),
        };
        let encoded = tokenizer
            .encode_batch(&["hello"], &ledger, &Cancellation::default())
            .unwrap();
        assert_eq!(encoded.input_ids[0][..3], [CLS, 200, SEP]);
        assert_eq!(encoded.attention_mask[0][..3], [1, 1, 1]);
        assert_eq!(encoded.input_ids[0].len(), 128);
        assert!(encoded.input_ids[0][3..].iter().all(|id| *id == PAD));
    }

    #[test]
    fn cancellation_and_tensor_admission_fail_before_output_allocation() {
        let mut limits = ResourceLedgerLimits::default();
        limits.categories = limits
            .categories
            .with(ResourceCategory::TensorBytes, ResourceBytes(1));
        let ledger = ResourceLedger::new(limits).unwrap();
        let tokenizer = MiniLmTokenizer {
            vocab: vocab(),
            _lease: ledger
                .reserve(
                    ResourceAmounts::ZERO.with(ResourceCategory::RuntimeMemory, ResourceBytes(1)),
                )
                .unwrap(),
        };
        assert!(matches!(
            tokenizer.encode_batch(&["hello"], &ledger, &Cancellation::default()),
            Err(Error::ResourceExhausted)
        ));
        let cancellation = Cancellation::default();
        cancellation.cancel();
        assert!(matches!(
            tokenizer.encode("hello", &cancellation),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    #[ignore = "requires the developer-acquired, ignored MiniLM package"]
    fn pinned_reference_outputs_match_tokenizers_cases() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let bytes = std::fs::read(root.join("vocab.txt")).unwrap();
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = MiniLmTokenizer {
            vocab: parse_vocab(&bytes, &Cancellation::default()).unwrap(),
            _lease: ledger
                .reserve(ResourceAmounts::ZERO.with(
                    ResourceCategory::RuntimeMemory,
                    ResourceBytes(bytes.len() as u64 * 8),
                ))
                .unwrap(),
        };
        let cases = [
            (
                "synthetic ASCII",
                [101, 12553, 2004, 6895, 2072, 102].as_slice(),
            ),
            ("Café naïve", [101, 7668, 15743, 102].as_slice()),
            (
                "Hello, world!",
                [101, 7592, 1010, 2088, 999, 102].as_slice(),
            ),
            ("unknown🧪token", [101, 100, 102].as_slice()),
            ("中文测试", [101, 1746, 1861, 100, 100, 102].as_slice()),
            ("", [101, 102].as_slice()),
            ("[MASK]", [101, 103, 102].as_slice()),
            (
                "\u{00ab}hello\u{00bb}",
                [101, 1077, 7592, 1090, 102].as_slice(),
            ),
            ("a\u{200b}b", [101, 11113, 102].as_slice()),
        ];
        for (input, expected) in cases {
            assert_eq!(
                tokenizer.encode(input, &Cancellation::default()).unwrap(),
                expected
            );
            let counted = tokenizer
                .count_with_offsets(input, &Cancellation::default())
                .unwrap();
            assert_eq!(counted.count, expected.len());
            assert_eq!(
                counted
                    .offsets
                    .iter()
                    .map(|offset| offset.id)
                    .collect::<Vec<_>>(),
                expected[1..expected.len() - 1]
            );
        }
        // These source-scalar ranges were checked against tokenizers 0.22.2.
        // The removed-mark case deliberately retains a wider containing range.
        for (text, expected) in [
            ("hello[MASK]hello", vec![0..5, 5..11, 11..16]),
            ("\u{00ab}hello\u{00bb}", vec![0..1, 1..6, 6..7]),
            ("中文", vec![0..1, 1..2]),
        ] {
            let counted = tokenizer
                .count_with_offsets(text, &Cancellation::default())
                .unwrap();
            assert_eq!(
                counted
                    .offsets
                    .iter()
                    .map(|offset| match &offset.input_scalar_provenance {
                        ScalarProvenance::Exact(range) => range.clone(),
                        ScalarProvenance::Containing(_) =>
                            panic!("expected exact reference offset"),
                    })
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
}
