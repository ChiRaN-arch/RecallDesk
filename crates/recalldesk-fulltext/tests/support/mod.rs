#![allow(dead_code)]

use recalldesk_database::{
    CancellationToken, ContentSegment, ContentSource, ContentState, Database, DatabaseOptions,
    LocationKind, RootOptions,
};
use std::{fs, path::PathBuf};
use tempfile::TempDir;

pub struct TestDocument {
    pub name: String,
    pub segments: Vec<String>,
    pub state: ContentState,
}

impl TestDocument {
    pub fn completed(name: &str, segments: &[&str]) -> Self {
        Self {
            name: name.into(),
            segments: segments.iter().map(|text| (*text).into()).collect(),
            state: ContentState::Completed,
        }
    }

    pub fn partial(name: &str, segments: &[&str]) -> Self {
        Self {
            name: name.into(),
            segments: segments.iter().map(|text| (*text).into()).collect(),
            state: ContentState::Partial,
        }
    }
}

pub struct Fixture {
    _directory: TempDir,
    pub database: Database,
    pub root_id: i64,
    pub root: PathBuf,
}

impl Fixture {
    pub fn new(documents: Vec<TestDocument>) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("recalldesk-fulltext-test-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let root = directory.path().join("root");
        fs::create_dir(&root).unwrap();
        for document in &documents {
            let path = root.join(document.name.replace('/', std::path::MAIN_SEPARATOR_STR));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"owned synthetic metadata fixture").unwrap();
        }

        let mut database =
            Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
                .unwrap();
        let root_id = database
            .register_root(&root, RootOptions::default())
            .unwrap();
        let root = database.root(root_id).unwrap().unwrap().path;
        let scan = database
            .scan_root(root_id, &CancellationToken::default())
            .unwrap();

        for document in documents {
            let path = root.join(document.name.replace('/', std::path::MAIN_SEPARATOR_STR));
            let stored = database.get_file(&path).unwrap().unwrap_or_else(|| {
                panic!("fixture scan did not observe {}: {scan:?}", path.display())
            });
            let observation = database
                .claim_synthetic_content(stored.id, root_id)
                .unwrap();
            database
                .replace_synthetic_content(
                    &ContentSource {
                        file_id: stored.id,
                        root_id,
                        session_id: scan.session_id,
                        observation_id: observation.generation(),
                        source_size: stored.size,
                        modified: stored.modified,
                        state: document.state,
                        parser_identity: "synthetic/test-v1".into(),
                        warning_summary: if document.state == ContentState::Partial {
                            "synthetic partial output".into()
                        } else {
                            String::new()
                        },
                        segments: document
                            .segments
                            .into_iter()
                            .enumerate()
                            .map(|(ordinal, text)| ContentSegment {
                                text,
                                location_kind: LocationKind::Line,
                                location_data: (ordinal as u32).to_le_bytes().to_vec(),
                            })
                            .collect(),
                    },
                    Default::default(),
                    &CancellationToken::default(),
                )
                .unwrap();
        }

        Self {
            _directory: directory,
            database,
            root_id,
            root,
        }
    }
}
