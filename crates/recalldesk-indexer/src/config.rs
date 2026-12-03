use crate::platform::component_eq;
use std::{
    ffi::{OsStr, OsString},
    path::{Component, Path, PathBuf},
};

/// Root-relative paths must not contain `..`; absolute paths are also accepted.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    pub roots: Vec<PathBuf>,
    pub excluded_paths: Vec<PathBuf>,
    pub excluded_directory_names: Vec<OsString>,
    pub excluded_extensions: Vec<OsString>,
    pub exclude_hidden: bool,
    /// Root is depth 0. Entries beyond this depth are not visited. Maximum 256.
    pub max_depth: usize,
    pub use_default_exclusions: bool,
}

impl ScanConfig {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            excluded_paths: Vec::new(),
            excluded_directory_names: Vec::new(),
            excluded_extensions: Vec::new(),
            exclude_hidden: true,
            max_depth: 64,
            use_default_exclusions: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExclusionReason {
    Hidden,
    DirectoryName,
    Path,
    Extension,
    DepthLimit,
    LinkOrReparsePoint,
    OfflinePlaceholder,
    UnsupportedType,
}

pub(crate) fn starts_with(path: &Path, prefix: &Path) -> bool {
    let mut p = path.components();
    prefix.components().all(|part| {
        p.next()
            .is_some_and(|c| component_eq(c.as_os_str(), part.as_os_str()))
    })
}

pub(crate) fn excluded_path(path: &Path, root: &Path, config: &ScanConfig) -> bool {
    config.excluded_paths.iter().any(|excluded| {
        if excluded
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return false;
        }
        if excluded.is_absolute() {
            starts_with(path, excluded)
        } else {
            path.strip_prefix(root)
                .ok()
                .is_some_and(|p| starts_with(p, excluded))
        }
    })
}

pub(crate) fn excluded_dir(name: &OsStr, config: &ScanConfig) -> bool {
    const DEFAULTS: &[&str] = &[
        "$Recycle.Bin",
        "System Volume Information",
        "Windows",
        "Program Files",
        "Program Files (x86)",
        ".ssh",
        ".gnupg",
        ".aws",
        ".azure",
        ".config",
        "node_modules",
        "target",
        "dist",
        ".git",
        ".cache",
        "AppData",
    ];
    config
        .excluded_directory_names
        .iter()
        .any(|n| component_eq(n, name))
        || (config.use_default_exclusions
            && DEFAULTS.iter().any(|n| component_eq(OsStr::new(n), name)))
}

pub(crate) fn excluded_extension(path: &Path, config: &ScanConfig) -> bool {
    path.extension().is_some_and(|e| {
        config
            .excluded_extensions
            .iter()
            .any(|x| component_eq(e, x))
    })
}

pub(crate) fn excluded_ancestor(path: &Path, config: &ScanConfig) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(name) if excluded_dir(name, config)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_exclude_sensitive_and_build_directory_names() {
        let config = ScanConfig::new(Vec::new());
        for name in [
            ".ssh",
            ".gnupg",
            "AppData",
            "$Recycle.Bin",
            "node_modules",
            "target",
        ] {
            assert!(excluded_dir(OsStr::new(name), &config), "{name}");
        }
        assert!(!excluded_dir(
            OsStr::new("my-node_modules-project"),
            &config
        ));
    }
}
