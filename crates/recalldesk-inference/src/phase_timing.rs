//! Test-hook-only, content-free phase timing diagnostics.
//!
//! Durations are diagnostic claims from an untrusted worker. They are never
//! consulted by trust, timeout, cleanup, or resource-admission decisions.
//! `TensorInference` measures the complete `Session::run` call; individual
//! operator/kernel compute time is not observable through the current ORT API.

use std::time::Instant;

const MAGIC: &[u8; 4] = b"RDT1";
const VERSION: u16 = 1;
const HEADER: usize = 4 + 2 + 2 + 8;
const RECORD: usize = 2 + 8;
pub const MAX_RECORDS: usize = 16;
pub const MAX_ENCODED_BYTES: usize = HEADER + MAX_RECORDS * RECORD;
pub const MAX_PROFILE_RECORDS: usize = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum Phase {
    WorkerRequestDecode = 1,
    RuntimeInitialize = 2,
    ModelRead = 3,
    ModelVerify = 4,
    OrtEnvironment = 5,
    SessionCreate = 6,
    TensorCreate = 7,
    TensorInference = 8,
    PoolNormalize = 9,
    ResponseSerialize = 10,
    ParentResourceAdmission = 11,
    ParentModelVerification = 12,
    ParentStaging = 13,
    ParentAclSetup = 14,
    ParentWorkerLaunch = 15,
    ParentIpc = 16,
    ParentCleanup = 17,
    AdapterTokenizer = 18,
    AdapterTensorAdmission = 19,
    ParentRuntimePreparation = 20,
    ParentRequestEncode = 21,
    ParentQueueDelay = 22,
    ParentIpcWrite = 23,
    ParentIpcRead = 24,
    ParentResponseValidation = 25,
    ModuleAudit = 26,
    ModuleEnumeration = 27,
    ModuleIdentity = 28,
    ModuleHash = 29,
    ModuleAuthenticode = 30,
}

impl TryFrom<u16> for Phase {
    type Error = TimingError;
    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::WorkerRequestDecode),
            2 => Ok(Self::RuntimeInitialize),
            3 => Ok(Self::ModelRead),
            4 => Ok(Self::ModelVerify),
            5 => Ok(Self::OrtEnvironment),
            6 => Ok(Self::SessionCreate),
            7 => Ok(Self::TensorCreate),
            8 => Ok(Self::TensorInference),
            9 => Ok(Self::PoolNormalize),
            10 => Ok(Self::ResponseSerialize),
            11 => Ok(Self::ParentResourceAdmission),
            12 => Ok(Self::ParentModelVerification),
            13 => Ok(Self::ParentStaging),
            14 => Ok(Self::ParentAclSetup),
            15 => Ok(Self::ParentWorkerLaunch),
            16 => Ok(Self::ParentIpc),
            17 => Ok(Self::ParentCleanup),
            18 => Ok(Self::AdapterTokenizer),
            19 => Ok(Self::AdapterTensorAdmission),
            20 => Ok(Self::ParentRuntimePreparation),
            21 => Ok(Self::ParentRequestEncode),
            22 => Ok(Self::ParentQueueDelay),
            23 => Ok(Self::ParentIpcWrite),
            24 => Ok(Self::ParentIpcRead),
            25 => Ok(Self::ParentResponseValidation),
            26 => Ok(Self::ModuleAudit),
            27 => Ok(Self::ModuleEnumeration),
            28 => Ok(Self::ModuleIdentity),
            29 => Ok(Self::ModuleHash),
            30 => Ok(Self::ModuleAuthenticode),
            _ => Err(TimingError::InvalidPhase),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record {
    pub phase: Phase,
    pub elapsed_ns: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimingRecordSet {
    pub request_id: u64,
    pub records: Vec<Record>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimingProfile {
    pub request_id: u64,
    pub parent: Vec<Record>,
    pub adapter: Vec<Record>,
    pub worker: Vec<Record>,
}

/// One reusable request. Parent read includes worker execution and module audit;
/// module audit includes its enumeration, identity, hash and signature subspans.
/// Clocks in different processes are never compared or subtracted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReusableTimingProfile {
    pub request_id: u64,
    pub parent: Vec<Record>,
    pub worker: Vec<Record>,
}

impl ReusableTimingProfile {
    pub fn validate(&self, expected_request_id: u64) -> Result<(), TimingError> {
        if self.request_id == 0 || self.request_id != expected_request_id {
            return Err(TimingError::InvalidRequest);
        }
        if self.parent.len() != 4 || self.worker.len() != 10 {
            return Err(TimingError::InvalidFrame);
        }
        let parent = [22, 23, 24, 25];
        let worker = [1, 7, 8, 9, 10, 26, 27, 28, 29, 30];
        for (records, allowed) in [
            (&self.parent, parent.as_slice()),
            (&self.worker, worker.as_slice()),
        ] {
            let mut seen = 0u32;
            for record in records {
                if record.elapsed_ns == 0 {
                    return Err(TimingError::InvalidDuration);
                }
                let phase = record.phase as u16;
                if !allowed.contains(&phase) {
                    return Err(TimingError::InvalidPhase);
                }
                let bit = 1u32 << phase;
                if seen & bit != 0 {
                    return Err(TimingError::DuplicatePhase);
                }
                seen |= bit;
            }
        }
        Ok(())
    }
}

impl TimingProfile {
    /// Parent IPC encloses worker-side execution and therefore overlaps it.
    /// Parent cleanup encloses worker shutdown, ACL revocation and staging
    /// removal. Adapter tokenization and tensor admission precede parent IPC.
    pub fn validate(&self, expected_request_id: u64) -> Result<(), TimingError> {
        if self.request_id == 0 || self.request_id != expected_request_id {
            return Err(TimingError::InvalidRequest);
        }
        let count = self
            .parent
            .len()
            .checked_add(self.adapter.len())
            .and_then(|count| count.checked_add(self.worker.len()))
            .ok_or(TimingError::TooManyRecords)?;
        if count > MAX_PROFILE_RECORDS {
            return Err(TimingError::TooManyRecords);
        }
        if self.parent.len() != 9
            || self.worker.len() != 10
            || !(self.adapter.is_empty() || self.adapter.len() == 2)
        {
            return Err(TimingError::InvalidFrame);
        }
        let parent_phases = [11, 12, 13, 14, 15, 16, 17, 20, 21];
        for (records, expected) in [
            (&self.parent, parent_phases.as_slice()),
            (&self.adapter, &[18, 19][..]),
            (&self.worker, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10][..]),
        ] {
            let mut seen = 0u32;
            for record in records {
                if record.elapsed_ns == 0 {
                    return Err(TimingError::InvalidDuration);
                }
                if !expected.contains(&(record.phase as u16)) {
                    return Err(TimingError::InvalidPhase);
                }
                let bit = 1u32 << (record.phase as u16);
                if seen & bit != 0 {
                    return Err(TimingError::DuplicatePhase);
                }
                seen |= bit;
            }
        }
        Ok(())
    }
}

pub fn append_trailer(
    response: &mut Vec<u8>,
    records: &TimingRecordSet,
) -> Result<(), TimingError> {
    let timing = records.encode()?;
    response.extend_from_slice(&timing);
    response.extend_from_slice(b"RDPH");
    response.extend_from_slice(
        &(u32::try_from(timing.len()).map_err(|_| TimingError::TooManyRecords)?).to_le_bytes(),
    );
    Ok(())
}

pub fn split_trailer(
    bytes: &[u8],
    expected_request_id: u64,
) -> Result<(&[u8], TimingRecordSet), TimingError> {
    let trailer_at = bytes
        .len()
        .checked_sub(8)
        .ok_or(TimingError::InvalidFrame)?;
    if bytes.get(trailer_at..trailer_at + 4) != Some(b"RDPH") {
        return Err(TimingError::InvalidFrame);
    }
    let len = u32::from_le_bytes(
        bytes[trailer_at + 4..]
            .try_into()
            .map_err(|_| TimingError::InvalidFrame)?,
    ) as usize;
    if len > MAX_ENCODED_BYTES {
        return Err(TimingError::TooManyRecords);
    }
    let timing_at = trailer_at
        .checked_sub(len)
        .ok_or(TimingError::InvalidFrame)?;
    let timing = TimingRecordSet::decode(&bytes[timing_at..trailer_at], expected_request_id)?;
    Ok((&bytes[..timing_at], timing))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimingError {
    InvalidFrame,
    InvalidRequest,
    InvalidPhase,
    DuplicatePhase,
    InvalidDuration,
    TooManyRecords,
}

pub struct Timer(Instant);
impl Timer {
    pub fn start() -> Self {
        Self(Instant::now())
    }
    pub fn finish(self, phase: Phase) -> Record {
        Record {
            phase,
            elapsed_ns: (self.0.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64).max(1),
        }
    }
}

impl TimingRecordSet {
    pub fn validate(&self, expected_request_id: u64) -> Result<(), TimingError> {
        if self.request_id == 0 || self.request_id != expected_request_id {
            return Err(TimingError::InvalidRequest);
        }
        if self.records.len() > MAX_RECORDS {
            return Err(TimingError::TooManyRecords);
        }
        let mut seen = 0u32;
        for record in &self.records {
            if record.elapsed_ns == 0 {
                return Err(TimingError::InvalidDuration);
            }
            let bit = 1u32 << (record.phase as u16);
            if seen & bit != 0 {
                return Err(TimingError::DuplicatePhase);
            }
            seen |= bit;
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, TimingError> {
        self.validate(self.request_id)?;
        let count = u16::try_from(self.records.len()).map_err(|_| TimingError::TooManyRecords)?;
        let mut bytes = Vec::with_capacity(HEADER + self.records.len() * RECORD);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes.extend_from_slice(&self.request_id.to_le_bytes());
        for record in &self.records {
            bytes.extend_from_slice(&(record.phase as u16).to_le_bytes());
            bytes.extend_from_slice(&record.elapsed_ns.to_le_bytes());
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8], expected_request_id: u64) -> Result<Self, TimingError> {
        if bytes.len() < HEADER
            || bytes.len() > MAX_ENCODED_BYTES
            || bytes.get(..4) != Some(MAGIC.as_slice())
            || u16::from_le_bytes(
                bytes[4..6]
                    .try_into()
                    .map_err(|_| TimingError::InvalidFrame)?,
            ) != VERSION
        {
            return Err(TimingError::InvalidFrame);
        }
        let count = u16::from_le_bytes(
            bytes[6..8]
                .try_into()
                .map_err(|_| TimingError::InvalidFrame)?,
        ) as usize;
        if count > MAX_RECORDS || bytes.len() != HEADER + count * RECORD {
            return Err(TimingError::InvalidFrame);
        }
        let request_id = u64::from_le_bytes(
            bytes[8..16]
                .try_into()
                .map_err(|_| TimingError::InvalidFrame)?,
        );
        let mut records = Vec::with_capacity(count);
        for chunk in bytes[HEADER..].as_chunks::<RECORD>().0 {
            records.push(Record {
                phase: Phase::try_from(u16::from_le_bytes(
                    chunk[..2]
                        .try_into()
                        .map_err(|_| TimingError::InvalidFrame)?,
                ))?,
                elapsed_ns: u64::from_le_bytes(
                    chunk[2..]
                        .try_into()
                        .map_err(|_| TimingError::InvalidFrame)?,
                ),
            });
        }
        let result = Self {
            request_id,
            records,
        };
        result.validate(expected_request_id)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timing_frame_is_bounded_validated_and_request_bound() {
        let set = TimingRecordSet {
            request_id: 7,
            records: vec![Record {
                phase: Phase::SessionCreate,
                elapsed_ns: 10,
            }],
        };
        assert_eq!(
            TimingRecordSet::decode(&set.encode().unwrap(), 7).unwrap(),
            set
        );
        assert_eq!(
            TimingRecordSet::decode(&set.encode().unwrap(), 8),
            Err(TimingError::InvalidRequest)
        );
        let mut bad = set.encode().unwrap();
        bad[16..18].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            TimingRecordSet::decode(&bad, 7),
            Err(TimingError::InvalidPhase)
        );
        let mut bad = set.encode().unwrap();
        bad[18..26].fill(0);
        assert_eq!(
            TimingRecordSet::decode(&bad, 7),
            Err(TimingError::InvalidDuration)
        );
        let duplicated = TimingRecordSet {
            request_id: 7,
            records: vec![
                Record {
                    phase: Phase::SessionCreate,
                    elapsed_ns: 1,
                },
                Record {
                    phase: Phase::SessionCreate,
                    elapsed_ns: 2,
                },
            ],
        };
        assert_eq!(duplicated.encode(), Err(TimingError::DuplicatePhase));
        let mut bad = set.encode().unwrap();
        bad.push(0);
        assert_eq!(
            TimingRecordSet::decode(&bad, 7),
            Err(TimingError::InvalidFrame)
        );
        let mut response = b"payload".to_vec();
        append_trailer(&mut response, &set).unwrap();
        assert_eq!(
            split_trailer(&response, 7).unwrap(),
            (&b"payload"[..], set.clone())
        );
        assert_eq!(
            split_trailer(&response, 8),
            Err(TimingError::InvalidRequest)
        );
        assert_eq!(
            split_trailer(&response[..response.len() - 1], 7),
            Err(TimingError::InvalidFrame)
        );
        let mut malformed = response.clone();
        let marker = malformed.len() - 8;
        malformed[marker] ^= 0xff;
        assert_eq!(split_trailer(&malformed, 7), Err(TimingError::InvalidFrame));
        let mut oversized = b"payloadRDPH".to_vec();
        oversized.extend_from_slice(&((MAX_ENCODED_BYTES as u32) + 1).to_le_bytes());
        assert_eq!(
            split_trailer(&oversized, 7),
            Err(TimingError::TooManyRecords)
        );
        let mut duplicate = set.encode().unwrap();
        duplicate[6..8].copy_from_slice(&2u16.to_le_bytes());
        duplicate.extend_from_slice(&set.encode().unwrap()[HEADER..]);
        assert_eq!(
            TimingRecordSet::decode(&duplicate, 7),
            Err(TimingError::DuplicatePhase)
        );
    }
}
