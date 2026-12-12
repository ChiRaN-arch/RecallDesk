//! Strict v1 framing: existing canonical magic/schema/domain, followed by one
//! tag-1 length-delimited canonical JSON value. Unknown/duplicate fields, trailing
//! bytes, alternative JSON encodings and unsupported profiles are rejected.
use super::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(super) fn frame(domain: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut bytes = b"RecallDesk.Identity\0".to_vec();
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&(domain.len() as u64).to_le_bytes());
    bytes.extend_from_slice(domain);
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}
fn encode<T: Serialize>(domain: &[u8], value: &T, max: usize) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(value).map_err(|_| PublicationError::InvalidDocument)?;
    let framed = frame(domain, &payload);
    if framed.len() > max {
        return Err(PublicationError::ResourceLimit);
    }
    Ok(framed)
}
fn decode<T: Serialize + DeserializeOwned>(domain: &[u8], bytes: &[u8], max: usize) -> Result<T> {
    decode_checked(domain, bytes, max, &mut |_| Ok(()))
}

// Owned JSON decoding visits the input incrementally, so cancellation can stop
// an actual parse rather than only checking before a monolithic parse.
struct CheckedReader<'a, F> {
    remaining: &'a [u8],
    consumed: usize,
    next: usize,
    checkpoint: &'a mut F,
    stopped: Option<PublicationError>,
}
impl<F: FnMut(usize) -> Result<()>> std::io::Read for CheckedReader<'_, F> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.consumed >= self.next {
            if let Err(error) = (self.checkpoint)(self.consumed) {
                self.stopped = Some(error);
                return Err(std::io::Error::other("bounded evidence decoding stopped"));
            }
            self.next = self.consumed + 256;
        }
        let n = out
            .len()
            .min(self.remaining.len())
            .min(self.next - self.consumed);
        out[..n].copy_from_slice(&self.remaining[..n]);
        self.remaining = &self.remaining[n..];
        self.consumed += n;
        Ok(n)
    }
}
fn decode_checked<T: Serialize + DeserializeOwned>(
    domain: &[u8],
    bytes: &[u8],
    max: usize,
    checkpoint: &mut impl FnMut(usize) -> Result<()>,
) -> Result<T> {
    if bytes.len() > max {
        return Err(PublicationError::ResourceLimit);
    }
    let prefix = frame(domain, &[]);
    let n = prefix.len();
    if bytes.len() < n || bytes[..n - 8] != prefix[..n - 8] {
        return invalid();
    }
    let len = u64::from_le_bytes(
        bytes[n - 8..n]
            .try_into()
            .map_err(|_| PublicationError::InvalidDocument)?,
    );
    if len != (bytes.len() - n) as u64 {
        return invalid();
    }
    let mut reader = CheckedReader {
        remaining: &bytes[n..],
        consumed: 0,
        next: 0,
        checkpoint,
        stopped: None,
    };
    let decoded = serde_json::from_reader(&mut reader);
    let value: T = match decoded {
        Ok(value) => value,
        Err(_) => {
            return Err(reader
                .stopped
                .take()
                .unwrap_or(PublicationError::InvalidDocument));
        }
    };
    (reader.checkpoint)(reader.consumed)?;
    // Nested serde contracts may allow unknown fields; canonical round-trip
    // equality rejects them as well as duplicate keys and alternate framing.
    if encode(domain, &value, max)? != bytes {
        return invalid();
    }
    Ok(value)
}

pub(super) struct Transcript(Sha256);
impl Transcript {
    pub(super) fn new(domain: &[u8]) -> Self {
        let mut hash = Sha256::new();
        hash.update(frame(domain, &[]));
        Self(hash)
    }
    pub(super) fn field(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }
    pub(super) fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

/// Stores every revision-v1 metadata input, including explicit option presence
/// and empty rich-metadata lists. This initial synthetic profile refuses rich
/// formats rather than inventing missing historical metadata or parser inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Header {
    pub(super) profile: String,
    pub(super) schemas: [u16; 4],
    pub(super) normalization: String,
    pub(super) extraction_revision: String,
    pub(super) state: ExtractionState,
    pub(super) failure: Option<ExtractionFailure>,
    pub(super) parser: Option<String>,
    pub(super) text_metadata: Option<TextMetadata>,
    pub(super) pdf_metadata: Option<PdfMetadata>,
    pub(super) kinds: Vec<SegmentKind>,
    pub(super) warnings: Vec<ExtractionWarning>,
    pub(super) parts: Vec<DocumentPartMetadata>,
    pub(super) worksheets: Vec<WorksheetMetadata>,
    pub(super) slides: Vec<PresentationSlideMetadata>,
}
impl Header {
    pub(super) fn from_extraction(e: &ExtractionResult, revision: &str) -> Result<Self> {
        let h = Self {
            profile: "synthetic-inline-text-v1".into(),
            schemas: [1; 4],
            normalization: recalldesk_inference::chunking::TEXT_NORMALIZATION_REVISION.into(),
            extraction_revision: revision.into(),
            state: e.state,
            failure: e.failure.clone(),
            parser: e.parser_identity.clone(),
            text_metadata: e.text_metadata.clone(),
            pdf_metadata: e.pdf_metadata.clone(),
            kinds: e.segments.iter().map(|s| s.kind).collect(),
            warnings: e.warnings.clone(),
            parts: e.document_parts.clone(),
            worksheets: e.worksheets.clone(),
            slides: e.presentation_slides.clone(),
        };
        h.validate()?;
        Ok(h)
    }
    pub(super) fn validate(&self) -> Result<()> {
        fn label(s: &str) -> bool {
            !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
        }
        if self.profile != "synthetic-inline-text-v1"
            || self.schemas != [1; 4]
            || self.normalization != recalldesk_inference::chunking::TEXT_NORMALIZATION_REVISION
            || !label(&self.extraction_revision)
            || self.parser.as_ref().is_some_and(|s| !label(s))
            || self.state != ExtractionState::Completed
            || self.failure.is_some()
            || self.pdf_metadata.is_some()
            || !self.parts.is_empty()
            || !self.worksheets.is_empty()
            || !self.slides.is_empty()
            || self.kinds.is_empty()
            || self.kinds.len() > MAX_ROWS
            || self
                .kinds
                .iter()
                .any(|k| !matches!(k, SegmentKind::Line | SegmentKind::Paragraph))
            || self.warnings.len() > 64
            || self.warnings.iter().any(|w| w.message.len() > 1024)
            || self.text_metadata.as_ref().is_some_and(|m| {
                m.encoding == DetectedEncoding::Unsupported
                    || !matches!(
                        m.language,
                        SourceLanguage::PlainText | SourceLanguage::Markdown
                    )
            })
        {
            return invalid();
        }
        Ok(())
    }
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        encode(b"semantic-revision-evidence", self, MAX_HEADER)
    }
    pub(super) fn decode(bytes: &[u8]) -> Result<Self> {
        let h: Self = decode(b"semantic-revision-evidence", bytes, MAX_HEADER)?;
        h.validate()?;
        Ok(h)
    }
    pub(super) fn decode_checked(
        bytes: &[u8],
        checkpoint: &mut impl FnMut(usize) -> Result<()>,
    ) -> Result<Self> {
        let h: Self = decode_checked(b"semantic-revision-evidence", bytes, MAX_HEADER, checkpoint)?;
        h.validate()?;
        Ok(h)
    }
    pub(super) fn extraction(&self, size: u64) -> ExtractionResult {
        ExtractionResult {
            job_id: JobId(0),
            state: self.state,
            failure: self.failure.clone(),
            segments: Vec::with_capacity(self.kinds.len()),
            warnings: self.warnings.clone(),
            parser_identity: self.parser.clone(),
            text_metadata: self.text_metadata.clone(),
            pdf_metadata: self.pdf_metadata.clone(),
            document_parts: self.parts.clone(),
            worksheets: self.worksheets.clone(),
            presentation_slides: self.slides.clone(),
            statistics: ExtractionStatistics {
                input_bytes: size,
                output_text_bytes: 0,
                segment_count: 0,
                elapsed_ms: 0,
            },
        }
    }
}

pub(super) fn decode_location(expected_kind: &str, bytes: &[u8]) -> Result<SourceLocation> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct InlineSnapshot {
        version: u8,
        location: SourceLocation,
        metadata: IndexMetadata,
    }
    let decoded: InlineSnapshot =
        serde_json::from_slice(bytes).map_err(|_| PublicationError::InvalidDocument)?;
    if decoded.version != 1 || kind(&decoded.location)? != expected_kind {
        return invalid();
    }
    match decoded.location {
        SourceLocation::LineRange { start, end } if start > 0 && end >= start => {}
        SourceLocation::Paragraph { index } if index > 0 => {}
        SourceLocation::Heading { index, level } if index > 0 && (1..=6).contains(&level) => {}
        _ => return invalid(),
    }
    let (_, canonical) = encode_synthetic_inline_location(&decoded.location)
        .map_err(|_| PublicationError::InvalidDocument)?;
    if canonical != bytes || decoded.metadata != IndexMetadata::Inline {
        return invalid();
    }
    Ok(decoded.location)
}
fn kind(location: &SourceLocation) -> Result<&'static str> {
    match location {
        SourceLocation::LineRange { .. } => Ok("line_range"),
        SourceLocation::Paragraph { .. } => Ok("paragraph"),
        SourceLocation::Heading { .. } => Ok("heading"),
        _ => invalid(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Provenance {
    pub(super) primary_kind: String,
    pub(super) spans: Vec<(u32, u32, u32)>, // segment ordinal, scalar start/end
    headings: Vec<(u32, u8, u32)>,          // segment ordinal, heading level, content tokens
    pub(super) elided: bool,
    separators: u32,
}
impl Provenance {
    pub(super) fn from_chunk(c: &DocumentChunk, e: &ExtractionResult) -> Result<Self> {
        let reference = |location: &SourceLocation| -> Result<usize> {
            let mut matches = e
                .segments
                .iter()
                .enumerate()
                .filter(|(_, s)| s.location == *location);
            let (index, _) = matches.next().ok_or(PublicationError::InvalidDocument)?;
            if matches.next().is_some() {
                return invalid();
            }
            Ok(index)
        };
        let spans = c
            .source_spans
            .iter()
            .map(|s| {
                let index = reference(&s.location)?;
                if s.scalar_range.start > s.scalar_range.end
                    || s.scalar_range.end > e.segments[index].text.chars().count()
                {
                    return invalid();
                }
                Ok((
                    index as u32,
                    s.scalar_range.start as u32,
                    s.scalar_range.end as u32,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let headings = c
            .heading_context
            .iter()
            .map(|h| {
                let index = reference(&h.location)?;
                if e.segments[index].text != h.text {
                    return invalid();
                }
                Ok((index as u32, h.level, h.content_tokens as u32))
            })
            .collect::<Result<Vec<_>>>()?;
        let primary = c
            .source_spans
            .first()
            .ok_or(PublicationError::InvalidDocument)?;
        Ok(Self {
            primary_kind: kind(&primary.location)?.into(),
            spans,
            headings,
            elided: c.heading_context_elided,
            separators: c.structural_separator_count as u32,
        })
    }
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        encode(
            b"semantic-chunk-provenance",
            self,
            super::super::MAX_LOCATION,
        )
    }
    pub(super) fn decode(bytes: &[u8]) -> Result<Self> {
        let p: Self = decode(
            b"semantic-chunk-provenance",
            bytes,
            super::super::MAX_LOCATION,
        )?;
        if p.spans.is_empty()
            || p.spans.len() > MAX_ROWS
            || p.headings.len() > 6
            || p.separators > MAX_ROWS as u32
            || !matches!(
                p.primary_kind.as_str(),
                "line_range" | "paragraph" | "heading"
            )
            || p.spans
                .iter()
                .any(|(i, s, e)| *i >= MAX_ROWS as u32 || s > e || *e > 256 * 1024)
            || p.headings
                .iter()
                .any(|(i, l, t)| *i >= MAX_ROWS as u32 || !(1..=6).contains(l) || *t > 126)
        {
            return invalid();
        }
        Ok(p)
    }
}
pub(super) fn complete_input(c: &DocumentChunk) -> Result<String> {
    let len = c
        .heading_context
        .iter()
        .try_fold(c.text.len(), |n, h| n.checked_add(h.text.len() + 1))
        .ok_or(PublicationError::ResourceLimit)?;
    if len > 8 * 1024 {
        return Err(PublicationError::ResourceLimit);
    }
    let mut input = String::with_capacity(len);
    for h in &c.heading_context {
        input.push_str(&h.text);
        input.push('\n');
    }
    input.push_str(&c.text);
    Ok(input)
}

/// Complete compatibility derivation inputs; model bytes are never persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Descriptor {
    model: (String, String, u32, [u8; 32]),
    artifacts: Vec<(String, u64, [u8; 32])>,
    tokenizer: (String, String, u32, usize, String, String, String),
    output: (usize, String, String, String),
    revisions: (String, String, String, String, String, String),
    overlap: usize,
    schemas: [u16; 4],
}
impl Descriptor {
    pub(super) fn new(m: &ModelManifest, c: DocumentChunkConfig) -> Self {
        Self {
            model: (
                m.identity.repository.clone(),
                m.identity.immutable_revision.clone(),
                m.identity.manifest_version,
                m.identity.manifest_sha256,
            ),
            artifacts: m
                .artifacts
                .iter()
                .map(|a| (a.name.clone(), a.byte_len, a.sha256))
                .collect(),
            tokenizer: (
                m.tokenizer.revision.clone(),
                m.tokenizer.vocabulary_artifact.clone(),
                m.tokenizer.vocabulary_size,
                m.tokenizer.max_tokens,
                m.tokenizer.query_prefix.clone(),
                m.tokenizer.passage_prefix.clone(),
                recalldesk_inference::tokenizer::TOKENIZER_IMPLEMENTATION_REVISION.into(),
            ),
            output: (
                m.dimensions,
                m.pooling_revision.clone(),
                m.normalization_revision.clone(),
                m.runtime_compatibility.clone(),
            ),
            revisions: (
                recalldesk_inference::chunking::TEXT_NORMALIZATION_REVISION.into(),
                recalldesk_inference::chunking::CHUNKER_REVISION.into(),
                DOCUMENT_CHUNKER_REVISION.into(),
                INPUT_CONSTRUCTION_REVISION.into(),
                HEADING_CONTEXT_REVISION.into(),
                STRUCTURAL_SEPARATOR_REVISION.into(),
            ),
            overlap: c.overlap_content_tokens,
            schemas: [1; 4],
        }
    }
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        encode(b"semantic-compatibility-descriptor", self, MAX_HEADER)
    }
    pub(super) fn decode(bytes: &[u8]) -> Result<Self> {
        decode(b"semantic-compatibility-descriptor", bytes, MAX_HEADER)
    }
}

pub(super) fn synthetic_model() -> ModelManifest {
    use recalldesk_inference::{Artifact, ModelIdentity, TokenizerContract};
    // These are explicit fixture identities, never statements about MiniLM
    // artifacts. Vocabulary IDs agree with synthetic_test_tokenizer's code.
    let assets = [
        (
            "vocab.txt",
            b"[PAD]=0;[UNK]=100;hello=200;world=201;a=202;b=203".as_slice(),
        ),
        ("tokenizer.json", b"synthetic-bert-v1".as_slice()),
        ("tokenizer_config.json", b"synthetic-128-v1".as_slice()),
        ("special_tokens_map.json", b"CLS=101;SEP=102".as_slice()),
        ("model_synthetic.onnx", b"no-inference-fixture".as_slice()),
    ];
    ModelManifest {
        identity: ModelIdentity {
            repository: "synthetic/durable-receipt".into(),
            immutable_revision: "fixture-v1".into(),
            manifest_version: 1,
            manifest_sha256: digest(b"synthetic-durable-policy-v1"),
        },
        artifacts: assets
            .iter()
            .map(|(name, bytes)| Artifact {
                name: (*name).into(),
                byte_len: bytes.len() as u64,
                sha256: digest(bytes),
            })
            .collect(),
        tokenizer: TokenizerContract {
            revision: "synthetic-tokenizer-v1".into(),
            vocabulary_artifact: "vocab.txt".into(),
            vocabulary_size: 204,
            max_tokens: 128,
            query_prefix: String::new(),
            passage_prefix: String::new(),
        },
        dimensions: 384,
        pooling_revision: "synthetic-pooling-v1".into(),
        normalization_revision: "l2-v1".into(),
        runtime_compatibility: "synthetic-cpu-v1".into(),
        license_notice: "Synthetic only; no model".into(),
    }
}
