use super::*;
use crate::migrations;
use recalldesk_inference::ResourceLedgerLimits;

fn policy() -> Policy {
    Policy::synthetic(ResourceLedger::new(ResourceLedgerLimits::default()).unwrap()).unwrap()
}
fn initialize(c: &mut Connection) -> Header {
    super::super::tests::initialize(c);
    migrations::migrate_semantic_evidence(c).unwrap();
    c.execute("DELETE FROM content_segments", []).unwrap();
    let long = "hello world ".repeat(150);
    let texts = [
        ("heading", SourceLocation::Heading { index: 1, level: 1 }),
        (
            "hello world a b hello world",
            SourceLocation::Paragraph { index: 2 },
        ),
        (long.as_str(), SourceLocation::Paragraph { index: 3 }),
    ];
    let mut e = ExtractionResult {
        job_id: JobId(17),
        state: ExtractionState::Completed,
        segments: Vec::new(),
        warnings: vec![],
        statistics: ExtractionStatistics {
            input_bytes: 12,
            output_text_bytes: 0,
            segment_count: 0,
            elapsed_ms: 1,
        },
        failure: None,
        text_metadata: Some(TextMetadata {
            encoding: DetectedEncoding::Utf8,
            language: SourceLanguage::Markdown,
        }),
        pdf_metadata: None,
        document_parts: vec![],
        parser_identity: Some("synthetic-parser/1".into()),
        worksheets: vec![],
        presentation_slides: vec![],
    };
    for (ordinal, (text, location)) in texts.iter().enumerate() {
        let (_, encoded) = encode_synthetic_inline_location(location).unwrap();
        let kind = if ordinal == 0 { "heading" } else { "paragraph" };
        c.execute("INSERT INTO content_segments(source_id,ordinal,text,location_kind,location_data,location_version) VALUES(1,?1,?2,?3,?4,1)",params![ordinal as i64,text,kind,encoded]).unwrap();
        e.segments.push(TextSegment {
            kind: SegmentKind::Paragraph,
            location: location.clone(),
            text: (*text).into(),
        });
    }
    // Native path remains the tagged OS identity, never a display path.
    c.execute(
        "UPDATE files SET path=?1 WHERE id=1",
        [crate::encode_native_path(std::path::Path::new(
            "synthetic/owned.txt",
        ))],
    )
    .unwrap();
    Header::from_extraction(&e, "synthetic-extraction/1").unwrap()
}
fn setup() -> (Connection, Policy, Header) {
    let mut c = Connection::open_in_memory().unwrap();
    let h = initialize(&mut c);
    let p = policy();
    p.install(&mut c, &CancellationToken::default()).unwrap();
    (c, p, h)
}
fn make_claim(c: &mut Connection, p: &Policy, h: &Header) -> DurableClaim {
    claim(
        c,
        p,
        1,
        1,
        digest(b"synthetic source bytes"),
        h,
        &CancellationToken::default(),
    )
    .unwrap()
}
fn vectors(claim: &DurableClaim) -> Vec<Vec<u8>> {
    (0..claim.receipt.chunks.len())
        .map(|i| {
            let mut v = [0.; 384];
            v[i % 384] = 1.;
            vector_codec::encode(&v).unwrap().to_vec()
        })
        .collect()
}
fn publish_ok(c: &mut Connection, p: &Policy, claim: &DurableClaim) {
    publish(
        c,
        claim,
        &vectors(claim),
        p,
        &CancellationToken::default(),
        |_| Ok(()),
    )
    .unwrap();
}
fn query() -> [f32; 384] {
    let mut q = [0.; 384];
    q[0] = 1.;
    q
}
fn read(c: &mut Connection, p: &Policy) -> Result<Search> {
    search(
        c,
        p,
        &query(),
        10,
        128 * 1024 * 1024,
        &CancellationToken::default(),
        |_| Ok(()),
    )
}

#[test]
fn durable_publication_reconstruction_is_deterministic() {
    let (mut c, p, h) = setup();
    let claim = make_claim(&mut c, &p, &h);
    assert!(claim.receipt.chunks.len() > 2);
    publish_ok(&mut c, &p, &claim);
    let first = read(&mut c, &p).unwrap();
    let second = read(&mut c, &p).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.scanned, claim.receipt.chunks.len());
    for hit in first.hits {
        assert_eq!(hit.revision, claim.receipt.revision);
        assert_eq!(hit.chunk, claim.receipt.chunks[hit.ordinal].id);
    }
}

#[test]
fn disposable_database_close_reopen_discards_all_receipts_and_policy() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("durable-synthetic.sqlite");
    let before = {
        let mut c = Connection::open(&path).unwrap();
        let h = initialize(&mut c);
        let p = policy();
        p.install(&mut c, &CancellationToken::default()).unwrap();
        let claim = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &claim);
        let result = read(&mut c, &p).unwrap();
        drop(claim);
        drop(h);
        drop(p);
        c.close().unwrap();
        result
    };
    assert!(std::fs::metadata(&path).unwrap().len() > 0);
    let mut reopened = Connection::open(&path).unwrap();
    reopened
        .execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY")
        .unwrap();
    // Fresh authority, tokenizer and ledger. No initialize, migration backfill,
    // install, claim, original extraction, vector buffer or receipt catalog.
    let fresh = policy();
    let after = read(&mut reopened, &fresh).unwrap();
    assert_eq!(before, after);
    assert!(after.scanned > 2);
    let revision = after.hits[0].revision;
    reopened.close().unwrap();
    let mut second = Connection::open(&path).unwrap();
    assert_eq!(
        read(&mut second, &policy()).unwrap().hits[0].revision,
        revision
    );
}

/// Corruption tests intentionally remove immutability guards on DISPOSABLE
/// databases. They test readers independently of SQL's shape/transition checks;
/// they do not imply authenticity against an attacker who rewrites all evidence.
fn permit_corruption(c: &Connection) {
    c.execute_batch(
        "DROP TRIGGER semantic_receipt_immutable;
        DROP TRIGGER semantic_chunk_evidence_immutable;
        DROP TRIGGER semantic_evidenced_chunk_immutable;
        DROP TRIGGER semantic_evidenced_set_immutable;
        DROP TRIGGER semantic_published_chunk_delete;
        DROP TRIGGER semantic_published_receipt_delete;
        DROP TRIGGER semantic_published_chunk_evidence_delete;
        PRAGMA ignore_check_constraints=ON",
    )
    .unwrap();
}
fn corrupt_and_reject(sql: &str) {
    let (mut c, p, h) = setup();
    let claim = make_claim(&mut c, &p, &h);
    publish_ok(&mut c, &p, &claim);
    drop(claim);
    permit_corruption(&c);
    c.execute_batch(sql).unwrap();
    assert!(read(&mut c, &p).is_err(), "accepted {sql}");
    assert!(c.is_autocommit());
    assert_eq!(p.ledger.snapshot().unwrap().current_total.0, 1);
}

#[test]
fn missing_receipts_chunks_and_complete_publications_fail_closed() {
    for sql in [
        "DELETE FROM semantic_receipts",
        "DELETE FROM semantic_chunk_evidence WHERE chunk_row_id=(SELECT min(chunk_row_id) FROM semantic_chunk_evidence)",
        "DELETE FROM embedding_chunks WHERE ordinal=0",
        "DELETE FROM embedding_sets",
    ] {
        corrupt_and_reject(sql);
    }
}

#[test]
fn incorrect_expected_counts_noncontiguous_ordinals_and_duplicate_ids_reject() {
    for sql in [
        "UPDATE semantic_receipts SET expected_chunks=expected_chunks+1",
        "UPDATE semantic_receipts SET expected_chunks=expected_chunks-1",
        "UPDATE embedding_chunks SET ordinal=90 WHERE ordinal=0",
        "UPDATE semantic_chunk_evidence SET chunk_id=(SELECT chunk_id FROM semantic_chunk_evidence ORDER BY chunk_row_id LIMIT 1)",
    ] {
        corrupt_and_reject(sql);
    }
}

#[test]
fn modified_identity_inputs_and_all_digest_bindings_reject() {
    for sql in [
        "UPDATE semantic_receipts SET document_revision_id=zeroblob(32)",
        "UPDATE semantic_receipts SET native_path_digest=zeroblob(32)",
        "UPDATE semantic_receipts SET extraction_rows_digest=zeroblob(32)",
        "UPDATE semantic_chunk_evidence SET chunk_id=zeroblob(32)",
        "UPDATE semantic_chunk_evidence SET input_sha256=zeroblob(32)",
        "UPDATE semantic_chunk_evidence SET vector_sha256=zeroblob(32)",
        "UPDATE embedding_chunks SET text_digest=zeroblob(32)",
        "UPDATE embedding_sets SET source_byte_digest=zeroblob(32)",
        "UPDATE embedding_sets SET extraction_content_digest=zeroblob(32)",
        "UPDATE embedding_sets SET extraction_validation_identity='unknown-validator/1'",
        "UPDATE content_segments SET text='modified source text' WHERE ordinal=1",
        "UPDATE content_sources SET parser_identity='changed-parser/1'",
        "UPDATE files SET path=x'01570100' WHERE id=1",
    ] {
        corrupt_and_reject(sql);
    }
}

#[test]
fn modified_header_and_typed_provenance_reject_even_with_valid_framing() {
    for variant in 0..5 {
        let (mut c, p, h) = setup();
        let claim = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &claim);
        permit_corruption(&c);
        if variant < 3 {
            let mut header = h.clone();
            match variant {
                0 => header.parser = Some("changed-parser/1".into()),
                1 => header.extraction_revision = "changed-revision/1".into(),
                _ => header.warnings.push(ExtractionWarning {
                    kind: ExtractionWarningKind::UnsupportedPdfFeature,
                    message: "full warning text".into(),
                }),
            }
            c.execute(
                "UPDATE semantic_receipts SET revision_evidence=?1",
                [header.encode().unwrap()],
            )
            .unwrap();
        } else {
            let bytes: Vec<u8> = c
                .query_row(
                    "SELECT location_data FROM embedding_chunks WHERE ordinal=0",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let mut provenance = Provenance::decode(&bytes).unwrap();
            if variant == 3 {
                provenance.elided = !provenance.elided;
            } else {
                provenance.spans[0].1 += 1;
            }
            c.execute(
                "UPDATE embedding_chunks SET location_data=?1 WHERE ordinal=0",
                [provenance.encode().unwrap()],
            )
            .unwrap();
        }
        assert!(read(&mut c, &p).is_err(), "variant {variant}");
    }
}

#[test]
fn every_vector_is_d3_validated_and_wire_digest_checked() {
    for variant in 0..4 {
        let (mut c, p, h) = setup();
        let claim = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &claim);
        permit_corruption(&c);
        let mut bytes = vec![0; vector_codec::BYTE_LENGTH];
        match variant {
            0 => bytes[..4].copy_from_slice(&f32::NAN.to_le_bytes()),
            1 => {}
            3 => {
                bytes.truncate(vector_codec::BYTE_LENGTH - 4);
            }
            _ => bytes[100..104].copy_from_slice(&1f32.to_le_bytes()),
        }
        c.execute(
            "UPDATE embedding_chunks SET vector=?1 WHERE ordinal=0",
            [&bytes],
        )
        .unwrap();
        if variant < 2 {
            // Matching checksum cannot excuse malformed vector values.
            c.execute("UPDATE semantic_chunk_evidence SET vector_sha256=?1 WHERE chunk_row_id=(SELECT id FROM embedding_chunks WHERE ordinal=0)",[digest(&bytes)]).unwrap();
        }
        assert!(read(&mut c, &p).is_err());
    }
}

#[test]
fn strict_versions_framing_and_legacy_prefix_only_payloads_reject() {
    for variant in 0..7 {
        let (mut c, p, h) = setup();
        let claim = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &claim);
        permit_corruption(&c);
        let mut bytes = h.encode().unwrap();
        match variant {
            0 => bytes[20] = 2,      // canonical schema version
            1 => bytes.truncate(58), // migration-C frame-only fixture is not a receipt
            2 => bytes.push(0),
            3 => {
                let n = bytes.len();
                bytes.truncate(n - 1);
            }
            4 => bytes[60] = 255, // framed payload length
            5 => {
                c.execute("UPDATE semantic_receipts SET receipt_version=2", [])
                    .unwrap();
            }
            _ => {
                bytes = encoding::frame(
                    b"semantic-revision-evidence",
                    br#"{"profile":"x","profile":"x"}"#,
                )
            }
        }
        c.execute("UPDATE semantic_receipts SET revision_evidence=?1", [bytes])
            .unwrap();
        assert!(read(&mut c, &p).is_err(), "variant {variant}");
    }
    let (mut c, p, h) = setup();
    let claim = make_claim(&mut c, &p, &h);
    publish_ok(&mut c, &p, &claim);
    let mut bytes = p.descriptor.clone();
    bytes.push(0);
    c.execute(
        "UPDATE semantic_control SET policy_epoch=policy_epoch+1,descriptor=?1",
        [bytes],
    )
    .unwrap();
    assert!(read(&mut c, &p).is_err());
}

#[test]
fn stale_generations_epochs_and_source_authorization_reject() {
    for sql in [
        "UPDATE semantic_generations SET generation=(SELECT generation_high_water+1 FROM semantic_control)",
        "UPDATE semantic_control SET policy_epoch=policy_epoch+1",
        "UPDATE roots SET enabled=0",
        "UPDATE content_claims SET generation=generation+1",
        "UPDATE memberships SET last_session_id=2", // new, independently valid session
        "UPDATE files SET size=size+1",
    ] {
        let (mut c, p, h) = setup();
        let claim = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &claim);
        c.execute(
            "INSERT INTO sessions(id,root_id,state) VALUES(2,1,'completed')",
            [],
        )
        .unwrap();
        c.execute_batch(sql).unwrap();
        assert!(read(&mut c, &p).is_err(), "accepted {sql}");
    }
    let (mut c, p, h) = setup();
    let old = make_claim(&mut c, &p, &h);
    p.install(&mut c, &CancellationToken::default()).unwrap(); // A -> A still changes era
    assert_eq!(
        publish(
            &mut c,
            &old,
            &vectors(&old),
            &p,
            &CancellationToken::default(),
            |_| Ok(())
        ),
        Err(PublicationError::Incompatible)
    );
}

#[test]
fn compatibility_reversal_does_not_resurrect_old_receipts_or_claims() {
    let (mut c, policy_a, header) = setup();
    let old = make_claim(&mut c, &policy_a, &header);
    publish_ok(&mut c, &policy_a, &old);

    let mut policy_b = policy();
    policy_b
        .model
        .identity
        .immutable_revision
        .push_str("-alternate");
    policy_b.descriptor = Descriptor::new(&policy_b.model, policy_b.config)
        .encode()
        .unwrap();
    policy_b.compatibility = compatibility(&policy_b.model, policy_b.config).unwrap();
    policy_b
        .install(&mut c, &CancellationToken::default())
        .unwrap();
    assert!(read(&mut c, &policy_b).is_err());

    policy_a
        .install(&mut c, &CancellationToken::default())
        .unwrap();
    assert!(read(&mut c, &policy_a).is_err());
    assert!(
        publish(
            &mut c,
            &old,
            &vectors(&old),
            &policy_a,
            &CancellationToken::default(),
            |_| Ok(())
        )
        .is_err()
    );

    let fresh = make_claim(&mut c, &policy_a, &header);
    publish_ok(&mut c, &policy_a, &fresh);
    assert!(read(&mut c, &policy_a).is_ok());
}

#[test]
fn legacy_migration_five_rows_never_gain_receipts() {
    let mut c = Connection::open_in_memory().unwrap();
    super::super::tests::initialize(&mut c);
    let d = super::super::tests::document(&c);
    let result = super::super::tests::result(&d);
    let old = super::super::claim(&mut c, d, &CancellationToken::default()).unwrap();
    super::super::publish(
        &mut c,
        &old,
        &result,
        &CancellationToken::default(),
        |_, _| Ok(()),
    )
    .unwrap();
    migrations::migrate_semantic_evidence(&mut c).unwrap();
    let p = policy();
    p.install(&mut c, &CancellationToken::default()).unwrap();
    assert!(read(&mut c, &p).is_err());
    assert_eq!(
        c.query_row("SELECT count(*) FROM semantic_receipts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn aggregate_admission_precedes_decoding_and_releases_all_leases() {
    let (mut c, p, h) = setup();
    let claim = make_claim(&mut c, &p, &h);
    publish_ok(&mut c, &p, &claim);
    drop(claim);
    let required = read(&mut c, &p).unwrap().reserved;
    let mut admitted = false;
    assert_eq!(
        search(
            &mut c,
            &p,
            &query(),
            10,
            required - 1,
            &CancellationToken::default(),
            |b| {
                admitted |= b == Boundary::Admitted;
                Ok(())
            }
        ),
        Err(PublicationError::ResourceLimit)
    );
    assert!(!admitted);
    let blocker = p
        .ledger
        .reserve(ResourceAmounts::ZERO.with(
            ResourceCategory::RetainedResults,
            ResourceBytes(128 * 1024 * 1024),
        ))
        .unwrap();
    assert_eq!(read(&mut c, &p), Err(PublicationError::ResourceLimit));
    drop(blocker);
    assert_eq!(p.ledger.snapshot().unwrap().current_total.0, 1);
    permit_corruption(&c);
    c.execute(
        "UPDATE embedding_chunks SET location_data=zeroblob(34000000) WHERE ordinal=0",
        [],
    )
    .unwrap();
    let mut decoded = false;
    assert_eq!(
        search(
            &mut c,
            &p,
            &query(),
            10,
            usize::MAX,
            &CancellationToken::default(),
            |b| {
                decoded |= b == Boundary::Decoding;
                Ok(())
            }
        ),
        Err(PublicationError::ResourceLimit)
    );
    assert!(!decoded);
    assert_eq!(p.ledger.snapshot().unwrap().current_total.0, 1);
}

#[test]
fn cancellation_during_decode_reconstruction_and_vector_validation_is_clean() {
    for target in [
        Boundary::Decoding,
        Boundary::DecodedBytes(256),
        Boundary::Reconstructing(0),
        Boundary::Reconstructing(1),
        Boundary::VectorDecoded(0),
    ] {
        let (mut c, p, h) = setup();
        let claim = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &claim);
        drop(claim);
        let cancel = CancellationToken::default();
        let result = search(&mut c, &p, &query(), 10, 128 * 1024 * 1024, &cancel, |b| {
            if b == target {
                cancel.cancel();
            }
            Ok(())
        });
        assert_eq!(result, Err(PublicationError::Cancelled));
        assert!(c.is_autocommit());
        assert_eq!(p.ledger.snapshot().unwrap().current_total.0, 1);
        assert!(read(&mut c, &p).is_ok());
    }
}

fn semantic_rows(c: &Connection) -> Vec<Vec<rusqlite::types::Value>> {
    [
        "semantic_generations",
        "semantic_control",
        "semantic_file_state",
        "embedding_sets",
        "embedding_chunks",
        "semantic_receipts",
        "semantic_chunk_evidence",
    ]
    .iter()
    .flat_map(|t| {
        let mut s = c.prepare(&format!("SELECT * FROM {t} ORDER BY 1")).unwrap();
        let columns = s.column_count();
        s.query_map([], |r| {
            (0..columns)
                .map(|i| r.get(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect::<Vec<_>>()
    })
    .collect()
}

#[test]
fn evidence_insertion_failures_and_cancellation_roll_back_every_publication_row() {
    for target in [
        Boundary::SetInserted,
        Boundary::ReceiptInserted,
        Boundary::ChunkInserted(0),
        Boundary::EvidenceInserted(0),
        Boundary::EvidenceInserted(1),
        Boundary::Published,
    ] {
        let (mut c, p, h) = setup();
        let old = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &old);
        drop(old);
        let new = make_claim(&mut c, &p, &h);
        let before = semantic_rows(&c);
        let result = publish(
            &mut c,
            &new,
            &vectors(&new),
            &p,
            &CancellationToken::default(),
            |b| {
                if b == target {
                    Err(PublicationError::Injected)
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result, Err(PublicationError::Injected));
        assert_eq!(semantic_rows(&c), before);
        assert!(read(&mut c, &p).is_err()); // retained old bytes are stale
        let cancel = CancellationToken::default();
        assert_eq!(
            publish(&mut c, &new, &vectors(&new), &p, &cancel, |b| {
                if b == target {
                    cancel.cancel();
                }
                Ok(())
            }),
            Err(PublicationError::Cancelled)
        );
        assert_eq!(semantic_rows(&c), before);
        assert!(c.is_autocommit());
        publish_ok(&mut c, &p, &new);
        assert!(read(&mut c, &p).is_ok());
    }
}

#[test]
fn separate_connection_reader_never_mixes_publications() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("wal-synthetic.sqlite");
    let mut writer = Connection::open(&path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    let h = initialize(&mut writer);
    let p = policy();
    p.install(&mut writer, &CancellationToken::default())
        .unwrap();
    let first = make_claim(&mut writer, &p, &h);
    publish_ok(&mut writer, &p, &first);
    let before = read(&mut writer, &p).unwrap();
    let mut reader = Connection::open(&path).unwrap();
    let mut replacement = None;
    let during = search(
        &mut reader,
        &p,
        &query(),
        10,
        128 * 1024 * 1024,
        &CancellationToken::default(),
        |b| {
            if b == Boundary::Snapshot {
                let claim = make_claim(&mut writer, &p, &h);
                let mut values = vectors(&claim);
                values.rotate_left(1);
                publish(
                    &mut writer,
                    &claim,
                    &values,
                    &p,
                    &CancellationToken::default(),
                    |_| Ok(()),
                )
                .unwrap();
                replacement = Some(claim);
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(before, during);
    let after = read(&mut reader, &p).unwrap();
    assert_ne!(before.hits, after.hits);
    assert!(replacement.is_some());
}

#[test]
fn separate_connection_revocation_preserves_only_the_pinned_old_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("revoke-synthetic.sqlite");
    let mut writer = Connection::open(&path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    let h = initialize(&mut writer);
    let p = policy();
    p.install(&mut writer, &CancellationToken::default())
        .unwrap();
    let claim = make_claim(&mut writer, &p, &h);
    publish_ok(&mut writer, &p, &claim);
    let mut reader = Connection::open(&path).unwrap();
    let before = read(&mut reader, &p).unwrap();
    let during = search(
        &mut reader,
        &p,
        &query(),
        10,
        128 * 1024 * 1024,
        &CancellationToken::default(),
        |boundary| {
            if boundary == Boundary::Snapshot {
                let tx = writer.transaction().unwrap();
                crate::semantic_events::invalidate_root(&tx, 1).unwrap();
                tx.execute("UPDATE roots SET enabled=0 WHERE id=1", [])
                    .unwrap();
                tx.commit().unwrap();
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(during, before);
    assert_eq!(
        writer
            .query_row("SELECT count(*) FROM semantic_receipts", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(read(&mut reader, &p).map_or(true, |result| result.hits.is_empty()));
    assert!(
        publish(
            &mut writer,
            &claim,
            &vectors(&claim),
            &p,
            &CancellationToken::default(),
            |_| Ok(())
        )
        .is_err()
    );
}

#[test]
fn separate_connections_publish_and_revoke_while_search_keeps_one_old_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("publish-revoke-search.sqlite");
    let mut writer = Connection::open(&path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    let header = initialize(&mut writer);
    let policy = policy();
    policy
        .install(&mut writer, &CancellationToken::default())
        .unwrap();
    let first = make_claim(&mut writer, &policy, &header);
    publish_ok(&mut writer, &policy, &first);

    let mut reader = Connection::open(&path).unwrap();
    let mut revoker = Connection::open(&path).unwrap();
    let before = read(&mut reader, &policy).unwrap();
    let mut replacement = None;
    let during = search(
        &mut reader,
        &policy,
        &query(),
        10,
        128 * 1024 * 1024,
        &CancellationToken::default(),
        |boundary| {
            if boundary == Boundary::Snapshot {
                let claim = make_claim(&mut writer, &policy, &header);
                publish_ok(&mut writer, &policy, &claim);
                let tx = revoker.transaction().unwrap();
                crate::semantic_events::invalidate_root(&tx, 1).unwrap();
                tx.execute("UPDATE roots SET enabled=0 WHERE id=1", [])
                    .unwrap();
                tx.commit().unwrap();
                replacement = Some(claim);
            }
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(during, before);
    assert!(read(&mut reader, &policy).map_or(true, |result| result.hits.is_empty()));
    for claim in [Some(&first), replacement.as_ref()].into_iter().flatten() {
        assert!(
            publish(
                &mut writer,
                claim,
                &vectors(claim),
                &policy,
                &CancellationToken::default(),
                |_| Ok(())
            )
            .is_err()
        );
    }
}

#[test]
fn separate_connection_cannot_observe_uncommitted_receipt_or_rollback() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rollback-synthetic.sqlite");
    let mut writer = Connection::open(&path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    let h = initialize(&mut writer);
    let p = policy();
    p.install(&mut writer, &CancellationToken::default())
        .unwrap();
    let claim = make_claim(&mut writer, &p, &h);
    let mut reader = Connection::open(&path).unwrap();
    let failed = publish(
        &mut writer,
        &claim,
        &vectors(&claim),
        &p,
        &CancellationToken::default(),
        |b| {
            if b == Boundary::EvidenceInserted(0) {
                assert_eq!(
                    reader
                        .query_row("SELECT count(*) FROM semantic_receipts", [], |r| r
                            .get::<_, i64>(0))
                        .unwrap(),
                    0
                );
                assert!(read(&mut reader, &p).is_err());
                return Err(PublicationError::Injected);
            }
            Ok(())
        },
    );
    assert_eq!(failed, Err(PublicationError::Injected));
    assert!(read(&mut reader, &p).is_err());
    publish_ok(&mut writer, &p, &claim);
    assert!(read(&mut reader, &p).is_ok());
}

#[test]
fn interrupted_claims_require_fresh_authorized_retry_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("claim-synthetic.sqlite");
    let (generation, header) = {
        let mut c = Connection::open(&path).unwrap();
        let h = initialize(&mut c);
        let p = policy();
        p.install(&mut c, &CancellationToken::default()).unwrap();
        let claim = make_claim(&mut c, &p, &h);
        let generation = claim.generation;
        drop(claim);
        drop(p);
        c.close().unwrap();
        (generation, h)
    };
    let mut c = Connection::open(&path).unwrap();
    c.execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY")
        .unwrap();
    let p = policy();
    assert_eq!(read(&mut c, &p), Err(PublicationError::StaleOrUnauthorized));
    // Only a new synthetic-authority claim can retry; no decode returns a Claim.
    let retry = make_claim(&mut c, &p, &header);
    assert!(retry.generation > generation);
    publish_ok(&mut c, &p, &retry);
    assert!(read(&mut c, &p).is_ok());
    assert!(
        publish(
            &mut c,
            &retry,
            &vectors(&retry),
            &p,
            &CancellationToken::default(),
            |_| Ok(())
        )
        .is_err()
    );
}

#[test]
fn database_owner_reopen_atomically_abandons_interrupted_claim() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("owner-recovery.sqlite");
    let old = {
        let mut c = Connection::open(&path).unwrap();
        let h = initialize(&mut c);
        let p = policy();
        p.install(&mut c, &CancellationToken::default()).unwrap();
        let claim = make_claim(&mut c, &p, &h);
        claim.generation
    };
    let db = crate::Database::open(&path, crate::DatabaseOptions::default()).unwrap();
    let (generation, phase, watermark): (i64, String, i64) = db.conn.query_row(
        "SELECT g.generation,f.phase,f.invalidated_through FROM semantic_generations g JOIN semantic_file_state f ON f.file_id=g.file_id WHERE g.file_id=1",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).unwrap();
    assert!(generation > old);
    assert_eq!(phase, "invalidated");
    assert_eq!(watermark, generation);
    drop(db);
    let db = crate::Database::open(&path, crate::DatabaseOptions::default()).unwrap();
    assert_eq!(
        db.conn
            .query_row(
                "SELECT generation FROM semantic_generations WHERE file_id=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        generation
    );
}

#[test]
fn overlapping_root_revocation_preserves_other_roots_receipt() {
    let (mut c, p, h) = setup();
    let claim = make_claim(&mut c, &p, &h);
    publish_ok(&mut c, &p, &claim);
    c.execute_batch(
        "INSERT INTO roots VALUES(2,x'09','second',1,0,1);
        INSERT INTO sessions(id,root_id,state) VALUES(2,2,'completed');
        INSERT INTO memberships VALUES(2,1,2);",
    )
    .unwrap();
    let before: i64 = c
        .query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let tx = c.transaction().unwrap();
    crate::semantic_events::invalidate_root(&tx, 2).unwrap();
    tx.execute("UPDATE roots SET enabled=0 WHERE id=2", [])
        .unwrap();
    tx.commit().unwrap();
    assert_eq!(
        c.query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        before
    );
    assert!(!read(&mut c, &p).unwrap().hits.is_empty());
    let tx = c.transaction().unwrap();
    crate::semantic_events::invalidate_root(&tx, 1).unwrap();
    tx.execute("UPDATE roots SET enabled=0 WHERE id=1", [])
        .unwrap();
    tx.commit().unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM semantic_receipts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        c.query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap()
            > before
    );
    let revoked_generation: i64 = c
        .query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let tx = c.transaction().unwrap();
    crate::semantic_events::invalidate_root(&tx, 1).unwrap();
    tx.execute("UPDATE roots SET enabled=1 WHERE id=1", [])
        .unwrap();
    tx.commit().unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM semantic_receipts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        c.query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap()
            > revoked_generation
    );
}

#[test]
fn aggregate_budget_covers_multiple_individually_admissible_documents() {
    let (mut c, p, h) = setup();
    let first = make_claim(&mut c, &p, &h);
    publish_ok(&mut c, &p, &first);
    drop(first);
    let one = read(&mut c, &p).unwrap().reserved;
    c.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,modified_s,modified_ns,kind,hidden,read_only) SELECT 2,?1,display_path,filename,display_filename,search_filename,size,modified_s,modified_ns,kind,hidden,read_only FROM files WHERE id=1",[crate::encode_native_path(std::path::Path::new("synthetic/second.txt"))]).unwrap();
    c.execute_batch("INSERT INTO memberships VALUES(1,2,1);
        INSERT INTO content_claims VALUES(2,1);
        INSERT INTO content_sources SELECT 2,2,root_id,session_id,observation_id,source_size,modified_s,modified_ns,state,parser_identity,warning_summary FROM content_sources WHERE id=1;
        INSERT INTO content_segments(source_id,ordinal,text,location_kind,location_data,location_version) SELECT 2,ordinal,text,location_kind,location_data,location_version FROM content_segments WHERE source_id=1").unwrap();
    let second = claim(
        &mut c,
        &p,
        2,
        1,
        digest(b"hello world!"),
        &h,
        &CancellationToken::default(),
    )
    .unwrap();
    publish_ok(&mut c, &p, &second);
    drop(second);
    assert!(read(&mut c, &p).unwrap().reserved > one);
    let mut decoding = false;
    assert_eq!(
        search(
            &mut c,
            &p,
            &query(),
            10,
            one,
            &CancellationToken::default(),
            |b| {
                decoding |= b == Boundary::Decoding;
                Ok(())
            }
        ),
        Err(PublicationError::ResourceLimit)
    );
    assert!(!decoding);
    assert_eq!(p.ledger.snapshot().unwrap().current_total.0, 1);
}

#[test]
fn sql_failures_at_both_sidecar_insertions_restore_the_previous_bytes() {
    for (table, trigger) in [
        ("semantic_receipts", "fail_receipt"),
        ("semantic_chunk_evidence", "fail_chunk_evidence"),
    ] {
        let (mut c, p, h) = setup();
        let first = make_claim(&mut c, &p, &h);
        publish_ok(&mut c, &p, &first);
        drop(first);
        let retry = make_claim(&mut c, &p, &h);
        let before = semantic_rows(&c);
        c.execute_batch(&format!("CREATE TRIGGER {trigger} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT,'injected sidecar failure'); END")).unwrap();
        assert_eq!(
            publish(
                &mut c,
                &retry,
                &vectors(&retry),
                &p,
                &CancellationToken::default(),
                |_| Ok(())
            ),
            Err(PublicationError::Sql(
                rusqlite::ErrorCode::ConstraintViolation
            ))
        );
        assert_eq!(semantic_rows(&c), before);
        assert!(c.is_autocommit());
        c.execute_batch(&format!("DROP TRIGGER {trigger}")).unwrap();
        publish_ok(&mut c, &p, &retry);
    }
}

#[test]
fn complete_optional_headers_and_full_ordered_warning_messages_round_trip() {
    let (mut c, p, mut h) = setup();
    h.parser = None;
    h.text_metadata = None;
    h.warnings = vec![
        ExtractionWarning {
            kind: ExtractionWarningKind::UnsupportedPdfFeature,
            message: "first full synthetic warning".into(),
        },
        ExtractionWarning {
            kind: ExtractionWarningKind::UnsupportedPdfFeature,
            message: "second full synthetic warning".into(),
        },
    ];
    let first = make_claim(&mut c, &p, &h);
    let revision = first.receipt.revision;
    publish_ok(&mut c, &p, &first);
    drop(first);
    assert_eq!(read(&mut c, &p).unwrap().hits[0].revision, revision);
    h.warnings.reverse();
    let next = make_claim(&mut c, &p, &h);
    assert_ne!(next.receipt.revision, revision);
    publish_ok(&mut c, &p, &next);
    assert_eq!(
        read(&mut c, &p).unwrap().hits[0].revision,
        next.receipt.revision
    );
}

#[test]
fn unsupported_profiles_and_oversized_per_record_evidence_are_not_adopted() {
    let (mut c, p, h) = setup();
    let claim = make_claim(&mut c, &p, &h);
    publish_ok(&mut c, &p, &claim);
    drop(claim);
    permit_corruption(&c);
    let mut oversized = h.encode().unwrap();
    oversized.resize(MAX_HEADER + 1, 0);
    c.execute(
        "UPDATE semantic_receipts SET revision_evidence=?1",
        [oversized],
    )
    .unwrap();
    assert_eq!(read(&mut c, &p), Err(PublicationError::ResourceLimit));
    let mut future = h.clone();
    future.schemas[0] = 2;
    assert!(future.encode().is_err());
    future = h;
    future.profile = "unavailable-rich-profile/1".into();
    assert!(future.encode().is_err());
    let mut overflowing = encoding::frame(b"semantic-revision-evidence", b"{}");
    overflowing[60..68].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(Header::decode(&overflowing).is_err());
}

#[test]
fn rich_format_metadata_is_rejected_instead_of_adopted_as_inline_text() {
    let (mut c, p, header) = setup();
    for rich in [
        {
            let mut h = header.clone();
            h.pdf_metadata = Some(PdfMetadata {
                total_pages: 1,
                processed_pages: 1,
                pages_with_text: 1,
                pages_without_text: 0,
                encrypted: false,
            });
            h
        },
        {
            let mut h = header.clone();
            h.parts.push(DocumentPartMetadata {
                id: DocumentPartId(1),
                kind: DocumentPartKind::Header,
                package_part: "word/header1.xml".into(),
                associations: vec![],
            });
            h
        },
        {
            let mut h = header.clone();
            h.worksheets.push(WorksheetMetadata {
                id: WorksheetId(1),
                name: "Sheet1".into(),
                workbook_ordinal: 0,
                package_part: "xl/worksheets/sheet1.xml".into(),
            });
            h
        },
        {
            let mut h = header.clone();
            h.slides.push(PresentationSlideMetadata {
                id: PresentationSlideId(1),
                presentation_ordinal: 0,
                package_part: "ppt/slides/slide1.xml".into(),
                notes_part: None,
            });
            h
        },
    ] {
        assert_eq!(rich.encode(), Err(PublicationError::InvalidDocument));
        let mut extraction = rich.extraction(1);
        extraction.segments = rich
            .kinds
            .iter()
            .enumerate()
            .map(|(ordinal, kind)| TextSegment {
                kind: *kind,
                location: SourceLocation::Paragraph {
                    index: ordinal as u32 + 1,
                },
                text: "inline".into(),
            })
            .collect();
        extraction.pdf_metadata = rich.pdf_metadata.clone();
        extraction.document_parts = rich.parts.clone();
        extraction.worksheets = rich.worksheets.clone();
        extraction.presentation_slides = rich.slides.clone();
        assert_eq!(
            Header::from_extraction(&extraction, "synthetic-extraction/1"),
            Err(PublicationError::InvalidDocument)
        );
    }

    let inline = make_claim(&mut c, &p, &header);
    publish_ok(&mut c, &p, &inline);
    assert!(read(&mut c, &p).is_ok());
}
