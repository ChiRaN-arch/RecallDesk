-- Migration 6 sidecars. No production semantic writer is enabled.
CREATE TABLE semantic_control(
    id INTEGER PRIMARY KEY CHECK(id=1),
    generation_high_water INTEGER NOT NULL
        CHECK(typeof(generation_high_water)='integer'
          AND generation_high_water>=0),
    policy_epoch INTEGER NOT NULL
        CHECK(typeof(policy_epoch)='integer' AND policy_epoch>=0),
    compatibility_identity TEXT,
    descriptor_version INTEGER,
    descriptor BLOB,
    CHECK(
      (compatibility_identity IS NULL AND descriptor_version IS NULL
        AND descriptor IS NULL)
      OR
      (typeof(compatibility_identity)='text'
        AND length(compatibility_identity)=64
        AND length(CAST(compatibility_identity AS BLOB))=64
        AND compatibility_identity NOT GLOB '*[^0-9a-f]*'
        AND typeof(descriptor_version)='integer' AND descriptor_version=1
        AND typeof(descriptor)='blob' AND length(descriptor) BETWEEN 66 AND 65536
        AND substr(descriptor,1,65)=x'526563616c6c4465736b2e4964656e746974790000010000210000000000000073656d616e7469632d636f6d7061746962696c6974792d64657363726970746f72')
    )
);
CREATE TABLE semantic_file_state(
    file_id INTEGER PRIMARY KEY
        REFERENCES semantic_generations(file_id) ON DELETE CASCADE,
    phase TEXT NOT NULL CHECK(phase IN ('invalidated','claimed','published')),
    invalidated_through INTEGER NOT NULL
        CHECK(typeof(invalidated_through)='integer' AND invalidated_through>=0),
    policy_epoch INTEGER NOT NULL
        CHECK(typeof(policy_epoch)='integer' AND policy_epoch>=0)
);
CREATE INDEX semantic_file_state_recovery
    ON semantic_file_state(phase,file_id);
CREATE TABLE semantic_receipts(
    set_id INTEGER PRIMARY KEY REFERENCES embedding_sets(id) ON DELETE CASCADE,
    receipt_version INTEGER NOT NULL
        CHECK(typeof(receipt_version)='integer' AND receipt_version=1),
    policy_epoch INTEGER NOT NULL
        CHECK(typeof(policy_epoch)='integer' AND policy_epoch>=0),
    document_revision_id BLOB NOT NULL
        CHECK(typeof(document_revision_id)='blob'
          AND length(document_revision_id)=32
          AND document_revision_id<>zeroblob(32)),
    native_path_digest BLOB NOT NULL
        CHECK(typeof(native_path_digest)='blob' AND length(native_path_digest)=32),
    extraction_rows_digest BLOB NOT NULL
        CHECK(typeof(extraction_rows_digest)='blob'
          AND length(extraction_rows_digest)=32),
    expected_chunks INTEGER NOT NULL
        CHECK(typeof(expected_chunks)='integer' AND expected_chunks BETWEEN 1 AND 1024),
    revision_evidence BLOB NOT NULL
        CHECK(typeof(revision_evidence)='blob'
          AND length(revision_evidence) BETWEEN 59 AND 2097152
          AND substr(revision_evidence,1,58)=x'526563616c6c4465736b2e4964656e7469747900000100001a0000000000000073656d616e7469632d7265766973696f6e2d65766964656e6365')
);
CREATE TABLE semantic_chunk_evidence(
    chunk_row_id INTEGER PRIMARY KEY
        REFERENCES embedding_chunks(id) ON DELETE CASCADE,
    chunk_id BLOB NOT NULL
        CHECK(typeof(chunk_id)='blob' AND length(chunk_id)=32
          AND chunk_id<>zeroblob(32)),
    input_sha256 BLOB NOT NULL
        CHECK(typeof(input_sha256)='blob' AND length(input_sha256)=32),
    vector_sha256 BLOB NOT NULL
        CHECK(typeof(vector_sha256)='blob' AND length(vector_sha256)=32)
);
CREATE TRIGGER semantic_control_monotonic BEFORE UPDATE ON semantic_control
WHEN new.id<>old.id
  OR new.generation_high_water<old.generation_high_water
  OR new.policy_epoch<old.policy_epoch
  OR ((new.compatibility_identity IS NOT old.compatibility_identity
       OR new.descriptor_version IS NOT old.descriptor_version
       OR new.descriptor IS NOT old.descriptor)
      AND new.policy_epoch<=old.policy_epoch)
BEGIN SELECT RAISE(ABORT,'semantic control must advance'); END;
CREATE TRIGGER semantic_control_no_delete BEFORE DELETE ON semantic_control
BEGIN SELECT RAISE(ABORT,'semantic control must survive'); END;
-- REPLACE does not reliably invoke delete triggers unless recursive_triggers
-- is enabled. Reject it before its implicit deletion can reset authority.
CREATE TRIGGER semantic_control_no_replace BEFORE INSERT ON semantic_control
WHEN EXISTS(SELECT 1 FROM semantic_control)
BEGIN SELECT RAISE(ABORT,'semantic control must not be replaced'); END;

-- Conservative cutover: retain old rows but mint no receipt evidence.
INSERT INTO semantic_control(id,generation_high_water,policy_epoch)
SELECT 1,coalesce(max(generation),0),0 FROM semantic_generations;
INSERT INTO semantic_file_state(file_id,phase,invalidated_through,policy_epoch)
SELECT file_id,'invalidated',generation,0 FROM semantic_generations;

-- Triggers below are installed AFTER conservative legacy initialization.
-- A generation write consumes a previously unused global value and advances
-- authority in that same statement. Gaps are allowed; reuse is not.
CREATE TRIGGER semantic_evidence_generation_insert BEFORE INSERT ON semantic_generations
WHEN NOT EXISTS(SELECT 1 FROM semantic_control WHERE id=1
    AND typeof(new.generation)='integer' AND new.generation>generation_high_water)
BEGIN SELECT RAISE(ABORT,'semantic generation must exceed global authority'); END;
CREATE TRIGGER semantic_evidence_generation_update BEFORE UPDATE ON semantic_generations
WHEN NOT EXISTS(SELECT 1 FROM semantic_control WHERE id=1
    AND typeof(new.generation)='integer' AND new.generation>generation_high_water)
BEGIN SELECT RAISE(ABORT,'semantic generation must exceed global authority'); END;
CREATE TRIGGER semantic_evidence_generation_inserted AFTER INSERT ON semantic_generations
BEGIN UPDATE semantic_control SET generation_high_water=new.generation WHERE id=1; END;
CREATE TRIGGER semantic_evidence_generation_updated AFTER UPDATE ON semantic_generations
BEGIN UPDATE semantic_control SET generation_high_water=new.generation WHERE id=1; END;

-- Cross-table predicates are checked on state writes. The later service must
-- finish generation/state changes atomically: SQLite has no deferred CHECK.
CREATE TRIGGER semantic_file_state_insert BEFORE INSERT ON semantic_file_state
WHEN EXISTS(SELECT 1 FROM semantic_file_state WHERE file_id=new.file_id)
  OR new.phase='published' OR NOT EXISTS(
    SELECT 1 FROM semantic_generations g JOIN semantic_control p ON p.id=1
    WHERE g.file_id=new.file_id AND g.generation<=p.generation_high_water
      AND new.policy_epoch<=p.policy_epoch
      AND ((new.phase='invalidated' AND new.invalidated_through=g.generation)
        OR (new.phase='claimed' AND new.invalidated_through<g.generation
          AND new.policy_epoch=p.policy_epoch AND p.compatibility_identity IS NOT NULL)))
BEGIN SELECT RAISE(ABORT,'invalid initial semantic lifecycle state'); END;
CREATE TRIGGER semantic_file_state_update BEFORE UPDATE ON semantic_file_state
WHEN new.file_id<>old.file_id OR new.invalidated_through<old.invalidated_through
  OR new.policy_epoch<old.policy_epoch
  OR (old.phase='invalidated' AND new.phase='published')
  OR (old.phase='published' AND new.phase='claimed' AND NOT EXISTS(
      SELECT 1 FROM embedding_sets s JOIN semantic_receipts r ON r.set_id=s.id
      JOIN semantic_generations g ON g.file_id=s.file_id
      WHERE s.file_id=new.file_id AND s.source_claim_generation<g.generation))
  OR NOT EXISTS(
    SELECT 1 FROM semantic_generations g JOIN semantic_control p ON p.id=1
    WHERE g.file_id=new.file_id AND g.generation<=p.generation_high_water
      AND new.policy_epoch<=p.policy_epoch
      AND ((new.phase='invalidated' AND new.invalidated_through=g.generation)
        OR (new.phase IN ('claimed','published') AND new.invalidated_through<g.generation
          AND new.policy_epoch=p.policy_epoch AND p.compatibility_identity IS NOT NULL)))
BEGIN SELECT RAISE(ABORT,'invalid semantic lifecycle transition'); END;
CREATE TRIGGER semantic_file_state_no_reset BEFORE DELETE ON semantic_file_state
WHEN EXISTS(SELECT 1 FROM semantic_generations WHERE file_id=old.file_id)
BEGIN SELECT RAISE(ABORT,'semantic lifecycle state must survive its generation'); END;

CREATE TRIGGER semantic_receipt_insert BEFORE INSERT ON semantic_receipts
WHEN NOT EXISTS(
    SELECT 1 FROM embedding_sets s
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    JOIN semantic_file_state f ON f.file_id=s.file_id AND f.phase='claimed'
      AND f.invalidated_through<g.generation AND f.policy_epoch=new.policy_epoch
    JOIN semantic_control p ON p.id=1 AND p.policy_epoch=new.policy_epoch
      AND p.compatibility_identity=s.compatibility_identity
    WHERE s.id=new.set_id AND typeof(s.source_size)='integer'
      AND s.source_size BETWEEN 0 AND 33554432 AND s.observation_id>0
      AND ((s.modified_s IS NULL AND s.modified_ns IS NULL)
        OR (typeof(s.modified_s)='integer' AND typeof(s.modified_ns)='integer'
          AND s.modified_ns BETWEEN 0 AND 999999999))
      AND length(CAST(s.extraction_validation_identity AS BLOB)) BETWEEN 1 AND 256)
  OR EXISTS(SELECT 1 FROM semantic_receipts r JOIN embedding_sets a ON a.id=r.set_id
    JOIN embedding_sets b ON b.file_id=a.file_id WHERE b.id=new.set_id)
BEGIN SELECT RAISE(ABORT,'receipt requires a unique current semantic claim'); END;
CREATE TRIGGER semantic_receipt_immutable BEFORE UPDATE ON semantic_receipts
BEGIN SELECT RAISE(ABORT,'semantic receipt is immutable'); END;

CREATE TRIGGER semantic_chunk_evidence_insert BEFORE INSERT ON semantic_chunk_evidence
WHEN EXISTS(SELECT 1 FROM semantic_chunk_evidence WHERE chunk_row_id=new.chunk_row_id)
  OR NOT EXISTS(
    SELECT 1 FROM embedding_chunks c JOIN semantic_receipts r ON r.set_id=c.set_id
    JOIN embedding_sets s ON s.id=c.set_id
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    JOIN semantic_file_state f ON f.file_id=s.file_id AND f.phase='claimed'
    JOIN semantic_control p ON p.id=1 AND p.policy_epoch=r.policy_epoch
    WHERE c.id=new.chunk_row_id AND f.policy_epoch=p.policy_epoch
      AND f.invalidated_through<g.generation AND p.compatibility_identity=s.compatibility_identity
      AND c.ordinal<r.expected_chunks AND length(c.location_data) BETWEEN 58 AND 16384
      AND substr(c.location_data,1,57)=x'526563616c6c4465736b2e4964656e746974790000010000190000000000000073656d616e7469632d6368756e6b2d70726f76656e616e6365')
  OR EXISTS(SELECT 1 FROM semantic_chunk_evidence e JOIN embedding_chunks a ON a.id=e.chunk_row_id
    JOIN embedding_chunks b ON b.set_id=a.set_id
    WHERE b.id=new.chunk_row_id AND e.chunk_id=new.chunk_id)
BEGIN SELECT RAISE(ABORT,'invalid or duplicate semantic chunk evidence'); END;
CREATE TRIGGER semantic_chunk_evidence_immutable BEFORE UPDATE ON semantic_chunk_evidence
BEGIN SELECT RAISE(ABORT,'semantic chunk evidence is immutable'); END;
CREATE TRIGGER semantic_evidenced_chunk_immutable BEFORE UPDATE ON embedding_chunks
WHEN EXISTS(SELECT 1 FROM semantic_chunk_evidence WHERE chunk_row_id=old.id)
BEGIN SELECT RAISE(ABORT,'evidenced semantic chunk is immutable'); END;
CREATE TRIGGER semantic_evidenced_set_immutable BEFORE UPDATE ON embedding_sets
WHEN EXISTS(SELECT 1 FROM semantic_receipts WHERE set_id=old.id)
BEGIN SELECT RAISE(ABORT,'receipted semantic set is immutable'); END;

-- Completion is checked only at claimed -> published, after staging all rows.
-- No content decoding, hashing, vector normalization or authenticity is implied.
CREATE TRIGGER semantic_publication_complete BEFORE UPDATE ON semantic_file_state
WHEN new.phase='published' AND NOT EXISTS(
    SELECT 1 FROM embedding_sets s JOIN semantic_receipts r ON r.set_id=s.id
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    WHERE s.file_id=new.file_id AND r.policy_epoch=new.policy_epoch
      AND (SELECT count(*) FROM embedding_sets WHERE file_id=new.file_id)=1
      AND (SELECT count(*) FROM embedding_chunks WHERE set_id=s.id)=r.expected_chunks
      AND (SELECT min(ordinal) FROM embedding_chunks WHERE set_id=s.id)=0
      AND (SELECT max(ordinal) FROM embedding_chunks WHERE set_id=s.id)=r.expected_chunks-1
      AND (SELECT count(*) FROM semantic_chunk_evidence e JOIN embedding_chunks c
           ON c.id=e.chunk_row_id WHERE c.set_id=s.id)=r.expected_chunks)
BEGIN SELECT RAISE(ABORT,'semantic publication is incomplete'); END;

-- Direct removal cannot leave a currently published set apparently complete.
-- Parent deletion/cascades remain legal; read validation must detect lost sets.
CREATE TRIGGER semantic_published_chunk_delete BEFORE DELETE ON embedding_chunks
WHEN EXISTS(SELECT 1 FROM embedding_sets s JOIN semantic_file_state f ON f.file_id=s.file_id
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    WHERE s.id=old.set_id AND f.phase='published')
BEGIN SELECT RAISE(ABORT,'invalidate before deleting a published chunk'); END;
CREATE TRIGGER semantic_published_receipt_delete BEFORE DELETE ON semantic_receipts
WHEN EXISTS(SELECT 1 FROM embedding_sets s JOIN semantic_file_state f ON f.file_id=s.file_id
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    WHERE s.id=old.set_id AND f.phase='published')
BEGIN SELECT RAISE(ABORT,'invalidate before deleting a published receipt'); END;
CREATE TRIGGER semantic_published_chunk_evidence_delete BEFORE DELETE ON semantic_chunk_evidence
WHEN EXISTS(SELECT 1 FROM embedding_chunks c JOIN embedding_sets s ON s.id=c.set_id
    JOIN semantic_file_state f ON f.file_id=s.file_id
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    WHERE c.id=old.chunk_row_id AND f.phase='published')
BEGIN SELECT RAISE(ABORT,'invalidate before deleting published chunk evidence'); END;
