//! Fixed-size semantic storage codec. Validation never changes input values.
//! Model/tokenizer compatibility and source authorization belong to the caller.

pub const DIMENSIONS: usize = 384;
pub const BYTE_LENGTH: usize = DIMENSIONS * 4;
pub const ENCODING: &str = "f32le";
pub const SCHEMA_VERSION: i64 = 1;
/// Matches `Embeddings::validate`: tolerance applies to the squared L2 norm.
pub const SQUARED_NORM_TOLERANCE: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorError {
    Dimensions,
    BlobLength,
    Encoding,
    SchemaVersion,
    NonFinite { index: usize },
    ZeroNorm,
    Normalization,
}

impl std::fmt::Display for VectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid semantic vector: {self:?}")
    }
}
impl std::error::Error for VectorError {}

/// f32 squares and their sum over 384 components fit safely in f64, including
/// squared subnormals. Fixed-order f64 accumulation matches inference validation.
pub fn validate(values: &[f32]) -> Result<(), VectorError> {
    if values.len() != DIMENSIONS {
        return Err(VectorError::Dimensions);
    }
    let mut squared_norm = 0.0_f64;
    for (index, value) in values.iter().enumerate() {
        if !value.is_finite() {
            return Err(VectorError::NonFinite { index });
        }
        let value = f64::from(*value);
        squared_norm += value * value;
    }
    if squared_norm == 0.0 {
        return Err(VectorError::ZeroNorm);
    }
    if (squared_norm - 1.0).abs() > SQUARED_NORM_TOLERANCE {
        return Err(VectorError::Normalization);
    }
    Ok(())
}

/// No heap allocation; signed zero and all accepted component bits are retained.
pub fn encode(values: &[f32]) -> Result<[u8; BYTE_LENGTH], VectorError> {
    validate(values)?;
    let mut bytes = [0; BYTE_LENGTH];
    for (value, output) in values.iter().zip(bytes.as_chunks_mut::<4>().0) {
        output.copy_from_slice(&value.to_le_bytes());
    }
    Ok(bytes)
}

/// Reject metadata before decoding. This checks representation compatibility;
/// model, tokenizer and chunker identity must also be checked by future readers.
pub fn decode(
    bytes: &[u8],
    encoding: &str,
    dimensions: i64,
    schema_version: i64,
) -> Result<[f32; DIMENSIONS], VectorError> {
    if schema_version != SCHEMA_VERSION {
        return Err(VectorError::SchemaVersion);
    }
    if encoding != ENCODING {
        return Err(VectorError::Encoding);
    }
    if dimensions != DIMENSIONS as i64 {
        return Err(VectorError::Dimensions);
    }
    if bytes.len() != BYTE_LENGTH {
        return Err(VectorError::BlobLength);
    }
    let mut values = [0.0; DIMENSIONS];
    for (value, input) in values.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *value = f32::from_le_bytes(*input);
    }
    validate(&values)?;
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn unit() -> [f32; DIMENSIONS] {
        let mut v = [0.0; DIMENSIONS];
        v[0] = 1.0;
        v
    }
    #[test]
    fn vector_codec_bits_and_endianness() {
        let mut v = unit();
        v[1] = -0.0;
        v[2] = f32::from_bits(1);
        let b = encode(&v).unwrap();
        assert_eq!(&b[..12], &[0, 0, 128, 63, 0, 0, 0, 128, 1, 0, 0, 0]);
        assert_eq!(b, encode(&v).unwrap());
        let decoded = decode(&b, ENCODING, 384, 1).unwrap();
        assert_eq!(v.map(f32::to_bits), decoded.map(f32::to_bits));
        assert_eq!(encode(&decoded).unwrap(), b);
        assert!(encode(&[1.0 / (384.0_f32).sqrt(); DIMENSIONS]).is_ok());
    }
    #[test]
    fn vector_codec_invalid_values() {
        for len in [0, 383, 385] {
            assert_eq!(encode(&vec![0.0; len]), Err(VectorError::Dimensions));
        }
        assert_eq!(encode(&[0.0; DIMENSIONS]), Err(VectorError::ZeroNorm));
        assert_eq!(encode(&[-0.0; DIMENSIONS]), Err(VectorError::ZeroNorm));
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut v = unit();
            v[9] = x;
            assert_eq!(encode(&v), Err(VectorError::NonFinite { index: 9 }));
            let mut bytes = encode(&unit()).unwrap();
            bytes[36..40].copy_from_slice(&x.to_le_bytes());
            assert_eq!(
                decode(&bytes, ENCODING, 384, 1),
                Err(VectorError::NonFinite { index: 9 })
            );
        }
        for x in [
            f32::MAX,
            -f32::MAX,
            f32::MIN_POSITIVE,
            f32::from_bits(1),
            0.5,
            2.0,
        ] {
            assert_eq!(encode(&[x; DIMENSIONS]), Err(VectorError::Normalization));
        }
    }
    #[test]
    fn vector_codec_tolerance_boundaries() {
        for boundary in [0.99_f64.sqrt(), 1.01_f64.sqrt()] {
            let bits = (boundary as f32).to_bits();
            let mut accepted = 0;
            for bits in [bits - 1, bits, bits + 1] {
                let mut v = unit();
                v[0] = f32::from_bits(bits);
                let expected = (f64::from(v[0]) * f64::from(v[0]) - 1.0).abs() <= 0.01;
                assert_eq!(validate(&v).is_ok(), expected);
                accepted += usize::from(expected);
            }
            assert!((1..=2).contains(&accepted));
        }
    }
    #[test]
    fn vector_codec_metadata_and_blobs() {
        let b = encode(&unit()).unwrap();
        for len in [0, 1535, 1537] {
            assert_eq!(
                decode(&vec![0; len], ENCODING, 384, 1),
                Err(VectorError::BlobLength)
            );
        }
        assert_eq!(decode(&b, "f32be", 384, 1), Err(VectorError::Encoding));
        for dimensions in [-1, 0, 383, 385] {
            assert_eq!(
                decode(&b, ENCODING, dimensions, 1),
                Err(VectorError::Dimensions)
            );
        }
        assert_eq!(
            decode(&b, ENCODING, 384, 2),
            Err(VectorError::SchemaVersion)
        );
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE corrupt_fixture(vector BLOB); INSERT INTO corrupt_fixture VALUES(zeroblob(1536)),(x'01');").unwrap();
        let mut stmt = c.prepare("SELECT vector FROM corrupt_fixture").unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)).unwrap();
        let errors: Vec<_> = rows
            .map(|r| decode(&r.unwrap(), ENCODING, 384, 1).unwrap_err())
            .collect();
        assert_eq!(errors, vec![VectorError::ZeroNorm, VectorError::BlobLength]);
    }
}
