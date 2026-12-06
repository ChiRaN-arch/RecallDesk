//! Bounded wire-format reader shared by ONNX graph preflight validators.
use crate::Error;

#[derive(Clone, Copy)]
pub(crate) enum Value<'a> {
    Varint(u64),
    Fixed32,
    Fixed64,
    Bytes(&'a [u8]),
}

#[derive(Clone, Copy)]
pub(crate) struct Field<'a> {
    pub(crate) number: u32,
    pub(crate) value: Value<'a>,
}

pub(crate) struct Proto<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Proto<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn varint(&mut self) -> Result<u64, Error> {
        let mut result = 0u64;
        for index in 0..10 {
            let byte = *self.bytes.get(self.offset).ok_or(Error::ArtifactRejected)?;
            self.offset = self.offset.checked_add(1).ok_or(Error::ArtifactRejected)?;
            if index == 9 && byte > 1 {
                return Err(Error::ArtifactRejected);
            }
            result |= u64::from(byte & 0x7f) << (index * 7);
            if byte & 0x80 == 0 {
                return Ok(result);
            }
        }
        Err(Error::ArtifactRejected)
    }

    pub(crate) fn next(&mut self) -> Result<Option<Field<'a>>, Error> {
        if self.offset == self.bytes.len() {
            return Ok(None);
        }
        let key = self.varint()?;
        let number = u32::try_from(key >> 3).map_err(|_| Error::ArtifactRejected)?;
        if number == 0 || number > 536_870_911 {
            return Err(Error::ArtifactRejected);
        }
        let value = match key & 7 {
            0 => Value::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Value::Fixed64
            }
            2 => {
                let length =
                    usize::try_from(self.varint()?).map_err(|_| Error::ArtifactRejected)?;
                Value::Bytes(self.take(length)?)
            }
            5 => {
                self.take(4)?;
                Value::Fixed32
            }
            _ => return Err(Error::ArtifactRejected),
        };
        Ok(Some(Field { number, value }))
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or(Error::ArtifactRejected)?;
        let data = self
            .bytes
            .get(self.offset..end)
            .ok_or(Error::ArtifactRejected)?;
        self.offset = end;
        Ok(data)
    }
}
