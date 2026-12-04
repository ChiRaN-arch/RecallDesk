use recalldesk_database::{Database, DatabaseOptions, ManagedStorage, ResourceBudget, RootOptions};
use recalldesk_indexer::CancellationToken;
use std::fs;

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(".m4a-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap()
}

fn open_database(dir: &tempfile::TempDir) -> (Database, i64, std::path::PathBuf) {
    let root_dir = dir.path().join("authorized-files");
    fs::create_dir(&root_dir).unwrap();
    let mut db = Database::open(
        &dir.path().join("metadata.sqlite3"),
        DatabaseOptions::default(),
    )
    .unwrap();
    let root = db
        .register_root(
            &root_dir,
            RootOptions {
                exclude_hidden: false,
                ..RootOptions::default()
            },
        )
        .unwrap();
    (db, root, root_dir)
}

#[test]
fn managed_storage_rejects_unknown_existing_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert!(ManagedStorage::provision(dir.path()).is_err());
}

#[test]
fn managed_storage_round_trip_for_synthetic_directory() {
    let parent = fixture();
    let dir = parent.path().join("RecallDesk-Test");
    let report = ManagedStorage::provision(&dir).unwrap();
    assert!(report.created);
    assert!(report.marker_verified);
    assert!(report.acl_verified);
    ManagedStorage::verify(&dir).unwrap();
    fs::remove_dir_all(&dir).unwrap();
}

#[cfg(windows)]
#[test]
fn managed_storage_rejects_broad_everyone_acl() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let parent = fixture();
    let dir = parent.path().join("RecallDesk-Broad-ACL");
    ManagedStorage::provision(&dir).unwrap();

    unsafe {
        let mut sddl = "D:P(A;OICI;FA;;;WD)"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let mut descriptor = std::ptr::null_mut();
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_mut_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            ),
            0
        );
        let mut dacl = std::ptr::null_mut();
        let mut dacl_present = 0i32;
        let mut dacl_defaulted = 0i32;
        assert_ne!(
            GetSecurityDescriptorDacl(
                descriptor,
                &mut dacl_present,
                &mut dacl,
                &mut dacl_defaulted,
            ),
            0
        );
        let mut path = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let result = SetNamedSecurityInfoW(
            path.as_mut_ptr(),
            1,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        );
        assert_eq!(result, 0);
        let _ = windows_sys::Win32::Foundation::LocalFree(descriptor.cast());
    }
    assert!(ManagedStorage::verify(&dir).is_err());
}

#[test]
fn resource_budget_rejects_invalid_and_oversized_input() {
    let mut budget = ResourceBudget::default();
    assert!(budget.validate().is_ok());
    budget.limits.max_input_bytes = 0;
    assert!(budget.validate().is_err());
    let budget = ResourceBudget::default();
    assert!(matches!(
        budget.reject_input_size(budget.limits.max_input_bytes + 1),
        Err(recalldesk_database::Error::ResourceLimit(_))
    ));
}

#[test]
fn authorized_read_preserves_original_and_rejects_disabled_root() {
    let dir = fixture();
    let (mut db, root, root_dir) = open_database(&dir);
    let file = root_dir.join("original.txt");
    fs::write(&file, b"private synthetic content").unwrap();
    db.scan_root(root, &CancellationToken::default()).unwrap();
    assert!(db.file_count().unwrap() >= 1);
    let canonical = fs::canonicalize(&file).unwrap();
    assert!(db.contains_path(&canonical).unwrap());
    let stored = db.get_file(&canonical).unwrap().unwrap();
    let read = db.read_authorized_file(
        stored.id,
        root,
        &ResourceBudget::default(),
        &CancellationToken::default(),
    );
    assert!(read.is_ok());
    assert_eq!(read.unwrap().bytes, b"private synthetic content");
    assert_eq!(fs::read(&file).unwrap(), b"private synthetic content");

    db.update_root(
        root,
        RootOptions {
            enabled: false,
            ..RootOptions::default()
        },
    )
    .unwrap();
    assert!(matches!(
        db.read_authorized_file(
            stored.id,
            root,
            &ResourceBudget::default(),
            &CancellationToken::default(),
        ),
        Err(recalldesk_database::Error::UnauthorizedRoot)
    ));
}

#[test]
fn authorized_read_is_cancelled_and_rejects_oversized_input() {
    let dir = fixture();
    let (mut db, root, root_dir) = open_database(&dir);
    let file = root_dir.join("cancel.txt");
    fs::write(&file, b"x").unwrap();
    db.scan_root(root, &CancellationToken::default()).unwrap();
    let canonical = fs::canonicalize(&file).unwrap();
    assert!(db.contains_path(&canonical).unwrap());
    let stored = db.get_file(&canonical).unwrap().unwrap();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        db.read_authorized_file(stored.id, root, &ResourceBudget::default(), &cancel,),
        Err(recalldesk_database::Error::Cancelled)
    ));

    fs::write(&file, vec![b'x'; 2048]).unwrap();
    db.scan_root(root, &CancellationToken::default()).unwrap();
    let stored = db
        .get_file(&fs::canonicalize(&file).unwrap())
        .unwrap()
        .unwrap();
    let mut budget = ResourceBudget::default();
    budget.limits.max_input_bytes = 1024;
    assert!(matches!(
        db.read_authorized_file(stored.id, root, &budget, &CancellationToken::default(),),
        Err(recalldesk_database::Error::ResourceLimit(_))
            | Err(recalldesk_database::Error::Security(_))
    ));
}

#[test]
fn authorized_read_rejects_hardlinks_and_removed_roots() {
    let dir = fixture();
    let (mut db, root, root_dir) = open_database(&dir);
    let file = root_dir.join("hardlink.txt");
    fs::write(&file, b"hardlink").unwrap();
    let alias = root_dir.join("hardlink-alias.txt");
    fs::hard_link(&file, &alias).unwrap();
    db.scan_root(root, &CancellationToken::default()).unwrap();
    let stored = db
        .get_file(&fs::canonicalize(&file).unwrap())
        .unwrap()
        .unwrap();
    assert!(matches!(
        db.read_authorized_file(
            stored.id,
            root,
            &ResourceBudget::default(),
            &CancellationToken::default(),
        ),
        Err(recalldesk_database::Error::Security(_))
    ));

    db.remove_root(root).unwrap();
    assert!(matches!(
        db.read_authorized_file(
            stored.id,
            root,
            &ResourceBudget::default(),
            &CancellationToken::default(),
        ),
        Err(recalldesk_database::Error::UnauthorizedRoot)
    ));
}
