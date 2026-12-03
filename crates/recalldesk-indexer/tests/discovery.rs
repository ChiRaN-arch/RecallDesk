use recalldesk_indexer::{
    CancellationToken, ExclusionReason, FileKind, ScanConfig, ScanEvent, ScanState, scan,
};
use std::{fs, path::PathBuf};
use tempfile::tempdir;

fn config(root: PathBuf) -> ScanConfig {
    let mut config = ScanConfig::new(vec![root]);
    // Windows temporary directories are normally beneath AppData, which is excluded by default.
    config.use_default_exclusions = false;
    config
}

#[test]
fn empty_and_invalid_roots() {
    let dir = tempdir().unwrap();
    let mut cfg = config(dir.path().to_path_buf());
    cfg.roots.push(dir.path().join("missing"));
    let mut errors = 0;
    let result = scan(&cfg, &CancellationToken::default(), |e| {
        if matches!(e, ScanEvent::Error(_)) {
            errors += 1
        }
    });
    assert_eq!(
        (result.directories_visited, result.files_discovered, errors),
        (1, 0, 1)
    );
    assert_eq!(result.state, ScanState::Completed);
}

#[test]
fn nested_overlapping_roots_and_metadata() {
    let dir = tempdir().unwrap();
    let other = tempdir().unwrap();
    fs::create_dir(dir.path().join("nested")).unwrap();
    fs::write(dir.path().join("nested/你好.txt"), b"hello").unwrap();
    fs::write(dir.path().join("empty"), b"").unwrap();
    fs::write(other.path().join("other"), b"x").unwrap();
    let mut cfg = config(dir.path().to_path_buf());
    cfg.roots = vec![
        dir.path().join("nested"),
        dir.path().to_path_buf(),
        other.path().to_path_buf(),
    ];
    let mut files = Vec::new();
    let result = scan(&cfg, &CancellationToken::default(), |e| {
        if let ScanEvent::File(f) = e {
            files.push(f)
        }
    });
    assert_eq!(
        (
            result.directories_visited,
            result.files_discovered,
            result.total_bytes
        ),
        (3, 3, 6)
    );
    let unicode = files.iter().find(|f| f.file_name == "你好.txt").unwrap();
    assert_eq!(unicode.size, 5);
    assert_eq!(
        unicode.extension.as_deref(),
        Some(std::ffi::OsStr::new("txt"))
    );
    assert_eq!(unicode.file_type, FileKind::RegularFile);
    assert!(
        unicode.path.is_absolute() && unicode.parent.is_some() && unicode.origin_root.is_absolute()
    );
    let empty = files.iter().find(|f| f.file_name == "empty").unwrap();
    assert_eq!((empty.size, &empty.extension), (0, &None));
    assert_eq!(
        fs::read(dir.path().join("nested/你好.txt")).unwrap(),
        b"hello"
    );
}

#[test]
fn exclusions_and_depth_are_reported() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("skip")).unwrap();
    fs::create_dir(dir.path().join("deep")).unwrap();
    fs::write(dir.path().join("deep/a"), b"a").unwrap();
    fs::write(dir.path().join("skip/a"), b"a").unwrap();
    fs::write(dir.path().join("a.tmp"), b"a").unwrap();
    let mut cfg = config(dir.path().to_path_buf());
    cfg.excluded_directory_names.push("skip".into());
    cfg.excluded_extensions.push("tmp".into());
    cfg.max_depth = 1;
    let mut reasons = Vec::new();
    let p = scan(&cfg, &CancellationToken::default(), |e| {
        if let ScanEvent::Skipped { reason, .. } = e {
            reasons.push(reason)
        }
    });
    assert_eq!(p.files_discovered, 0);
    assert!(reasons.contains(&ExclusionReason::DirectoryName));
    assert!(reasons.contains(&ExclusionReason::Extension));
    assert!(reasons.contains(&ExclusionReason::DepthLimit));
}

#[test]
fn root_relative_exclusion_and_progress() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("private")).unwrap();
    fs::write(dir.path().join("private/a"), b"x").unwrap();
    fs::write(dir.path().join("single"), b"abc").unwrap();
    let mut cfg = config(dir.path().to_path_buf());
    cfg.excluded_paths.push("private".into());
    let mut last = None;
    let result = scan(&cfg, &CancellationToken::default(), |e| {
        if let ScanEvent::Progress(p) = e {
            last = Some(p)
        }
    });
    assert_eq!(
        (
            result.files_discovered,
            result.files_skipped,
            result.total_bytes
        ),
        (1, 1, 3)
    );
    assert_eq!(last.unwrap().state, ScanState::Completed);
}

#[test]
fn absolute_path_exclusion_and_validation() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("private")).unwrap();
    fs::write(dir.path().join("private/a"), b"x").unwrap();
    let mut cfg = config(dir.path().to_path_buf());
    cfg.excluded_paths.push(dir.path().join("private"));
    let result = scan(&cfg, &CancellationToken::default(), |_| {});
    assert_eq!((result.files_discovered, result.files_skipped), (0, 1));
    cfg.excluded_paths.push("../outside".into());
    let invalid = scan(&cfg, &CancellationToken::default(), |_| {});
    assert_eq!((invalid.errors, invalid.directories_visited), (1, 0));
}

#[test]
fn callback_backpressure_stops_discovery() {
    let dir = tempdir().unwrap();
    for i in 0..100 {
        fs::write(dir.path().join(i.to_string()), b"x").unwrap();
    }
    let token = CancellationToken::default();
    let mut seen = 0;
    let p = scan(&config(dir.path().to_path_buf()), &token, |event| {
        if matches!(event, ScanEvent::File(_)) {
            seen += 1;
            if seen == 3 {
                token.cancel();
            }
        }
    });
    assert_eq!(
        (seen, p.files_discovered, p.state),
        (3, 3, ScanState::Cancelled)
    );
}

#[test]
fn disappearing_entries_do_not_abort_scan() {
    let dir = tempdir().unwrap();
    for i in 0..20 {
        fs::write(dir.path().join(i.to_string()), b"x").unwrap();
    }
    let mut removed = false;
    let result = scan(
        &config(dir.path().to_path_buf()),
        &CancellationToken::default(),
        |event| {
            if matches!(event, ScanEvent::File(_)) && !removed {
                removed = true;
                for i in 0..20 {
                    let _ = fs::remove_file(dir.path().join(i.to_string()));
                }
            }
        },
    );
    assert!(removed);
    assert_eq!(result.state, ScanState::Completed);
    assert!(result.files_discovered >= 1);
}

#[test]
fn cancellation_before_and_during_scan() {
    let dir = tempdir().unwrap();
    for i in 0..10 {
        fs::write(dir.path().join(i.to_string()), b"x").unwrap();
    }
    let token = CancellationToken::default();
    token.cancel();
    let p = scan(&config(dir.path().to_path_buf()), &token, |_| {});
    assert_eq!((p.state, p.directories_visited), (ScanState::Cancelled, 0));
    let token = CancellationToken::default();
    let p = scan(&config(dir.path().to_path_buf()), &token, |e| {
        if matches!(e, ScanEvent::File(_)) {
            token.cancel()
        }
    });
    assert_eq!((p.state, p.files_discovered), (ScanState::Cancelled, 1));
}

#[cfg(unix)]
#[test]
fn hidden_and_symlink_loop() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".hidden"), b"x").unwrap();
    symlink(dir.path(), dir.path().join("loop")).unwrap();
    let mut reasons = Vec::new();
    let p = scan(
        &config(dir.path().to_path_buf()),
        &CancellationToken::default(),
        |e| {
            if let ScanEvent::Skipped { reason, .. } = e {
                reasons.push(reason)
            }
        },
    );
    assert_eq!(p.files_discovered, 0);
    assert!(reasons.contains(&ExclusionReason::Hidden));
    assert!(reasons.contains(&ExclusionReason::LinkOrReparsePoint));
}

#[cfg(windows)]
#[test]
fn hidden_windows_attribute() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempdir().unwrap();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .attributes(2)
        .open(dir.path().join("hidden"))
        .unwrap();
    let result = scan(
        &config(dir.path().to_path_buf()),
        &CancellationToken::default(),
        |_| {},
    );
    assert_eq!((result.files_discovered, result.files_skipped), (0, 1));
    let mut cfg = config(dir.path().to_path_buf());
    cfg.exclude_hidden = false;
    assert_eq!(
        scan(&cfg, &CancellationToken::default(), |_| {}).files_discovered,
        1
    );
}

#[cfg(windows)]
#[test]
fn symlink_loop_when_privilege_available() {
    use std::os::windows::fs::symlink_dir;
    let dir = tempdir().unwrap();
    if let Err(error) = symlink_dir(dir.path(), dir.path().join("loop")) {
        eprintln!("Windows symlink test unavailable: {error}");
        return;
    }
    let mut saw_link = false;
    let p = scan(
        &config(dir.path().to_path_buf()),
        &CancellationToken::default(),
        |e| {
            if matches!(
                e,
                ScanEvent::Skipped {
                    reason: ExclusionReason::LinkOrReparsePoint,
                    ..
                }
            ) {
                saw_link = true
            }
        },
    );
    assert!(saw_link);
    assert_eq!(p.directories_visited, 1);
}

#[cfg(windows)]
fn junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("launch mklink");
    assert!(
        status.status.success(),
        "junction creation failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

#[cfg(windows)]
#[test]
fn junction_to_outside_root_is_skipped() {
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("root");
    let outside = fixture.path().join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("outside.txt"), b"private").unwrap();
    junction(&root.join("external"), &outside);
    let mut skipped = false;
    let result = scan(&config(root), &CancellationToken::default(), |e| {
        if matches!(
            e,
            ScanEvent::Skipped {
                reason: ExclusionReason::LinkOrReparsePoint,
                ..
            }
        ) {
            skipped = true;
        }
    });
    assert!(skipped);
    assert_eq!(
        (
            result.files_discovered,
            result.directories_visited,
            result.errors
        ),
        (0, 1, 0)
    );
}

#[cfg(windows)]
#[test]
fn junction_recursive_loop_is_skipped() {
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("root");
    fs::create_dir(&root).unwrap();
    junction(&root.join("loop"), &root);
    let result = scan(&config(root), &CancellationToken::default(), |_| {});
    assert_eq!(
        (
            result.files_discovered,
            result.directories_visited,
            result.files_skipped
        ),
        (0, 1, 1)
    );
}

#[cfg(windows)]
#[test]
fn junction_as_root_is_rejected() {
    let fixture = tempdir().unwrap();
    let target = fixture.path().join("target-dir");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("file"), b"x").unwrap();
    let link = fixture.path().join("junction");
    junction(&link, &target);
    let mut skipped = false;
    let result = scan(&config(link), &CancellationToken::default(), |e| {
        if matches!(
            e,
            ScanEvent::Skipped {
                reason: ExclusionReason::LinkOrReparsePoint,
                ..
            }
        ) {
            skipped = true;
        }
    });
    assert!(skipped);
    assert_eq!(
        (result.directories_visited, result.files_discovered),
        (0, 0)
    );
}

#[cfg(windows)]
#[test]
fn access_denied_is_reported_and_other_entries_continue() {
    use std::process::Command;
    struct RestoreAcl {
        path: PathBuf,
        principal: String,
    }
    impl Drop for RestoreAcl {
        fn drop(&mut self) {
            let result = Command::new("icacls.exe")
                .arg(&self.path)
                .args(["/remove:d", &self.principal])
                .output();
            if !result.is_ok_and(|output| output.status.success()) {
                eprintln!("Failed to restore ACL on temporary test fixture");
            }
        }
    }
    let fixture = tempdir().unwrap();
    let blocked = fixture.path().join("blocked");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("inside"), b"private").unwrap();
    fs::write(fixture.path().join("accessible"), b"ok").unwrap();
    let who = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .expect("whoami");
    assert!(who.status.success());
    let text = String::from_utf8(who.stdout).unwrap();
    let sid = text
        .trim()
        .trim_matches('"')
        .split("\",\"")
        .nth(1)
        .expect("user SID");
    let principal = format!("*{sid}");
    let guard = RestoreAcl {
        path: blocked.clone(),
        principal: principal.clone(),
    };
    let output = Command::new("icacls.exe")
        .arg(&blocked)
        .args(["/deny", &format!("{principal}:(OI)(CI)(RX)")])
        .output()
        .expect("icacls");
    assert!(output.status.success(), "could not apply fixture ACL");
    let mut denied = false;
    let result = scan(
        &config(fixture.path().to_path_buf()),
        &CancellationToken::default(),
        |event| {
            if let ScanEvent::Error(e) = event
                && e.source.kind() == std::io::ErrorKind::PermissionDenied
            {
                denied = true;
            }
        },
    );
    let restored = Command::new("icacls.exe")
        .arg(&blocked)
        .args(["/remove:d", &principal])
        .output()
        .expect("restore fixture ACL");
    drop(guard);
    assert!(restored.status.success(), "could not restore fixture ACL");
    assert!(denied, "permission denial was not observed");
    assert_eq!(result.files_discovered, 1);
    assert!(result.errors >= 1);
}

#[test]
fn explicit_sensitive_root_remains_excluded_by_default() {
    let fixture = tempdir().unwrap();
    let sensitive = fixture.path().join("AppData");
    fs::create_dir(&sensitive).unwrap();
    fs::write(sensitive.join("secret"), b"x").unwrap();
    let mut skipped = false;
    let result = scan(
        &ScanConfig::new(vec![sensitive]),
        &CancellationToken::default(),
        |event| {
            if matches!(
                event,
                ScanEvent::Skipped {
                    reason: ExclusionReason::Path,
                    ..
                }
            ) {
                skipped = true;
            }
        },
    );
    assert!(skipped);
    assert_eq!(
        (result.directories_visited, result.files_discovered),
        (0, 0)
    );
}
