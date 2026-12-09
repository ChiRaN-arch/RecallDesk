CREATE TABLE semantic_generations(
    file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL DEFAULT 0 CHECK(typeof(generation)='integer' AND generation >= 0)
);
CREATE TABLE embedding_sets(
    id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL REFERENCES semantic_generations(file_id) ON DELETE CASCADE,
    root_id INTEGER NOT NULL,
    session_id INTEGER NOT NULL,
    observation_id INTEGER NOT NULL CHECK(typeof(observation_id)='integer' AND observation_id >= 0),
    source_size INTEGER NOT NULL CHECK(source_size >= 0),
    modified_s INTEGER,
    modified_ns INTEGER CHECK(modified_ns BETWEEN 0 AND 999999999),
    source_claim_generation INTEGER NOT NULL CHECK(typeof(source_claim_generation)='integer' AND source_claim_generation > 0),
    source_byte_digest BLOB NOT NULL CHECK(typeof(source_byte_digest)='blob' AND length(source_byte_digest)=32),
    extraction_content_digest BLOB NOT NULL CHECK(typeof(extraction_content_digest)='blob' AND length(extraction_content_digest)=32),
    extraction_validation_identity TEXT NOT NULL CHECK(length(extraction_validation_identity)>0),
    compatibility_identity TEXT NOT NULL CHECK(length(compatibility_identity)>0),
    schema_version INTEGER NOT NULL CHECK(schema_version=1),
    encoding TEXT NOT NULL CHECK(encoding='f32le'),
    dimensions INTEGER NOT NULL CHECK(dimensions=384),
    state TEXT NOT NULL CHECK(state='complete'),
    UNIQUE(file_id,compatibility_identity),
    FOREIGN KEY(root_id,file_id) REFERENCES memberships(root_id,file_id) ON DELETE CASCADE,
    FOREIGN KEY(session_id,root_id) REFERENCES sessions(id,root_id)
);
CREATE INDEX embedding_sets_session ON embedding_sets(session_id,root_id);
CREATE INDEX embedding_sets_membership ON embedding_sets(root_id,file_id);
CREATE INDEX embedding_sets_compatibility ON embedding_sets(compatibility_identity,file_id);
CREATE TABLE embedding_chunks(
    id INTEGER PRIMARY KEY,
    set_id INTEGER NOT NULL REFERENCES embedding_sets(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK(typeof(ordinal)='integer' AND ordinal >= 0),
    location_kind TEXT NOT NULL CHECK(location_kind IN ('line','line_range','byte_range','page','paragraph','heading','table_paragraph','document_part','spreadsheet_cell','presentation_text','presentation_table_cell','section','sheet','cell','slide')),
    location_data BLOB NOT NULL CHECK(typeof(location_data)='blob'),
    location_version INTEGER NOT NULL CHECK(location_version=1),
    text_digest BLOB NOT NULL CHECK(typeof(text_digest)='blob' AND length(text_digest)=32),
    vector BLOB NOT NULL CHECK(typeof(vector)='blob' AND length(vector)=1536),
    UNIQUE(set_id,ordinal)
);
CREATE TRIGGER semantic_generation_monotonic BEFORE UPDATE ON semantic_generations
WHEN new.file_id != old.file_id OR new.generation <= old.generation
BEGIN SELECT RAISE(ABORT,'semantic generation must advance'); END;
CREATE TRIGGER embedding_generation_insert BEFORE INSERT ON embedding_sets
WHEN NOT EXISTS(SELECT 1 FROM semantic_generations WHERE file_id=new.file_id AND generation=new.source_claim_generation)
BEGIN SELECT RAISE(ABORT,'invalid semantic generation'); END;
CREATE TRIGGER embedding_generation_update BEFORE UPDATE ON embedding_sets
WHEN NOT EXISTS(SELECT 1 FROM semantic_generations WHERE file_id=new.file_id AND generation=new.source_claim_generation)
BEGIN SELECT RAISE(ABORT,'invalid semantic generation'); END;
