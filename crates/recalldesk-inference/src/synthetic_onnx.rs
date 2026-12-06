//! Pinned, embedded ONNX graph gate. Model preflight creates no session or runtime load.
use crate::{
    Artifact, ArtifactStream, Cancellation, Error, ModelIdentity, ModelManifest,
    OfflineArtifactSource, PackagePolicy, ResourceAdmission, ResourceLease, TokenizerContract,
    VerifiedPackage, verify_package,
};
use sha2::{Digest, Sha256};
use std::io::Cursor;

const MODEL: &[u8] = include_bytes!("../fixtures/synthetic-add-v1.onnx");
const MANIFEST: &[u8] = include_bytes!("../fixtures/synthetic-add-v1.manifest");
const VOCAB: &[u8] = b"{}";
const MODEL_SHA256: [u8; 32] = [
    0x06, 0xa5, 0x30, 0x38, 0xb9, 0xfc, 0x57, 0x76, 0xde, 0x94, 0x7b, 0x21, 0xb2, 0x16, 0x77, 0x3d,
    0x70, 0x41, 0x1e, 0x66, 0xbf, 0xd9, 0xbe, 0xbc, 0x5f, 0xe0, 0x4f, 0x57, 0x0c, 0x91, 0x35, 0xbc,
];
const VOCAB_SHA256: [u8; 32] = [
    0x44, 0x13, 0x6f, 0xa3, 0x55, 0xb3, 0x67, 0x8a, 0x11, 0x46, 0xad, 0x16, 0xf7, 0xe8, 0x64, 0x9e,
    0x94, 0xfb, 0x4f, 0xc2, 0x1f, 0xe7, 0x7e, 0x83, 0x10, 0xc0, 0x60, 0xf6, 0x1c, 0xaa, 0xff, 0x8a,
];
const MANIFEST_SHA256: [u8; 32] = [
    0x7e, 0x81, 0xae, 0xf0, 0x1c, 0x35, 0xfa, 0x4d, 0xb1, 0x32, 0x24, 0xe9, 0x55, 0xcd, 0xe1, 0xa9,
    0x3a, 0x66, 0x8a, 0x1e, 0xe2, 0x25, 0xc2, 0x6c, 0x09, 0xf4, 0xbd, 0xeb, 0x3d, 0x18, 0xd5, 0x4a,
];
const MODEL_NAME: &str = "synthetic-add-v1.onnx";
const MAX_MODEL_BYTES: usize = 512;
const MAX_TENSOR_BYTES: usize = 64;

fn pinned_manifest() -> ModelManifest {
    ModelManifest {
        identity: ModelIdentity {
            repository: "synthetic/onnx-add".into(),
            immutable_revision: "v1".into(),
            manifest_version: 1,
            manifest_sha256: MANIFEST_SHA256,
        },
        artifacts: vec![
            Artifact {
                name: MODEL_NAME.into(),
                byte_len: 154,
                sha256: MODEL_SHA256,
            },
            Artifact {
                name: "synthetic-vocab.json".into(),
                byte_len: 2,
                sha256: VOCAB_SHA256,
            },
        ],
        tokenizer: TokenizerContract {
            revision: "synthetic-onnx-v1".into(),
            vocabulary_artifact: "synthetic-vocab.json".into(),
            vocabulary_size: 5,
            max_tokens: 4,
            query_prefix: String::new(),
            passage_prefix: String::new(),
        },
        dimensions: 4,
        pooling_revision: "none-v1".into(),
        normalization_revision: "none-v1".into(),
        runtime_compatibility: "ort-1.31-cpu".into(),
        license_notice: "Generated synthetic fixture; RecallDesk Apache-2.0".into(),
    }
}

struct PinnedPolicy;
impl PackagePolicy for PinnedPolicy {
    fn permits(&self, manifest: &ModelManifest) -> bool {
        manifest == &pinned_manifest()
    }
}
struct EmbeddedSource;
impl OfflineArtifactSource for EmbeddedSource {
    fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
        let bytes = match artifact.name.as_str() {
            MODEL_NAME => MODEL,
            "synthetic-vocab.json" => VOCAB,
            _ => return Err(Error::ArtifactRejected),
        };
        Ok(ArtifactStream {
            name: artifact.name.clone(),
            reader: Box::new(Cursor::new(bytes)),
        })
    }
}
struct SmallAdmission;
struct SmallLease;
impl ResourceLease for SmallLease {}
impl ResourceAdmission for SmallAdmission {
    type Lease = SmallLease;
    fn reserve(&self, bytes: u64) -> Result<SmallLease, Error> {
        if bytes > MAX_MODEL_BYTES as u64 {
            return Err(Error::ResourceExhausted);
        }
        Ok(SmallLease)
    }
}

/// Proof that the fixed embedded bytes passed artifact and graph checks. B.4.B
/// must keep this token alive through session creation, inside the worker only.
pub struct ValidatedSyntheticModel(VerifiedPackage<SmallLease>);
impl ValidatedSyntheticModel {
    pub fn bytes(&self) -> &[u8] {
        self.0.artifact(MODEL_NAME).unwrap_or_default()
    }
}

/// The only approved model is embedded; no caller-supplied path or model is accepted.
pub fn prepare(cancellation: &Cancellation) -> Result<ValidatedSyntheticModel, Error> {
    if !cfg!(debug_assertions) || option_env!("RECALLDESK_INFERENCE_BUILD_PROFILE") != Some("debug")
    {
        return Err(Error::WorkerTrustRejected);
    }
    if Sha256::digest(MANIFEST).as_slice() != MANIFEST_SHA256 {
        return Err(Error::ArtifactRejected);
    }
    let package = verify_package(
        pinned_manifest(),
        &PinnedPolicy,
        &EmbeddedSource,
        &SmallAdmission,
        cancellation,
    )?;
    validate_graph(
        package
            .artifact(MODEL_NAME)
            .ok_or(Error::ArtifactRejected)?,
    )?;
    cancellation.check()?;
    Ok(ValidatedSyntheticModel(package))
}

fn rejected() -> Error {
    Error::ArtifactRejected
}

/// A closed, allocation-free decoder for this one approved ONNX protobuf shape.
/// Each nested message consumes exactly the expected fields in canonical order.
struct Fields<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }
    fn varint(&mut self) -> Result<u64, Error> {
        let mut result = 0u64;
        for shift in (0..=63).step_by(7) {
            let byte = *self.bytes.get(self.offset).ok_or_else(rejected)?;
            self.offset = self.offset.checked_add(1).ok_or_else(rejected)?;
            if shift == 63 && byte > 1 {
                return Err(rejected());
            }
            result |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
        }
        Err(rejected())
    }
    fn key(&mut self, number: u64, wire: u64) -> Result<(), Error> {
        if self.varint()? != ((number << 3) | wire) {
            return Err(rejected());
        }
        Ok(())
    }
    fn number(&mut self, field: u64, expected: u64) -> Result<(), Error> {
        self.key(field, 0)?;
        if self.varint()? != expected {
            return Err(rejected());
        }
        Ok(())
    }
    fn data(&mut self, field: u64) -> Result<&'a [u8], Error> {
        self.key(field, 2)?;
        let len = usize::try_from(self.varint()?).map_err(|_| rejected())?;
        let end = self.offset.checked_add(len).ok_or_else(rejected)?;
        let bytes = self.bytes.get(self.offset..end).ok_or_else(rejected)?;
        self.offset = end;
        Ok(bytes)
    }
    fn text(&mut self, field: u64, expected: &[u8]) -> Result<(), Error> {
        if self.data(field)? != expected {
            return Err(rejected());
        }
        Ok(())
    }
    fn finish(&self) -> Result<(), Error> {
        if self.offset != self.bytes.len() {
            return Err(rejected());
        }
        Ok(())
    }
}

fn value_info(bytes: &[u8], name: &[u8]) -> Result<(), Error> {
    let mut value = Fields::new(bytes);
    value.text(1, name)?;
    let mut value_type = Fields::new(value.data(2)?);
    let mut tensor = Fields::new(value_type.data(1)?);
    tensor.number(1, 1)?; // FLOAT
    let mut shape = Fields::new(tensor.data(2)?);
    for expected in [1, 4] {
        let mut dimension = Fields::new(shape.data(1)?);
        dimension.number(1, expected)?;
        dimension.finish()?;
    }
    shape.finish()?;
    tensor.finish()?;
    value_type.finish()?;
    value.finish()
}

fn validate_graph(bytes: &[u8]) -> Result<(), Error> {
    if bytes.is_empty() || bytes.len() > MAX_MODEL_BYTES {
        return Err(rejected());
    }
    let mut model = Fields::new(bytes);
    model.number(1, 9)?; // IR version
    let mut graph = Fields::new(model.data(7)?);
    let mut node = Fields::new(graph.data(1)?);
    node.text(1, b"input")?;
    node.text(1, b"bias")?;
    node.text(2, b"output")?;
    node.text(3, b"synthetic_add")?;
    node.text(4, b"Add")?; // default domain only; no attributes
    node.finish()?;
    graph.text(2, b"synthetic_add_graph")?;
    let mut bias = Fields::new(graph.data(5)?);
    bias.number(1, 4)?;
    bias.number(2, 1)?; // FLOAT
    let floats = bias.data(4)?;
    let tensor_bytes = 4usize.checked_mul(4).ok_or(Error::ResourceExhausted)?;
    if tensor_bytes > MAX_TENSOR_BYTES || floats.len() != tensor_bytes {
        return Err(rejected());
    }
    for (chunk, expected) in floats
        .as_chunks::<4>()
        .0
        .iter()
        .zip([1.0f32, 2.0, 3.0, 4.0])
    {
        if *chunk != expected.to_le_bytes() {
            return Err(rejected());
        }
    }
    bias.text(8, b"bias")?;
    bias.finish()?; // rejects external_data/data_location and all other fields
    value_info(graph.data(11)?, b"input")?;
    value_info(graph.data(12)?, b"output")?;
    graph.finish()?;
    let mut opset = Fields::new(model.data(8)?);
    opset.number(2, 13)?; // absent domain = standard ONNX domain
    opset.finish()?;
    model.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_fixture_and_release_gate() {
        assert_eq!(MODEL.len(), 154);
        assert!(validate_graph(MODEL).is_ok());
        let result = prepare(&Cancellation::default());
        if cfg!(debug_assertions) {
            assert_eq!(
                result.ok().map(|model| model.bytes().to_vec()),
                Some(MODEL.to_vec())
            );
        } else {
            assert!(matches!(result, Err(Error::WorkerTrustRejected)));
        }
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_profile_denies_model_preparation() {
        assert!(matches!(
            prepare(&Cancellation::default()),
            Err(Error::WorkerTrustRejected)
        ));
    }

    #[test]
    fn rejects_graph_mutations_and_truncation() {
        for replacement in [b"Mul".as_slice(), b"Sub".as_slice()] {
            let mut bad = MODEL.to_vec();
            let offset = bad.windows(3).position(|w| w == b"Add").unwrap();
            bad.splice(offset..offset + 3, replacement.iter().copied());
            assert!(validate_graph(&bad).is_err());
        }
        for needle in [b"input".as_slice(), b"output", b"bias"] {
            let mut bad = MODEL.to_vec();
            let offset = bad.windows(needle.len()).position(|w| w == needle).unwrap();
            bad[offset] ^= 1;
            assert!(validate_graph(&bad).is_err());
        }
        for length in 0..MODEL.len() {
            assert!(validate_graph(&MODEL[..length]).is_err());
        }
        assert!(validate_graph(&[0; MAX_MODEL_BYTES + 1]).is_err());
    }

    #[test]
    fn rejects_external_data_custom_domain_and_extra_graph_fields() {
        let mut bad = MODEL.to_vec();
        let offset = bad.windows(4).position(|w| w == b"bias").unwrap();
        bad[offset] = b'B';
        assert!(validate_graph(&bad).is_err());
        for suffix in [
            &[0x70, 0x01][..],       // data_location = EXTERNAL
            &[0x6a, 0x00][..],       // external_data entry
            &[0x3a, 0x01, b'x'][..], // custom node domain
            &[0x08, 0x01][..],       // extra top-level field
        ] {
            let mut bad = MODEL.to_vec();
            bad.extend_from_slice(suffix);
            assert!(validate_graph(&bad).is_err());
        }
    }

    #[test]
    fn rejects_dimensions_types_opset_and_tensor_data() {
        for (needle, replacement) in [
            (vec![0x08, 0x09], vec![0x08, 0x08]), // IR version
            (vec![0x10, 0x0d], vec![0x10, 0x0e]), // opset
            (vec![0x08, 0x04], vec![0x08, 0x00]), // shape/tensor dimension
            (vec![0x10, 0x01], vec![0x10, 0x07]), // tensor type
            (
                1.0f32.to_le_bytes().to_vec(),
                f32::INFINITY.to_le_bytes().to_vec(),
            ),
        ] {
            let mut bad = MODEL.to_vec();
            let offset = bad.windows(needle.len()).position(|w| w == needle).unwrap();
            bad[offset..offset + needle.len()].copy_from_slice(&replacement);
            assert!(validate_graph(&bad).is_err());
        }
    }

    #[test]
    fn rejects_malformed_wire_lengths_and_overflow() {
        for bytes in [
            vec![0x08, 0x80],
            vec![
                0x08, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02,
            ],
            vec![0x08, 0x09, 0x3a, 0xff, 0xff, 0xff, 0xff, 0x0f],
        ] {
            assert!(validate_graph(&bytes).is_err());
        }
        let mut bad = MODEL.to_vec();
        bad.push(0);
        assert!(validate_graph(&bad).is_err());
    }
}
