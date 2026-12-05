//! Standalone Windows isolation capability prototype (M4.G.5.1).
//!
//! This module is deliberately not used by `SpawnedWorker` or `JobManager`.
//! It evaluates the native primitives needed for a future launch boundary and
//! fails closed when Windows cannot create the restricted primary token.

#[cfg(all(windows, test))]
pub(crate) mod appcontainer;
#[cfg(all(windows, test))]
mod appcontainer_probe;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationMechanism {
    RestrictedTokenWithExplicitHandleList,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsolationError {
    UnsupportedPlatform,
    TokenCreationFailed,
    EmptyHandleAllowlist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationPlan {
    pub mechanism: IsolationMechanism,
    pub inherited_handle_count: usize,
}

impl IsolationPlan {
    pub fn restricted_token(handles: &[usize]) -> Result<Self, IsolationError> {
        if handles.is_empty() {
            return Err(IsolationError::EmptyHandleAllowlist);
        }
        #[cfg(windows)]
        {
            create_restricted_primary_token()?;
            // The token is intentionally closed immediately. This is a capability
            // probe only; G.5.2 will pass the token and this exact allowlist to
            // CreateProcessW with PROC_THREAD_ATTRIBUTE_HANDLE_LIST.
            Ok(Self {
                mechanism: IsolationMechanism::RestrictedTokenWithExplicitHandleList,
                inherited_handle_count: handles.len(),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = handles;
            Err(IsolationError::UnsupportedPlatform)
        }
    }
}

#[cfg(windows)]
fn create_restricted_primary_token() -> Result<(), IsolationError> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx, LUA_TOKEN,
        SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut source: HANDLE = std::ptr::null_mut();
    let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY;
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut source) } == 0 {
        return Err(IsolationError::TokenCreationFailed);
    }
    let mut restricted: HANDLE = std::ptr::null_mut();
    let created = unsafe {
        CreateRestrictedToken(
            source,
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        )
    } != 0;
    unsafe { CloseHandle(source) };
    if !created {
        return Err(IsolationError::TokenCreationFailed);
    }
    let mut primary: HANDLE = std::ptr::null_mut();
    let duplicated = unsafe {
        DuplicateTokenEx(
            restricted,
            access,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
    } != 0;
    unsafe { CloseHandle(restricted) };
    if !duplicated {
        return Err(IsolationError::TokenCreationFailed);
    }
    unsafe { CloseHandle(primary) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_allowlist_fails_closed() {
        assert_eq!(
            IsolationPlan::restricted_token(&[]),
            Err(IsolationError::EmptyHandleAllowlist)
        );
    }

    #[test]
    fn non_windows_does_not_claim_isolation() {
        #[cfg(not(windows))]
        assert_eq!(
            IsolationPlan::restricted_token(&[1]),
            Err(IsolationError::UnsupportedPlatform)
        );
    }

    #[cfg(windows)]
    #[test]
    fn restricted_token_capability_and_allowlist_are_real() {
        let plan = IsolationPlan::restricted_token(&[1, 2]).unwrap();
        assert_eq!(
            plan.mechanism,
            IsolationMechanism::RestrictedTokenWithExplicitHandleList
        );
        assert_eq!(plan.inherited_handle_count, 2);
    }
}
