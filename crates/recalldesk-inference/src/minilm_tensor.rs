//! Contained MiniLM CPU execution contract. No pooling is performed here.

use crate::{Error, tokenizer::MiniLmEncoding};
use ort::{
    ep::CPU,
    session::{Session, builder::GraphOptimizationLevel},
    value::{Tensor, TensorElementType, ValueType},
};

pub(crate) const SEQUENCE: usize = 128;
pub(crate) const DIMENSIONS: usize = 384;
const BATCH: usize = 1;
const REQUEST_MAGIC: &[u8; 4] = b"RDM1";
const RESPONSE_MAGIC: &[u8; 4] = b"RMO1";
const FLOAT_TYPE: u8 = 1;
type InputTensors = (u64, Vec<i64>, Vec<i64>, Vec<i64>);
const RESPONSE_HEADER: usize = 4 + 8 + 1 + 1 + 3 * 4;
const MAX_RESPONSE_BYTES: usize = RESPONSE_HEADER + BATCH * SEQUENCE * DIMENSIONS * 4;

pub(crate) fn validate_input(encoding: &MiniLmEncoding) -> Result<(), Error> {
    if encoding.input_ids.len() != BATCH
        || encoding.attention_mask.len() != BATCH
        || encoding.token_type_ids.len() != BATCH
        || encoding.input_ids[0].len() != SEQUENCE
        || encoding.attention_mask[0].len() != SEQUENCE
        || encoding.token_type_ids[0].len() != SEQUENCE
    {
        return Err(Error::InvalidRequest("MiniLM tensor shape"));
    }
    if encoding.input_ids[0].iter().any(|id| *id >= 30_522)
        || encoding.attention_mask[0].iter().any(|value| *value > 1)
        || encoding.token_type_ids[0].iter().any(|value| *value != 0)
    {
        return Err(Error::InvalidRequest("MiniLM tensor values"));
    }
    Ok(())
}

pub(crate) fn encode_request(id: u64, encoding: &MiniLmEncoding) -> Result<Vec<u8>, Error> {
    validate_input(encoding)?;
    let bytes = 4 + 8 + 4 + SEQUENCE * 3 * 4;
    let mut request = Vec::with_capacity(bytes);
    request.extend_from_slice(REQUEST_MAGIC);
    request.extend_from_slice(&id.to_le_bytes());
    request.extend_from_slice(&(SEQUENCE as u32).to_le_bytes());
    for values in [
        &encoding.input_ids[0],
        &encoding.attention_mask[0],
        &encoding.token_type_ids[0],
    ] {
        for value in values {
            request.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok(request)
}

pub(crate) fn decode_request(bytes: &[u8]) -> Result<InputTensors, Error> {
    if bytes.len() != 4 + 8 + 4 + SEQUENCE * 3 * 4
        || bytes.get(..4) != Some(REQUEST_MAGIC.as_slice())
    {
        return Err(Error::InvalidRequest("MiniLM request frame"));
    }
    let id = u64::from_le_bytes(
        bytes[4..12]
            .try_into()
            .map_err(|_| Error::InvalidRequest("MiniLM request id"))?,
    );
    if id == 0 || u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize != SEQUENCE {
        return Err(Error::InvalidRequest("MiniLM request metadata"));
    }
    let mut values = [Vec::new(), Vec::new(), Vec::new()];
    for (index, output) in values.iter_mut().enumerate() {
        output
            .try_reserve_exact(SEQUENCE)
            .map_err(|_| Error::ResourceExhausted)?;
        let start = 16 + index * SEQUENCE * 4;
        for chunk in bytes[start..start + SEQUENCE * 4].as_chunks::<4>().0 {
            let value = u32::from_le_bytes(*chunk);
            if (index == 0 && value >= 30_522) || (index > 0 && value > 1) {
                return Err(Error::InvalidRequest("MiniLM request values"));
            }
            output.push(i64::from(value));
        }
    }
    let [input_ids, attention_mask, token_type_ids] = values;
    Ok((id, input_ids, attention_mask, token_type_ids))
}

pub(crate) fn encode_response(id: u64, values: &[f32]) -> Result<Vec<u8>, Error> {
    if values.len() != BATCH * SEQUENCE * DIMENSIONS
        || values.iter().any(|value| !value.is_finite())
    {
        return Err(Error::InvalidEmbedding("MiniLM output"));
    }
    let mut response = Vec::with_capacity(MAX_RESPONSE_BYTES);
    response.extend_from_slice(RESPONSE_MAGIC);
    response.extend_from_slice(&id.to_le_bytes());
    response.extend_from_slice(&[FLOAT_TYPE, 3]);
    response.extend_from_slice(&(BATCH as u32).to_le_bytes());
    response.extend_from_slice(&(SEQUENCE as u32).to_le_bytes());
    response.extend_from_slice(&(DIMENSIONS as u32).to_le_bytes());
    for value in values {
        response.extend_from_slice(&value.to_le_bytes());
    }
    Ok(response)
}

pub(crate) fn decode_response(bytes: &[u8], id: u64) -> Result<Vec<f32>, Error> {
    if bytes.len() != RESPONSE_HEADER + BATCH * SEQUENCE * DIMENSIONS * 4
        || bytes.get(..4) != Some(RESPONSE_MAGIC.as_slice())
        || bytes.get(4..12) != Some(id.to_le_bytes().as_slice())
        || bytes.get(12) != Some(&FLOAT_TYPE)
        || bytes.get(13) != Some(&3)
        || bytes.get(14..18) != Some(&(BATCH as u32).to_le_bytes())
        || bytes.get(18..22) != Some(&(SEQUENCE as u32).to_le_bytes())
        || bytes.get(22..26) != Some(&(DIMENSIONS as u32).to_le_bytes())
    {
        return Err(Error::InvalidEmbedding("MiniLM output metadata"));
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(BATCH * SEQUENCE * DIMENSIONS)
        .map_err(|_| Error::ResourceExhausted)?;
    for chunk in bytes[RESPONSE_HEADER..].as_chunks::<4>().0 {
        let value = f32::from_le_bytes(*chunk);
        if !value.is_finite() {
            return Err(Error::InvalidEmbedding("MiniLM output values"));
        }
        values.push(value);
    }
    Ok(values)
}

fn outlet(outlet: &ort::value::Outlet, name: &str, output: bool) -> bool {
    if outlet.name() != name {
        return false;
    }
    if output {
        matches!(
            outlet.dtype(),
            ValueType::Tensor { ty: TensorElementType::Float32, shape, .. }
                if shape.len() == 3
        )
    } else {
        matches!(
            outlet.dtype(),
            ValueType::Tensor { ty: TensorElementType::Int64, shape, .. }
                if shape.len() == 2
        )
    }
}

/// Runs the verified model inside the contained worker. Output is unpooled
/// `[1, 128, 384]` float data for the later pooling milestone.
pub(crate) fn execute(
    model_bytes: &[u8],
    input_ids: Vec<i64>,
    attention_mask: Vec<i64>,
    token_type_ids: Vec<i64>,
) -> Result<Vec<f32>, Error> {
    if input_ids.len() != SEQUENCE
        || attention_mask.len() != SEQUENCE
        || token_type_ids.len() != SEQUENCE
    {
        return Err(Error::InvalidRequest("MiniLM tensor shape"));
    }
    let environment = ort::init_from(crate::native_loader::pinned_runtime_path()?)
        .map_err(|_| Error::ArtifactRejected)?
        .with_telemetry(false)
        .with_execution_providers([CPU::default().build()])
        .build()
        .map_err(|_| Error::WorkerFailed)?;
    let mut session = Session::builder(&environment)
        .map_err(|_| Error::WorkerFailed)?
        .with_execution_providers([CPU::default().build()])
        .map_err(|_| Error::WorkerFailed)?
        .with_intra_threads(1)
        .map_err(|_| Error::WorkerFailed)?
        .with_parallel_execution(false)
        .map_err(|_| Error::WorkerFailed)?
        .with_optimization_level(GraphOptimizationLevel::Disable)
        .map_err(|_| Error::WorkerFailed)?
        .with_memory_pattern(false)
        .map_err(|_| Error::WorkerFailed)?
        .commit_from_memory(model_bytes)
        .map_err(|_| Error::WorkerFailed)?;
    if session.inputs().len() != 3
        || session.outputs().len() != 1
        || !outlet(&session.inputs()[0], "input_ids", false)
        || !outlet(&session.inputs()[1], "attention_mask", false)
        || !outlet(&session.inputs()[2], "token_type_ids", false)
        || !outlet(&session.outputs()[0], "last_hidden_state", true)
    {
        return Err(Error::IncompatibleModel);
    }
    let ids =
        Tensor::from_array(([BATCH, SEQUENCE], input_ids)).map_err(|_| Error::WorkerFailed)?;
    let mask =
        Tensor::from_array(([BATCH, SEQUENCE], attention_mask)).map_err(|_| Error::WorkerFailed)?;
    let types =
        Tensor::from_array(([BATCH, SEQUENCE], token_type_ids)).map_err(|_| Error::WorkerFailed)?;
    let outputs = session
        .run(ort::inputs!["input_ids" => &ids, "attention_mask" => &mask, "token_type_ids" => &types])
        .map_err(|_| Error::WorkerFailed)?;
    if outputs.len() != 1 {
        return Err(Error::InvalidEmbedding("MiniLM output count"));
    }
    let (shape, values) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|_| Error::InvalidEmbedding("MiniLM output type"))?;
    if shape.as_ref() != [BATCH as i64, SEQUENCE as i64, DIMENSIONS as i64]
        || values.len() != BATCH * SEQUENCE * DIMENSIONS
        || values.iter().any(|value| !value.is_finite())
    {
        return Err(Error::InvalidEmbedding("MiniLM output shape"));
    }
    Ok(values.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ResourceLedger, ResourceLedgerLimits};
    use recalldesk_worker::resources::{ResourceAmounts, ResourceBytes, ResourceCategory};

    fn encoding() -> MiniLmEncoding {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let lease = ledger
            .reserve(ResourceAmounts::ZERO.with(ResourceCategory::TensorBytes, ResourceBytes(1)))
            .unwrap();
        MiniLmEncoding {
            input_ids: vec![vec![101; SEQUENCE]],
            attention_mask: vec![vec![1; SEQUENCE]],
            token_type_ids: vec![vec![0; SEQUENCE]],
            _lease: lease,
        }
    }

    #[test]
    fn request_and_response_contracts_are_bounded() {
        let input = encoding();
        let request = encode_request(7, &input).unwrap();
        let (id, ids, mask, types) = decode_request(&request).unwrap();
        assert_eq!(id, 7);
        assert_eq!(ids.len(), SEQUENCE);
        assert_eq!(mask.len(), SEQUENCE);
        assert_eq!(types.len(), SEQUENCE);
        let output = vec![0.25f32; BATCH * SEQUENCE * DIMENSIONS];
        let response = encode_response(7, &output).unwrap();
        assert_eq!(decode_response(&response, 7).unwrap(), output);
        let mut forged = response;
        forged[22] ^= 1;
        assert!(decode_response(&forged, 7).is_err());
        assert!(decode_request(&[0; 32]).is_err());
        assert!(validate_input(&input).is_ok());
    }

    #[test]
    fn malformed_values_and_shapes_fail_closed() {
        let mut input = encoding();
        input.input_ids[0][0] = 30_522;
        assert!(validate_input(&input).is_err());
        let mut input = encoding();
        input.attention_mask[0].pop();
        assert!(validate_input(&input).is_err());
        assert!(encode_response(1, &[f32::NAN]).is_err());
    }

    #[test]
    #[ignore = "developer-acquired package and runtime"]
    fn acquired_model_session_executes_directly_for_worker_diagnostics() {
        use crate::{Artifact, ArtifactStream, OfflineArtifactSource};
        use std::{fs::File, path::PathBuf};
        struct Source(PathBuf);
        impl OfflineArtifactSource for Source {
            fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
                Ok(ArtifactStream {
                    name: artifact.name.clone(),
                    reader: Box::new(
                        File::open(self.0.join(&artifact.name))
                            .map_err(|_| Error::ArtifactRejected)?,
                    ),
                })
            }
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let package =
            crate::minilm::prepare(&Source(root), &ledger, &crate::Cancellation::default())
                .unwrap();
        let values = execute(
            package.model_bytes().unwrap(),
            vec![101; SEQUENCE],
            vec![1; SEQUENCE],
            vec![0; SEQUENCE],
        )
        .unwrap();
        assert_eq!(values.len(), BATCH * SEQUENCE * DIMENSIONS);
    }
}
