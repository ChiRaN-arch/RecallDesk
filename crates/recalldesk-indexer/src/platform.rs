use std::{ffi::OsStr, fs::Metadata};

#[cfg(windows)]
pub fn is_reparse(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
pub fn is_reparse(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
pub fn offline(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & (0x1000 | 0x40000 | 0x400000) != 0
}
#[cfg(not(windows))]
pub fn offline(_: &Metadata) -> bool {
    false
}

pub fn hidden(name: &OsStr, metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = name;
        metadata.file_attributes() & 0x2 != 0
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = metadata;
        name.as_bytes().starts_with(b".")
    }
}

pub fn component_eq(a: &OsStr, b: &OsStr) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        fn fold_ascii(unit: u16) -> u16 {
            if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                unit + u16::from(b'a' - b'A')
            } else {
                unit
            }
        }
        a.encode_wide()
            .map(fold_ascii)
            .eq(b.encode_wide().map(fold_ascii))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};

    #[test]
    fn comparison_preserves_unpaired_surrogates() {
        let a = OsString::from_wide(&[b'A' as u16, 0xd800]);
        let b = OsString::from_wide(&[b'a' as u16, 0xd801]);
        let same = OsString::from_wide(&[b'a' as u16, 0xd800]);
        assert!(!component_eq(&a, &b));
        assert!(component_eq(&a, &same));
    }
}
