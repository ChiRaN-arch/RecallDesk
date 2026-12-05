use crate::{ExtractionRequest, ExtractionResult};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const PROTOCOL_VERSION: u32 = 5;
pub const FRAME_HEADER_BYTES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcEnvelope {
    pub protocol_version: u32,
    pub request: Option<ExtractionRequest>,
    pub result: Option<ExtractionResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcMessage {
    Request(ExtractionRequest),
    Result(ExtractionResult),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcError {
    CleanupUnconfirmed,
    InvalidProtocolVersion,
    OversizedMessage,
    MalformedMessage,
    UnexpectedMessage,
    Io,
}

// Borrow payloads: serialization never clones document bytes or result strings.
#[derive(Serialize)]
struct BorrowedEnvelope<'a> {
    protocol_version: u32,
    request: Option<&'a ExtractionRequest>,
    result: Option<&'a ExtractionResult>,
}

struct LimitedWriter {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}
impl Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            self.exceeded = true;
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let needed = self.bytes.len() + bytes.len();
        if needed > self.bytes.capacity() {
            let capacity = needed
                .max(self.bytes.capacity().saturating_mul(2))
                .min(self.limit);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::OutOfMemory))?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn encode_message(message: &IpcMessage, max_message_bytes: u32) -> Result<Vec<u8>, IpcError> {
    match message {
        IpcMessage::Request(request) => encode_request(request, max_message_bytes),
        IpcMessage::Result(result) => encode_result(result, max_message_bytes),
    }
}
pub(crate) fn encode_request(request: &ExtractionRequest, max: u32) -> Result<Vec<u8>, IpcError> {
    encode_envelope(
        BorrowedEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: Some(request),
            result: None,
        },
        max,
    )
}
pub(crate) fn encode_result(result: &ExtractionResult, max: u32) -> Result<Vec<u8>, IpcError> {
    encode_envelope(
        BorrowedEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: None,
            result: Some(result),
        },
        max,
    )
}
fn encode_envelope(envelope: BorrowedEnvelope<'_>, max: u32) -> Result<Vec<u8>, IpcError> {
    let mut writer = LimitedWriter {
        bytes: vec![0; FRAME_HEADER_BYTES],
        limit: max as usize + FRAME_HEADER_BYTES,
        exceeded: false,
    };
    if serde_json::to_writer(&mut writer, &envelope).is_err() {
        return Err(if writer.exceeded {
            IpcError::OversizedMessage
        } else {
            IpcError::MalformedMessage
        });
    }
    let len = (writer.bytes.len() - FRAME_HEADER_BYTES) as u32;
    writer.bytes[..4].copy_from_slice(&len.to_le_bytes());
    writer.bytes[4..8].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    Ok(writer.bytes)
}

pub fn decode_message(frame: &[u8], max_message_bytes: u32) -> Result<IpcMessage, IpcError> {
    if frame.len() < FRAME_HEADER_BYTES {
        return Err(IpcError::MalformedMessage);
    }
    let payload_len = u32::from_le_bytes(
        frame[0..4]
            .try_into()
            .map_err(|_| IpcError::MalformedMessage)?,
    ) as usize;
    let protocol = u32::from_le_bytes(
        frame[4..8]
            .try_into()
            .map_err(|_| IpcError::MalformedMessage)?,
    );
    if protocol != PROTOCOL_VERSION {
        return Err(IpcError::InvalidProtocolVersion);
    }
    if payload_len > max_message_bytes as usize {
        return Err(IpcError::OversizedMessage);
    }
    if frame.len() != FRAME_HEADER_BYTES.saturating_add(payload_len) {
        return Err(IpcError::MalformedMessage);
    }
    let envelope: IpcEnvelope = serde_json::from_slice(&frame[FRAME_HEADER_BYTES..])
        .map_err(|_| IpcError::MalformedMessage)?;
    if envelope.protocol_version != PROTOCOL_VERSION {
        return Err(IpcError::InvalidProtocolVersion);
    }
    match (envelope.request, envelope.result) {
        (Some(request), None) => Ok(IpcMessage::Request(request)),
        (None, Some(result)) => Ok(IpcMessage::Result(result)),
        _ => Err(IpcError::UnexpectedMessage),
    }
}

pub fn read_frame<R: Read>(reader: &mut R, max_message_bytes: u32) -> Result<Vec<u8>, IpcError> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    reader.read_exact(&mut header).map_err(|_| IpcError::Io)?;
    let payload_len = u32::from_le_bytes(
        header[0..4]
            .try_into()
            .map_err(|_| IpcError::MalformedMessage)?,
    ) as usize;
    let protocol = u32::from_le_bytes(
        header[4..8]
            .try_into()
            .map_err(|_| IpcError::MalformedMessage)?,
    );
    if protocol != PROTOCOL_VERSION {
        return Err(IpcError::InvalidProtocolVersion);
    }
    if payload_len > max_message_bytes as usize {
        return Err(IpcError::OversizedMessage);
    }
    let mut frame = Vec::with_capacity(FRAME_HEADER_BYTES.saturating_add(payload_len));
    frame.extend_from_slice(&header);
    frame.resize(FRAME_HEADER_BYTES.saturating_add(payload_len), 0);
    reader
        .read_exact(&mut frame[FRAME_HEADER_BYTES..])
        .map_err(|_| IpcError::Io)?;
    Ok(frame)
}

pub fn write_frame<W: Write>(
    writer: &mut W,
    frame: &[u8],
    max_message_bytes: u32,
) -> Result<(), IpcError> {
    if frame.len() < FRAME_HEADER_BYTES
        || frame.len().saturating_sub(FRAME_HEADER_BYTES) > max_message_bytes as usize
    {
        return Err(IpcError::OversizedMessage);
    }
    writer.write_all(frame).map_err(|_| IpcError::Io)?;
    writer.flush().map_err(|_| IpcError::Io)
}
