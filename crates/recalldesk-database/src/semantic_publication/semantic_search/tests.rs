use super::super::tests::{disk_fixture, document, initialize, result};
use super::super::{Boundary as PublicationBoundary, ChunkEvidence, claim, publish};
use super::*;

pub(in crate::semantic_publication) fn unit(axis: usize, value: f32) -> [f32; 384] {
    let mut v = [0.0; 384];
    v[axis] = value;
    v
}
fn vector(seed: usize) -> [f32; 384] {
    let mut state = seed as u64 + 17;
    let mut v = [0.0; 384];
    for x in &mut v {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *x = ((state % 2001) as f32 - 1000.0) / 1000.0;
    }
    let norm = v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    for x in &mut v {
        *x = (f64::from(*x) / norm) as f32;
    }
    v
}
pub(in crate::semantic_publication) fn connection() -> Connection {
    let mut c = Connection::open_in_memory().unwrap();
    initialize(&mut c);
    c
}

fn add_file(c: &Connection, file: i64) {
    c.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,modified_s,modified_ns,kind,hidden,read_only) VALUES(?1,?2,'synthetic',x'01','synthetic','synthetic',12,10,20,'file',0,0)",params![file,file.to_le_bytes()]).unwrap();
    c.execute("INSERT INTO memberships VALUES(1,?1,1)", [file])
        .unwrap();
    c.execute("INSERT INTO content_claims VALUES(?1,1)", [file])
        .unwrap();
    c.execute("INSERT INTO content_sources VALUES(?1,?1,1,1,1,12,10,20,'completed','synthetic-validator/1','')",[file]).unwrap();
    c.execute("INSERT INTO content_segments(source_id,ordinal,text,location_kind,location_data,location_version) VALUES(?1,0,'syntheticone','line',x'01',1),(?1,1,'synthetictwo','line',x'02',1)",[file]).unwrap();
}
fn prepare(
    c: &mut Connection,
    file: i64,
    values: &[[f32; 384]],
) -> (Claim, super::super::DocumentResult) {
    let mut d = (*document(c)).clone();
    d.observation = observe(c, file, 1).unwrap();
    d.revision[..8].copy_from_slice(&file.to_le_bytes());
    d.chunks = (0..values.len())
        .map(|ordinal| {
            let mut id = [1; 32];
            id[..8].copy_from_slice(&file.to_le_bytes());
            id[8..16].copy_from_slice(&(ordinal as u64).to_le_bytes());
            ChunkEvidence {
                id,
                text_digest: [3; 32],
                location_kind: "line".into(),
                location: ((ordinal + 1) as u32).to_le_bytes().to_vec(),
            }
        })
        .collect();
    let d = Arc::new(d);
    let mut r = result(&d);
    for (chunk, v) in r.chunks.iter_mut().zip(values) {
        chunk.vector = vector_codec::encode(v).unwrap().to_vec();
    }
    let token = claim(c, d, &CancellationToken::default()).unwrap();
    (token, r)
}
pub(in crate::semantic_publication) fn publish_values(
    c: &mut Connection,
    file: i64,
    values: &[[f32; 384]],
) -> Claim {
    let (token, r) = prepare(c, file, values);
    publish(c, &token, &r, &CancellationToken::default(), |_, _| Ok(())).unwrap();
    token
}
fn populated(n: usize) -> (Connection, Vec<Claim>) {
    let mut c = connection();
    let mut tokens = Vec::new();
    for (index, start) in (0..n).step_by(500).enumerate() {
        let file = index as i64 + 1;
        if file != 1 {
            add_file(&c, file);
        }
        let values: Vec<_> = (start..(start + 500).min(n)).map(vector).collect();
        tokens.push(publish_values(&mut c, file, &values));
    }
    (c, tokens)
}
fn run(c: &mut Connection, tokens: &[&Claim], q: &[f32], limits: Limits) -> Result<ExactResults> {
    search(
        c,
        tokens,
        q,
        &"ab".repeat(32),
        limits,
        &CancellationToken::default(),
        |_| Ok(()),
    )
}
fn error(result: Result<ExactResults>) -> SearchError {
    result.unwrap_err()
}

#[test]
fn migration_six_rejects_legacy_search_even_with_live_receipt() {
    let mut c = connection();
    let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
    crate::migrations::migrate_semantic_evidence(&mut c).unwrap();
    assert_eq!(
        error(run(&mut c, &[&token], &unit(0, 1.0), Limits::default())),
        SearchError::InvalidRequest
    );
}

#[test]
fn identical_orthogonal_opposite_and_near_unit_measured_norms() {
    let mut c = connection();
    let token = publish_values(
        &mut c,
        1,
        &[
            unit(0, 0.996),
            unit(0, 1.004),
            unit(1, 1.0),
            unit(0, -1.004),
        ],
    );
    let results = run(&mut c, &[&token], &unit(0, 0.996), Limits::default()).unwrap();
    assert_eq!(
        results.hits.iter().map(|h| h.ordinal).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(
        results.hits.iter().map(|h| h.score).collect::<Vec<_>>(),
        vec![1.0, 1.0, 0.0, -1.0]
    );
    assert_eq!(results.coverage, Coverage::LastObserved);
    let hit = &results.hits[0];
    assert_eq!(hit.revision, token.document.revision);
    assert_eq!(hit.chunk_identity, token.document.chunks[0].id);
    assert_eq!(hit.location_kind, LocationKind::Line);
    assert_eq!(hit.location_version, 1);
    assert_eq!(hit.location_data, 1u32.to_le_bytes());
    assert_eq!(hit.generation, token.generation);
    assert_eq!(hit.source_digest, token.document.source_digest);
    assert_eq!(hit.extraction_digest, token.document.extraction_digest);
}

#[test]
fn independent_full_sort_reference_parity_across_queries_and_k() {
    let (mut c, tokens) = populated(1500);
    let references: Vec<_> = tokens.iter().collect();
    for seed in [5, 72, 10000] {
        let q = vector(seed);
        // Independent reference normalizes Float64 components first, computes
        // dot in reverse order, and fully sorts all synthetic vectors. It does
        // not call search cosine, Candidate::cmp, or the streaming heap.
        let qnorm = q
            .iter()
            .map(|x| f64::from(*x) * f64::from(*x))
            .sum::<f64>()
            .sqrt();
        let mut reference: Vec<_> = (0..1500)
            .map(|i| {
                let v = vector(i);
                let norm = v
                    .iter()
                    .map(|x| f64::from(*x) * f64::from(*x))
                    .sum::<f64>()
                    .sqrt();
                let score = (0..384)
                    .rev()
                    .map(|j| (f64::from(q[j]) / qnorm) * (f64::from(v[j]) / norm))
                    .sum::<f64>();
                (score, (i / 500 + 1) as i64, i % 500)
            })
            .collect();
        reference.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap()
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });
        for k in [1, 10, 100] {
            let actual = run(
                &mut c,
                &references,
                &q,
                Limits {
                    k,
                    ..Limits::default()
                },
            )
            .unwrap();
            assert_eq!(actual.scanned, 1500);
            for (hit, expected) in actual.hits.iter().zip(&reference[..k]) {
                assert_eq!((hit.file_id, hit.ordinal), (expected.1, expected.2));
                assert!((hit.score - expected.0).abs() < 1e-12);
            }
        }
    }
}

#[test]
fn deterministic_ties_ignore_insertion_and_catalog_order() {
    let mut c = connection();
    add_file(&c, 2);
    let two = publish_values(&mut c, 2, &[unit(0, 1.0); 5]);
    let one = publish_values(&mut c, 1, &[unit(0, 1.0); 5]);
    let expected = run(
        &mut c,
        &[&two, &one],
        &unit(0, 1.0),
        Limits {
            k: 7,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(
        expected
            .hits
            .iter()
            .map(|h| (h.file_id, h.ordinal))
            .collect::<Vec<_>>(),
        vec![(1, 0), (1, 1), (1, 2), (1, 3), (1, 4), (2, 0), (2, 1)]
    );
    for _ in 0..3 {
        assert_eq!(
            run(
                &mut c,
                &[&one, &two],
                &unit(0, 1.0),
                Limits {
                    k: 7,
                    ..Limits::default()
                }
            )
            .unwrap()
            .hits,
            expected.hits
        );
    }
    let a = Candidate {
        score: 0.5,
        file: 1,
        ordinal: 0,
        chunk: 5,
        set: 1,
        receipt: 0,
    };
    let b = Candidate {
        chunk: 6,
        ..a.clone()
    };
    assert!(a < b); // final architecture tie breaker, even though ordinals are unique
}

#[test]
fn empty_database_query_validation_and_top_k_boundaries() {
    let mut c = connection();
    assert!(
        run(
            &mut c,
            &[],
            &unit(0, 1.0),
            Limits {
                scan: 0,
                ..Limits::default()
            }
        )
        .unwrap()
        .hits
        .is_empty()
    );
    for k in [0, 101, usize::MAX] {
        assert_eq!(
            error(run(
                &mut c,
                &[],
                &unit(0, 1.0),
                Limits {
                    k,
                    ..Limits::default()
                }
            )),
            SearchError::InvalidRequest
        );
    }
    for query in [
        vec![0.0; 384],
        vec![0.0; 383],
        vec![f32::NAN; 384],
        vec![f32::INFINITY; 384],
        vec![0.0; 385],
    ] {
        assert!(matches!(
            error(run(&mut c, &[], &query, Limits::default())),
            SearchError::Query(_)
        ));
    }
    let token = publish_values(&mut c, 1, &[unit(0, -1.0)]);
    assert_eq!(
        run(
            &mut c,
            &[&token],
            &unit(0, 1.0),
            Limits {
                k: 100,
                ..Limits::default()
            }
        )
        .unwrap()
        .hits
        .len(),
        1
    );
    assert_eq!(
        error(run(
            &mut c,
            &[&token],
            &unit(0, 1.0),
            Limits {
                scan: 0,
                ..Limits::default()
            }
        )),
        SearchError::ScanLimit
    );
}

#[test]
fn eligible_corruption_fails_entire_search_even_after_good_candidates() {
    for sql in [
        "UPDATE embedding_chunks SET vector=x'01' WHERE ordinal=1",
        "UPDATE embedding_chunks SET vector=zeroblob(1537) WHERE ordinal=1",
        "UPDATE embedding_chunks SET vector=zeroblob(1536) WHERE ordinal=1",
        "UPDATE embedding_chunks SET vector='not-a-blob' WHERE ordinal=1",
        "UPDATE embedding_sets SET encoding='f32be'",
        "UPDATE embedding_sets SET dimensions=383",
        "UPDATE embedding_sets SET schema_version=2",
        "UPDATE embedding_chunks SET location_kind='unknown' WHERE ordinal=1",
        "UPDATE embedding_chunks SET location_data=x'99' WHERE ordinal=1",
        "UPDATE embedding_chunks SET location_version=2 WHERE ordinal=1",
        "UPDATE embedding_chunks SET text_digest=zeroblob(32) WHERE ordinal=1",
        "UPDATE embedding_sets SET source_byte_digest=zeroblob(32)",
        "DELETE FROM embedding_chunks WHERE ordinal=1",
        "UPDATE embedding_chunks SET ordinal=3 WHERE ordinal=1",
    ] {
        let mut c = connection();
        let token = publish_values(&mut c, 1, &[unit(0, 1.0); 2]);
        c.pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        c.execute_batch(sql).unwrap();
        let e = error(run(
            &mut c,
            &[&token],
            &unit(0, 1.0),
            Limits {
                k: 1,
                ..Limits::default()
            },
        ));
        assert!(
            matches!(e, SearchError::Corrupt | SearchError::StoredVector(_)),
            "{sql}: {e:?}"
        );
        assert!(c.is_autocommit());
    }
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.0] {
        let mut c = connection();
        let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
        let mut bytes = vector_codec::encode(&unit(0, 1.0)).unwrap();
        bytes[..4].copy_from_slice(&value.to_le_bytes());
        c.execute("UPDATE embedding_chunks SET vector=?1", [bytes.as_slice()])
            .unwrap();
        assert!(matches!(
            error(run(&mut c, &[&token], &unit(0, 1.0), Limits::default())),
            SearchError::StoredVector(_)
        ));
    }
}

#[test]
fn ineligible_and_incompatible_rows_are_not_decoded_or_ranked() {
    for sql in [
        "UPDATE semantic_generations SET generation=2",
        "UPDATE roots SET enabled=0",
        "DELETE FROM memberships",
        "DELETE FROM memberships; DELETE FROM files",
        "UPDATE sessions SET state='cancelled'",
        "INSERT INTO sessions(id,root_id,state) VALUES(2,1,'completed'); UPDATE memberships SET last_session_id=2",
        "UPDATE content_claims SET generation=2",
        "UPDATE files SET size=13",
        "UPDATE files SET modified_ns=21",
        "UPDATE content_sources SET state='partial'",
        "UPDATE embedding_sets SET compatibility_identity='different-model'",
    ] {
        let mut c = connection();
        let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
        // Poison the vector to prove filtering occurs before decode.
        c.execute_batch("UPDATE embedding_chunks SET vector=zeroblob(1536)")
            .unwrap();
        c.execute_batch(sql).unwrap();
        let r = run(&mut c, &[&token], &unit(0, 1.0), Limits::default()).unwrap();
        assert_eq!(r.scanned, 0, "{sql}");
        assert!(r.hits.is_empty());
    }
}

#[test]
fn exact_evidence_and_native_identity_rechecked_in_snapshot() {
    for sql in [
        "UPDATE files SET path=x'99'",
        "UPDATE content_segments SET text='replacement' WHERE id=1",
        "UPDATE content_sources SET parser_identity='changed'",
    ] {
        let mut c = connection();
        let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
        c.execute_batch(sql).unwrap();
        let r = run(&mut c, &[&token], &unit(0, 1.0), Limits::default()).unwrap();
        assert!(r.hits.is_empty());
        assert_eq!(r.excluded_stale_evidence, 1);
    }
    let mut c = connection();
    let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
    assert_eq!(
        error(run(&mut c, &[], &unit(0, 1.0), Limits::default())),
        SearchError::MissingEvidence
    );
    assert_eq!(
        error(run(
            &mut c,
            &[&token, &token],
            &unit(0, 1.0),
            Limits::default()
        )),
        SearchError::InvalidRequest
    );
    let newer = publish_values(&mut c, 1, &[unit(0, 1.0)]);
    assert_eq!(
        error(run(&mut c, &[&token], &unit(0, 1.0), Limits::default())),
        SearchError::MissingEvidence
    );
    assert_eq!(
        run(&mut c, &[&newer], &unit(0, 1.0), Limits::default())
            .unwrap()
            .scanned,
        1
    );
}

#[test]
fn failed_and_uncommitted_publications_do_not_leak() {
    let (_dir, mut writer, mut reader, _) = disk_fixture();
    let (token, r) = prepare(&mut writer, 1, &[unit(0, 1.0); 2]);
    assert!(
        publish(
            &mut writer,
            &token,
            &r,
            &CancellationToken::default(),
            |at, _| {
                assert!(
                    run(&mut reader, &[&token], &unit(0, 1.0), Limits::default())
                        .unwrap()
                        .hits
                        .is_empty()
                );
                if at == PublicationBoundary::BeforeCommit {
                    Err(PublicationError::Injected)
                } else {
                    Ok(())
                }
            }
        )
        .is_err()
    );
    assert!(
        run(&mut reader, &[&token], &unit(0, 1.0), Limits::default())
            .unwrap()
            .hits
            .is_empty()
    );
    publish(
        &mut writer,
        &token,
        &r,
        &CancellationToken::default(),
        |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(
        run(&mut reader, &[&token], &unit(0, 1.0), Limits::default())
            .unwrap()
            .scanned,
        2
    );
    let (replacement, r) = prepare(&mut writer, 1, &[unit(0, -1.0)]);
    assert!(
        publish(
            &mut writer,
            &replacement,
            &r,
            &CancellationToken::default(),
            |_, _| Err(PublicationError::Injected)
        )
        .is_err()
    );
    assert!(
        run(
            &mut reader,
            &[&replacement],
            &unit(0, 1.0),
            Limits::default()
        )
        .unwrap()
        .hits
        .is_empty()
    );
}

#[test]
fn separate_connection_publication_cannot_mix_read_snapshot_generations() {
    let (_dir, mut writer, mut reader, _) = disk_fixture();
    let old = publish_values(&mut writer, 1, &[unit(0, 1.0); 3]);
    let mut newer = None;
    let old_results = search(
        &mut reader,
        &[&old],
        &unit(0, 1.0),
        &"ab".repeat(32),
        Limits::default(),
        &CancellationToken::default(),
        |at| {
            if at == Boundary::Scanned(1) {
                newer = Some(publish_values(&mut writer, 1, &[unit(0, -1.0); 2]));
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(old_results.hits.len(), 3);
    assert!(
        old_results
            .hits
            .iter()
            .all(|h| h.score == 1.0 && h.generation == old.generation)
    );
    let new = newer.unwrap();
    let new_results = run(&mut reader, &[&new], &unit(0, 1.0), Limits::default()).unwrap();
    assert_eq!(new_results.hits.len(), 2);
    assert!(
        new_results
            .hits
            .iter()
            .all(|h| h.score == -1.0 && h.generation == new.generation)
    );
}

#[test]
fn dirty_reads_and_own_uncommitted_transactions_rejected() {
    let mut c = connection();
    let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
    c.execute_batch("BEGIN").unwrap();
    assert_eq!(
        error(run(&mut c, &[&token], &unit(0, 1.0), Limits::default())),
        SearchError::InvalidRequest
    );
    c.execute_batch("ROLLBACK; PRAGMA read_uncommitted=ON")
        .unwrap();
    assert_eq!(
        error(run(&mut c, &[&token], &unit(0, 1.0), Limits::default())),
        SearchError::InvalidRequest
    );
}

#[test]
fn oversized_query_scope_and_budgets_are_rejected() {
    let mut c = connection();
    let token = publish_values(&mut c, 1, &[unit(0, 1.0)]);
    for compatibility in ["ab".repeat(31), "ab".repeat(33), "zz".repeat(32)] {
        assert_eq!(
            error(search(
                &mut c,
                &[&token],
                &unit(0, 1.0),
                &compatibility,
                Limits::default(),
                &CancellationToken::default(),
                |_| Ok(())
            )),
            SearchError::InvalidRequest
        );
    }
    for limits in [
        Limits {
            scan: MAX_SCAN + 1,
            ..Limits::default()
        },
        Limits {
            memory: MAX_SEARCH_MEMORY + 1,
            ..Limits::default()
        },
        Limits {
            vm_steps: MAX_VM + 1,
            ..Limits::default()
        },
        Limits {
            vm_steps: 0,
            ..Limits::default()
        },
        Limits {
            duration: MAX_DURATION + Duration::from_secs(1),
            ..Limits::default()
        },
    ] {
        assert_eq!(
            error(run(&mut c, &[&token], &unit(0, 1.0), limits)),
            SearchError::InvalidRequest
        );
    }
    let oversized = vec![&token; MAX_SCAN + 1];
    assert_eq!(
        error(run(&mut c, &oversized, &unit(0, 1.0), Limits::default())),
        SearchError::InvalidRequest
    );
}

#[test]
fn cancellation_deadline_and_sql_work_never_return_partial_success() {
    let (mut c, tokens) = populated(500);
    let refs: Vec<_> = tokens.iter().collect();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        error(search(
            &mut c,
            &refs,
            &unit(0, 1.0),
            &"ab".repeat(32),
            Limits::default(),
            &cancelled,
            |_| Ok(())
        )),
        SearchError::Cancelled
    );
    for stop_at in [
        Boundary::Snapshot,
        Boundary::Scanned(17),
        Boundary::Scanned(500),
    ] {
        let token = CancellationToken::default();
        assert_eq!(
            error(search(
                &mut c,
                &refs,
                &unit(0, 1.0),
                &"ab".repeat(32),
                Limits::default(),
                &token,
                |at| {
                    if at == stop_at {
                        token.cancel();
                    }
                    Ok(())
                }
            )),
            SearchError::Cancelled
        );
    }
    assert!(c.is_autocommit());
    let limit = Limits {
        duration: Duration::from_millis(50),
        ..Limits::default()
    };
    assert_eq!(
        error(search(
            &mut c,
            &refs,
            &unit(0, 1.0),
            &"ab".repeat(32),
            limit,
            &CancellationToken::default(),
            |at| {
                if at == Boundary::Snapshot {
                    std::thread::sleep(Duration::from_millis(60));
                }
                Ok(())
            }
        )),
        SearchError::Deadline
    );
    assert_eq!(
        error(run(
            &mut c,
            &refs,
            &unit(0, 1.0),
            Limits {
                vm_steps: 100,
                ..Limits::default()
            }
        )),
        SearchError::SqlWorkLimit
    );
    assert!(c.is_autocommit());
    assert_eq!(
        run(&mut c, &refs, &unit(0, 1.0), Limits::default())
            .unwrap()
            .scanned,
        500
    );
}

#[test]
fn scan_limit_and_memory_limit_are_explicit_and_heap_never_exceeds_k() {
    let (mut c, tokens) = populated(1500);
    let refs: Vec<_> = tokens.iter().collect();
    for scan in [0, 1, 1499] {
        assert_eq!(
            error(run(
                &mut c,
                &refs,
                &unit(0, 1.0),
                Limits {
                    scan,
                    ..Limits::default()
                }
            )),
            SearchError::ScanLimit
        );
    }
    assert_eq!(
        error(run(
            &mut c,
            &refs,
            &unit(0, 1.0),
            Limits {
                memory: 1024,
                ..Limits::default()
            }
        )),
        SearchError::MemoryLimit
    );
    for k in [1, 10, 100] {
        let r = run(
            &mut c,
            &refs,
            &unit(0, 1.0),
            Limits {
                k,
                scan: 1500,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(r.hits.len(), k);
        assert_eq!(r.peak_candidates, k);
        assert!(r.reserved_bytes <= MAX_SEARCH_MEMORY);
        assert!(r.borrowed_evidence_bytes <= MAX_EVIDENCE_MEMORY);
    }
}

#[test]
fn twenty_thousand_vector_scan_is_bounded() {
    let (mut c, tokens) = populated(MAX_SCAN);
    let refs: Vec<_> = tokens.iter().collect();
    let r = run(
        &mut c,
        &refs,
        &vector(100),
        Limits {
            k: 100,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(r.scanned, MAX_SCAN);
    assert_eq!(r.peak_candidates, 100);
    assert_eq!((r.hits[0].file_id, r.hits[0].ordinal), (1, 100));
    assert!((r.hits[0].score - 1.0).abs() < 1e-12);
    assert!(r.reserved_bytes < 2 * 1024 * 1024);
    // One more valid published row is not permitted by D.4; directly insert an
    // extra corrupt row here to prove scan exhaustion cannot report exact success.
    c.execute("INSERT INTO embedding_chunks(set_id,ordinal,location_kind,location_data,location_version,text_digest,vector) SELECT set_id,500,location_kind,location_data,location_version,text_digest,vector FROM embedding_chunks WHERE id=(SELECT max(id) FROM embedding_chunks)",[]).unwrap();
    assert_eq!(
        error(run(&mut c, &refs, &vector(100), Limits::default())),
        SearchError::ScanLimit
    );
}

// Process memory samples are taken outside timed scans. They include the SQLite
// database, receipts, allocator and test executable; they are not logical leases
// or a continuously sampled peak. No additional Windows dependency is needed.
#[cfg(windows)]
fn process_memory() -> String {
    use std::os::windows::process::CommandExt;
    let output=std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .args(["-NoProfile","-Command",&format!("$p=Get-Process -Id {}; Write-Output \"$($p.WorkingSet64),$($p.PrivateMemorySize64)\"",std::process::id())])
        .output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
#[cfg(not(windows))]
fn process_memory() -> String {
    "not-sampled-on-this-platform".into()
}

#[test]
#[ignore = "opt-in preliminary synthetic scan measurements, not D.8 acceptance"]
fn preliminary_scan_measurement() {
    for n in [1000, 5000, 20000] {
        let (mut c, tokens) = populated(n);
        let refs: Vec<_> = tokens.iter().collect();
        let pages: i64 = c
            .pragma_query_value(None, "page_count", |r| r.get(0))
            .unwrap();
        let page_size: i64 = c
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        for k in [10, 100] {
            let limits = Limits {
                k,
                ..Limits::default()
            };
            run(&mut c, &refs, &vector(321), limits).unwrap();
            let before = process_memory();
            for iteration in 0..3 {
                let q = vector(321 + iteration);
                let start = Instant::now();
                let r = run(&mut c, &refs, &q, limits).unwrap();
                let micros = start.elapsed().as_micros();
                println!(
                    "SCAN n={n} k={k} run={iteration} us={micros} reserved={} evidence={} peak_heap={} sqlite_pages_bytes={}",
                    r.reserved_bytes,
                    r.borrowed_evidence_bytes,
                    r.peak_candidates,
                    pages * page_size
                );
            }
            println!(
                "MEMORY n={n} k={k} before_working_private={before} after_working_private={}",
                process_memory()
            );
        }
    }
}
