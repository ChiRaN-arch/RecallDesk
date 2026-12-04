#![allow(dead_code)]
use recalldesk_database::{Database, DatabaseOptions, RootOptions, encode_native_path};
use rusqlite::params;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn benchmark_records(count: usize) -> impl Iterator<Item = (String, u64)> {
    (0..count).map(|i| {
        let name = match i % 10 {
            0 => format!("assignment-{i:06}.pdf"),
            1 => format!("university/Java Assignment-{i:06}.java"),
            2 => format!("archive-{i:06}.tar.gz"),
            3 => format!("資料-{i:06}.txt"),
            4 => format!("long-directory/{}-{i:06}.txt", "long_filename".repeat(8)),
            _ => format!("file-{i:06}.txt"),
        };
        (name, (i % 50_000) as u64)
    })
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub path: PathBuf,
    pub root: PathBuf,
    pub root_id: i64,
}
impl Fixture {
    pub fn new(names: &[&str]) -> Self {
        let fixture = Self::empty();
        fixture.seed(
            names
                .iter()
                .enumerate()
                .map(|(i, n)| (n.to_string(), (i + 1) as u64 * 100)),
        );
        fixture
    }
    pub fn empty() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.sqlite3");
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
        let root_id = db.register_root(&root, RootOptions::default()).unwrap();
        let root = db.root(root_id).unwrap().unwrap().path;
        drop(db);
        Self {
            dir,
            path,
            root,
            root_id,
        }
    }
    pub fn open(&self) -> Database {
        Database::open(&self.path, DatabaseOptions::default()).unwrap()
    }
    pub fn seed(&self, names: impl IntoIterator<Item = (String, u64)>) {
        // Synthetic metadata only. No original files are created or opened.
        let mut conn = rusqlite::Connection::open(&self.path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO sessions(root_id,state,started_ms,ended_ms) VALUES(?1,'completed',1700000000000,1700000000100)",[self.root_id]).unwrap();
        let session = tx.last_insert_rowid();
        {
            let mut insert=tx.prepare("INSERT INTO files(path,display_path,filename,display_filename,search_filename,extension,parent,size,created_s,created_ns,modified_s,modified_ns,kind,hidden,read_only) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1700000000,0,1700000000,0,'file',0,0)").unwrap();
            let mut member = tx
                .prepare(
                    "INSERT INTO memberships(root_id,file_id,last_session_id) VALUES(?1,?2,?3)",
                )
                .unwrap();
            for (name, size) in names {
                let path = self.root.join(name);
                let filename = path.file_name().unwrap();
                let display = filename.to_string_lossy();
                insert
                    .execute(params![
                        encode_native_path(&path),
                        path.to_string_lossy(),
                        encode_native_path(Path::new(filename)),
                        &display,
                        display.to_lowercase(),
                        path.extension().map(|s| encode_native_path(Path::new(s))),
                        path.parent().map(encode_native_path),
                        i64::try_from(size).unwrap()
                    ])
                    .unwrap();
                member
                    .execute(params![self.root_id, tx.last_insert_rowid(), session])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    pub fn raw(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.path).unwrap()
    }
}
