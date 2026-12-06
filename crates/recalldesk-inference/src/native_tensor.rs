//! Fixed four-float ONNX execution contract, reachable only in the debug worker.
use crate::{Error, synthetic_onnx::ValidatedSyntheticModel};
use ort::{
    ep::CPU,
    session::{Session, builder::GraphOptimizationLevel},
    value::{Tensor, TensorElementType, ValueType},
};

pub(crate) const TENSOR_LEN: usize = 4;
const TENSOR_BYTES: usize = TENSOR_LEN * std::mem::size_of::<f32>();
const MAX_TENSOR_BYTES: usize = 64;
const TOLERANCE: f32 = 1e-6;
const REQUEST_MAGIC: &[u8; 4] = b"RDO1";
const RESPONSE_MAGIC: &[u8; 4] = b"RDA1";
const RESPONSE_NAME: &[u8; 6] = b"output";
const FLOAT_TYPE: u8 = 1;

fn bounded_tensor() -> Result<(), Error> {
    let bytes = TENSOR_LEN
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or(Error::ResourceExhausted)?;
    let total = bytes.checked_mul(2).ok_or(Error::ResourceExhausted)?;
    if bytes != TENSOR_BYTES || total > MAX_TENSOR_BYTES {
        return Err(Error::ResourceExhausted);
    }
    Ok(())
}

pub(crate) fn validate_input(input: &[f32]) -> Result<[f32; TENSOR_LEN], Error> {
    bounded_tensor()?;
    let values: [f32; TENSOR_LEN] = input
        .try_into()
        .map_err(|_| Error::InvalidRequest("tensor shape"))?;
    if values.iter().any(|value| !value.is_finite())
        || expected(&values).iter().any(|value| !value.is_finite())
    {
        return Err(Error::InvalidRequest("non-finite tensor input"));
    }
    Ok(values)
}

fn expected(input: &[f32; TENSOR_LEN]) -> [f32; TENSOR_LEN] {
    std::array::from_fn(|i| input[i] + (i + 1) as f32)
}

fn validate_output(input: &[f32; TENSOR_LEN], output: &[f32]) -> Result<[f32; TENSOR_LEN], Error> {
    let values: [f32; TENSOR_LEN] = output
        .try_into()
        .map_err(|_| Error::InvalidEmbedding("tensor shape"))?;
    if values.iter().any(|value| !value.is_finite())
        || values
            .iter()
            .zip(expected(input))
            .any(|(actual, expected)| (actual - expected).abs() > TOLERANCE)
    {
        return Err(Error::InvalidEmbedding("tensor values"));
    }
    Ok(values)
}

pub(crate) fn encode_request(id: u64, input: &[f32; TENSOR_LEN]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + 8 + TENSOR_BYTES);
    bytes.extend_from_slice(REQUEST_MAGIC);
    bytes.extend_from_slice(&id.to_le_bytes());
    for value in input {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

pub(crate) fn decode_request(bytes: &[u8]) -> Result<(u64, [f32; TENSOR_LEN]), Error> {
    if bytes.len() != 4 + 8 + TENSOR_BYTES || bytes.get(..4) != Some(REQUEST_MAGIC.as_slice()) {
        return Err(Error::InvalidRequest("tensor request frame"));
    }
    let id = u64::from_le_bytes(
        bytes[4..12]
            .try_into()
            .map_err(|_| Error::InvalidRequest("id"))?,
    );
    if id == 0 {
        return Err(Error::InvalidRequest("id"));
    }
    let mut values = [0.0f32; TENSOR_LEN];
    for (value, chunk) in values.iter_mut().zip(bytes[12..].as_chunks::<4>().0) {
        *value = f32::from_le_bytes(*chunk);
    }
    Ok((id, validate_input(&values)?))
}

pub(crate) fn encode_response(id: u64, output: &[f32; TENSOR_LEN]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + 8 + 1 + 1 + 2 + 6 + TENSOR_BYTES);
    bytes.extend_from_slice(RESPONSE_MAGIC);
    bytes.extend_from_slice(&id.to_le_bytes());
    bytes.extend_from_slice(&[FLOAT_TYPE, 2, 1, 4]);
    bytes.extend_from_slice(RESPONSE_NAME);
    for value in output {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

pub(crate) fn decode_response(
    bytes: &[u8],
    id: u64,
    input: &[f32; TENSOR_LEN],
) -> Result<[f32; TENSOR_LEN], Error> {
    if bytes.len() != 4 + 8 + 4 + 6 + TENSOR_BYTES
        || bytes.get(..4) != Some(RESPONSE_MAGIC.as_slice())
        || bytes.get(4..12) != Some(id.to_le_bytes().as_slice())
    {
        return Err(Error::IncompatibleModel);
    }
    if bytes.get(12..16) != Some(&[FLOAT_TYPE, 2, 1, 4])
        || bytes.get(16..22) != Some(RESPONSE_NAME.as_slice())
    {
        return Err(Error::InvalidEmbedding("tensor metadata"));
    }
    let mut output = [0.0f32; TENSOR_LEN];
    for (value, chunk) in output.iter_mut().zip(bytes[22..].as_chunks::<4>().0) {
        *value = f32::from_le_bytes(*chunk);
    }
    validate_output(input, &output)
}

fn valid_outlet(outlet: &ort::value::Outlet, name: &str) -> bool {
    outlet.name() == name
        && matches!(
            outlet.dtype(),
            ValueType::Tensor { ty: TensorElementType::Float32, shape, .. }
                if shape.len() == 2 && shape[0] == 1 && shape[1] == 4
        )
}

/// Called only after the verified loader and embedded graph gate in the worker.
pub(crate) fn execute(
    model: &ValidatedSyntheticModel,
    input: &[f32; TENSOR_LEN],
) -> Result<[f32; TENSOR_LEN], Error> {
    bounded_tensor()?;
    let environment = ort::init_from(crate::native_loader::pinned_runtime_path()?)
        .map_err(|_| Error::ArtifactRejected)?
        .with_telemetry(false)
        .with_execution_providers([CPU::default().build()])
        .build()
        .map_err(|_| Error::WorkerFailed)?;
    let mut builder = Session::builder(&environment)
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
        .map_err(|_| Error::WorkerFailed)?;
    let mut session = builder
        .commit_from_memory(model.bytes())
        .map_err(|_| Error::WorkerFailed)?;
    if session.inputs().len() != 1
        || session.outputs().len() != 1
        || !valid_outlet(&session.inputs()[0], "input")
        || !valid_outlet(&session.outputs()[0], "output")
    {
        return Err(Error::IncompatibleModel);
    }
    let mut input_data = Vec::new();
    input_data
        .try_reserve_exact(TENSOR_LEN)
        .map_err(|_| Error::ResourceExhausted)?;
    input_data.extend_from_slice(input);
    let tensor =
        Tensor::from_array(([1usize, TENSOR_LEN], input_data)).map_err(|_| Error::WorkerFailed)?;
    let outputs = session
        .run(ort::inputs!["input" => &tensor])
        .map_err(|_| Error::WorkerFailed)?;
    if outputs.len() != 1 {
        return Err(Error::InvalidEmbedding("output count"));
    }
    let (shape, values) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|_| Error::InvalidEmbedding("output type"))?;
    if shape.len() != 2 || shape[0] != 1 || shape[1] != 4 || values.len() != TENSOR_LEN {
        return Err(Error::InvalidEmbedding("output shape"));
    }
    validate_output(input, values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_parent_output_contract() {
        assert_eq!(validate_input(&[1., 2., 3., 4.]).unwrap(), [1., 2., 3., 4.]);
        assert!(validate_input(&[1., 2., 3.]).is_err());
        assert!(validate_input(&[f32::NAN, 0., 0., 0.]).is_err());
        assert!(decode_request(&[0; 28]).is_err());
        let input = [1., 2., 3., 4.];
        let request = encode_request(7, &input);
        assert_eq!(decode_request(&request).unwrap(), (7, input));
        let good = encode_response(7, &[2., 4., 6., 8.]);
        assert_eq!(decode_response(&good, 7, &input).unwrap(), [2., 4., 6., 8.]);
        assert!(decode_response(&good, 8, &input).is_err());
        for index in [12, 13, 14, 15, 16] {
            let mut forged = good.clone();
            forged[index] ^= 1;
            assert!(decode_response(&forged, 7, &input).is_err());
        }
        let mut forged = good;
        forged[22..26].copy_from_slice(&f32::INFINITY.to_le_bytes());
        assert!(decode_response(&forged, 7, &input).is_err());
    }
}
