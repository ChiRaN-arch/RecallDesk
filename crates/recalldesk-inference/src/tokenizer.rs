//! Bounded WordPiece tokenizer for the pinned MiniLM package.
//!
//! This intentionally implements only the verified BERT tokenizer contract. It
//! does not execute tokenizer JSON or any remotely supplied code.

use std::collections::HashMap;

use recalldesk_worker::resources::{
    ResourceAmounts, ResourceBytes, ResourceCategory, ResourceLedger, ResourceReservation,
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::{Cancellation, Error, TokenBatch};

const MAX_INPUT_BYTES: usize = 1 << 20;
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

impl MiniLmTokenizer {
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

    fn vocab() -> HashMap<String, u32> {
        [("[UNK]", 100), ("hello", 200), ("##s", 201), ("!", 999)]
            .into_iter()
            .map(|(s, id)| (s.into(), id))
            .collect()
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
        ];
        for (input, expected) in cases {
            assert_eq!(
                tokenizer.encode(input, &Cancellation::default()).unwrap(),
                expected
            );
        }
    }
}
