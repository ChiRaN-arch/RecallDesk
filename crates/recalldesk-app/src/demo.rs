use crate::dto::*;
use std::fs;
pub(crate) fn create() -> Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix(".recalldesk-demo-")
        .tempdir_in(std::env::current_dir().map_err(|_| {
            AppError::new(
                "demo",
                "Launch the development prototype from its workspace.",
            )
        })?)
        .map_err(|_| AppError::new("demo", "Could not create the synthetic fixture."))?;
    for (folder, name, extension) in [
        ("Documents", "Project notes", "md"),
        ("Documents", "Research brief", "pdf"),
        ("Source", "search_engine", "rs"),
        ("Images", "Mountain study", "png"),
        ("Audio", "Interview sample", "wav"),
        ("Video", "Studio walkthrough", "mp4"),
        ("Archives", "Release bundle", "zip"),
        ("資料", "開発メモ", "txt"),
    ] {
        fs::create_dir_all(dir.path().join(folder))
            .map_err(|_| AppError::new("demo", "Could not create the synthetic fixture."))?;
        for n in 1..=12 {
            fs::write(
                dir.path()
                    .join(folder)
                    .join(format!("{name} {n:02}.{extension}")),
                format!("RecallDesk synthetic demonstration fixture {n}. No personal contents.\n"),
            )
            .map_err(|_| AppError::new("demo", "Could not create the synthetic fixture."))?;
        }
    }
    Ok(dir)
}
