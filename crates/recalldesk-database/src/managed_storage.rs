use crate::{Error, Result};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ManagedStorageReport {
    pub directory: PathBuf,
    pub created: bool,
    pub marker_verified: bool,
    pub acl_verified: bool,
}

pub struct ManagedStorage;

impl ManagedStorage {
    pub fn default_directory() -> Result<PathBuf> {
        #[cfg(windows)]
        let base = std::env::var_os("LOCALAPPDATA")
            .ok_or(Error::InvalidInput("LOCALAPPDATA is unavailable"))?;
        #[cfg(unix)]
        let base = std::env::var_os("XDG_DATA_HOME")
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
            .ok_or(Error::InvalidInput("user data directory is unavailable"))?;
        let base = PathBuf::from(base);
        if !base.is_absolute() {
            return Err(Error::InvalidInput("user data directory must be absolute"));
        }
        Ok(base.join("RecallDesk"))
    }

    pub fn provision(directory: &Path) -> Result<ManagedStorageReport> {
        if !directory.is_absolute()
            || directory
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(Error::InvalidInput(
                "managed storage directory must be absolute",
            ));
        }
        let marker = directory.join(".recalldesk-managed-v1");
        if directory.exists() {
            validate_existing_directory(directory)?;
            let marker = std::fs::read(marker)
                .map_err(|_| Error::Security("managed storage marker is missing"))?;
            if marker.as_slice() != b"RecallDesk managed storage v1\n" {
                return Err(Error::Security(
                    "managed storage marker is invalid or unrecognized",
                ));
            }
            #[cfg(windows)]
            verify_windows_acl(directory)?;
            #[cfg(unix)]
            verify_unix_mode(directory)?;
            return Ok(ManagedStorageReport {
                directory: directory.to_path_buf(),
                created: false,
                marker_verified: true,
                acl_verified: true,
            });
        }

        let parent = directory
            .parent()
            .ok_or(Error::InvalidInput("managed storage needs a parent"))?;
        validate_existing_directory(parent)?;

        #[cfg(windows)]
        {
            windows_create_private_directory(directory)?;
            write_marker(directory, &marker)?;
            verify_windows_acl(directory)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(0o700);
            builder.recursive(false);
            builder.create(directory)?;
            write_marker(directory, &marker)?;
            verify_unix_mode(directory)?;
        }

        Ok(ManagedStorageReport {
            directory: directory.to_path_buf(),
            created: true,
            marker_verified: true,
            acl_verified: true,
        })
    }

    pub fn verify(directory: &Path) -> Result<()> {
        validate_existing_directory(directory)?;
        let marker = std::fs::read(directory.join(".recalldesk-managed-v1"))
            .map_err(|_| Error::Security("managed storage marker is missing"))?;
        if marker.as_slice() != b"RecallDesk managed storage v1\n" {
            return Err(Error::Security("managed storage marker is invalid"));
        }
        #[cfg(windows)]
        verify_windows_acl(directory)?;
        #[cfg(unix)]
        verify_unix_mode(directory)?;
        Ok(())
    }
}

fn write_marker(directory: &Path, marker: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(marker)?;
    use std::io::Write;
    let mut file = file;
    file.write_all(b"RecallDesk managed storage v1\n")
        .map_err(Error::Io)?;
    file.sync_all().map_err(Error::Io)?;
    drop(file);
    validate_existing_directory(directory)?;
    Ok(())
}

fn validate_existing_directory(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_)) {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&current)?;
        let linked = metadata.file_type().is_symlink();
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            linked || metadata.file_attributes() & 0x400 != 0
        };
        if linked || !metadata.is_dir() {
            return Err(Error::Security(
                "directory chain contains a link, reparse point, or non-directory",
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn verify_unix_mode(directory: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(directory)?;
    let mode = metadata.mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(Error::Security(
            "managed directory grants access outside the owner",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn windows_create_private_directory(directory: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        Storage::FileSystem::CreateDirectoryW,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    unsafe {
        let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(Error::Security("could not open process token"));
        }
        let mut length = 0u32;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
        if length == 0 {
            let _ = windows_sys::Win32::Foundation::CloseHandle(token);
            return Err(Error::Security("could not size process token"));
        }
        let mut buffer = vec![0u8; length as usize];
        if GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        ) == 0
        {
            let _ = windows_sys::Win32::Foundation::CloseHandle(token);
            return Err(Error::Security("could not read process token"));
        }
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let mut sid_string = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0 {
            let _ = windows_sys::Win32::Foundation::CloseHandle(token);
            return Err(Error::Security("could not convert process SID"));
        }
        let sid = wide_string_to_rust(sid_string);
        LocalFree(sid_string.cast());
        let _ = windows_sys::Win32::Foundation::CloseHandle(token);

        let sddl = format!("O:{sid}G:{sid}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{sid})");
        let mut sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut security_descriptor = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_mut_ptr(),
            1,
            &mut security_descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(Error::Security(
                "could not construct private security descriptor",
            ));
        }
        let attributes = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                as u32,
            lpSecurityDescriptor: security_descriptor,
            bInheritHandle: 0,
        };
        let mut path: Vec<u16> = directory
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let created = CreateDirectoryW(path.as_mut_ptr(), &attributes);
        LocalFree(security_descriptor.cast());
        if created == 0 {
            return Err(Error::Io(std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn wide_string_to_rust(ptr: *mut u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(windows)]
fn verify_windows_acl(directory: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::ACCESS_ALLOWED_ACE;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::Authorization::GetNamedSecurityInfoW;
    use windows_sys::Win32::Security::{
        ACL_SIZE_INFORMATION, AclSizeInformation, EqualSid, GetAce, GetAclInformation,
        GetSecurityDescriptorOwner,
    };
    use windows_sys::Win32::Security::{CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        SE_DACL_PRESENT, SE_DACL_PROTECTED,
    };

    unsafe {
        fn process_sid() -> Result<(String, *mut std::ffi::c_void)> {
            use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
            use windows_sys::Win32::Security::{
                GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
            };
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

            unsafe {
                let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(Error::Security("could not open process token"));
                }
                let mut length = 0u32;
                let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
                if length == 0 {
                    let _ = windows_sys::Win32::Foundation::CloseHandle(token);
                    return Err(Error::Security("could not size process token"));
                }
                let mut buffer = vec![0u8; length as usize];
                if GetTokenInformation(
                    token,
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    length,
                    &mut length,
                ) == 0
                {
                    let _ = windows_sys::Win32::Foundation::CloseHandle(token);
                    return Err(Error::Security("could not read process token"));
                }
                let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
                let mut sid_string = std::ptr::null_mut();
                if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0
                    || sid_string.is_null()
                {
                    let _ = windows_sys::Win32::Foundation::CloseHandle(token);
                    return Err(Error::Security("could not convert process SID"));
                }
                let mut sid_len = 0usize;
                while *sid_string.add(sid_len) != 0 {
                    sid_len += 1;
                }
                let value =
                    String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, sid_len));
                let _ = windows_sys::Win32::Foundation::LocalFree(sid_string.cast());
                let _ = windows_sys::Win32::Foundation::CloseHandle(token);
                Ok((value, std::ptr::null_mut()))
            }
        }

        let mut path: Vec<u16> = directory
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut owner = std::ptr::null_mut();
        let mut group = std::ptr::null_mut();
        let mut dacl = std::ptr::null_mut();
        let mut sacl = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let result = GetNamedSecurityInfoW(
            path.as_mut_ptr(),
            1,
            DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION
                | OWNER_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut dacl,
            &mut sacl,
            &mut descriptor,
        );
        if result != 0 {
            return Err(Error::Security("could not read managed directory ACL"));
        }
        let mut control = 0u16;
        let mut revision = 0u32;
        let ok = windows_sys::Win32::Security::GetSecurityDescriptorControl(
            descriptor,
            &mut control,
            &mut revision,
        );
        if ok == 0
            || control & SE_DACL_PRESENT == 0
            || control & SE_DACL_PROTECTED == 0
            || dacl.is_null()
        {
            if !descriptor.is_null() {
                let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            }
            return Err(Error::Security(
                "managed directory does not have a protected DACL",
            ));
        }

        let (current_sid_text, _) = process_sid().inspect_err(|_| {
            if !descriptor.is_null() {
                let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            }
        })?;
        let mut current_sid = std::ptr::null_mut();
        let mut current_sid_wide = current_sid_text
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        if ConvertStringSidToSidW(current_sid_wide.as_mut_ptr(), &mut current_sid) == 0
            || current_sid.is_null()
        {
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security("could not resolve current user SID"));
        }

        let mut owner = std::ptr::null_mut();
        let mut owner_defaulted = 0i32;
        if GetSecurityDescriptorOwner(descriptor, &mut owner, &mut owner_defaulted) == 0
            || owner.is_null()
        {
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security(
                "managed directory owner is not the current user",
            ));
        }
        let mut owner_sid_string = std::ptr::null_mut();
        if windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW(
            owner,
            &mut owner_sid_string,
        ) == 0
            || owner_sid_string.is_null()
        {
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security("could not resolve managed directory owner"));
        }
        let mut owner_sid_len = 0usize;
        while *owner_sid_string.add(owner_sid_len) != 0 {
            owner_sid_len += 1;
        }
        let owner_sid_text =
            String::from_utf16_lossy(std::slice::from_raw_parts(owner_sid_string, owner_sid_len));
        let _ = windows_sys::Win32::Foundation::LocalFree(owner_sid_string.cast());
        if owner_sid_text != current_sid_text
            && owner_sid_text != "S-1-5-32-544"
            && owner_sid_text != "S-1-5-18"
        {
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security("managed directory owner is unexpected"));
        }

        let mut system_sid = std::ptr::null_mut();
        let mut system_wide = "S-1-5-18"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        if ConvertStringSidToSidW(system_wide.as_mut_ptr(), &mut system_sid) == 0
            || system_sid.is_null()
        {
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security("could not resolve SYSTEM SID"));
        }

        let mut acl_info = ACL_SIZE_INFORMATION::default();
        if GetAclInformation(
            dacl,
            &mut acl_info as *mut _ as *mut _,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        ) == 0
            || acl_info.AceCount != 2
        {
            let _ = windows_sys::Win32::Foundation::LocalFree(system_sid.cast());
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security(
                "managed directory DACL must contain only user and SYSTEM ACEs",
            ));
        }

        let mut saw_user = false;
        let mut saw_system = false;
        for index in 0..acl_info.AceCount {
            let mut ace = std::ptr::null_mut();
            if GetAce(dacl, index, &mut ace) == 0 || ace.is_null() {
                let _ = windows_sys::Win32::Foundation::LocalFree(system_sid.cast());
                let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
                return Err(Error::Security("could not read managed directory ACE"));
            }
            let allowed = &*(ace.cast::<ACCESS_ALLOWED_ACE>());
            if allowed.Header.AceType != 0
                || allowed.Mask != 0x001F01FF
                || allowed.Header.AceFlags as u32 & !(CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE)
                    != 0
                || allowed.Header.AceFlags as u32 & CONTAINER_INHERIT_ACE == 0
                || allowed.Header.AceFlags as u32 & OBJECT_INHERIT_ACE == 0
            {
                let _ = windows_sys::Win32::Foundation::LocalFree(system_sid.cast());
                let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
                return Err(Error::Security(
                    "managed directory ACE grants unexpected rights or inheritance",
                ));
            }
            let ace_sid = ace.cast::<u8>().add(8).cast();
            if EqualSid(ace_sid, current_sid) != 0 {
                saw_user = true;
            } else if EqualSid(ace_sid, system_sid) != 0 {
                saw_system = true;
            } else {
                let _ = windows_sys::Win32::Foundation::LocalFree(system_sid.cast());
                let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
                return Err(Error::Security(
                    "managed directory DACL contains an unrelated principal",
                ));
            }
        }
        let _ = windows_sys::Win32::Foundation::LocalFree(system_sid.cast());
        if !saw_user || !saw_system {
            let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
            return Err(Error::Security(
                "managed directory DACL is missing user or SYSTEM",
            ));
        }
        let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
    }
    Ok(())
}
