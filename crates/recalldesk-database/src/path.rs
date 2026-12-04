use crate::{Error, Result};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Version 1 followed by a platform tag and native bytes (UTF-16LE on Windows).
pub fn encode_native_path(path: &Path) -> Vec<u8> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let mut out = vec![1, b'W'];
        for u in path.as_os_str().encode_wide() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut out = vec![1, b'U'];
        out.extend_from_slice(path.as_os_str().as_bytes());
        out
    }
}

pub fn decode_native_path(data: &[u8]) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        if data.len() < 2 || data[..2] != [1, b'W'] || !(data.len() - 2).is_multiple_of(2) {
            return Err(Error::InvalidPathEncoding);
        }
        let words: Vec<u16> = data[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes(*p))
            .collect();
        Ok(PathBuf::from(OsString::from_wide(&words)))
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        if data.len() < 2 || data[..2] != [1, b'U'] {
            return Err(Error::InvalidPathEncoding);
        }
        Ok(PathBuf::from(OsString::from_vec(data[2..].to_vec())))
    }
}
