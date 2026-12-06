#[path = "support/office.rs"]
mod fixtures;
use recalldesk_extractor::{
    AuthorizedSourceIdentity, Cancellation, DocumentFormat, ExtractionRequest, ExtractionState,
    JobId, ParserRegistry, ResourceBudget, SpawnedWorker,
};
use std::{path::Path, time::Duration};

fn request(bytes: Vec<u8>, filename: &str) -> ExtractionRequest {
    ExtractionRequest {
        job_id: JobId(41),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: DocumentFormat::Office,
        filename_hint: Some(filename.into()),
        bytes,
    }
}
fn probe(bytes: Vec<u8>, filename: &str, budget: &ResourceBudget) -> ExtractionState {
    let mut worker = SpawnedWorker::spawn_synthetic_fixture(
        Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker")),
        budget,
        "office-package",
    )
    .unwrap();
    let result = worker
        .send_request(
            &request(bytes, filename),
            budget,
            &Cancellation::default(),
            Duration::from_secs(10),
        )
        .unwrap();
    assert!(result.segments.is_empty());
    assert_eq!(result.statistics.output_text_bytes, 0);
    result.state
}
#[test]
#[cfg(debug_assertions)]
fn actual_worker_identifies_all_kinds_despite_wrong_extensions() {
    for kind in ["docx", "xlsx", "pptx"] {
        assert_eq!(
            probe(
                fixtures::stored(&fixtures::parts(kind)),
                "misleading.pdf",
                &ResourceBudget::default()
            ),
            ExtractionState::Completed
        );
    }
}
#[test]
#[cfg(debug_assertions)]
fn every_applicable_archive_and_xml_limit_reaches_actual_worker() {
    for field in 0..12 {
        let mut b = ResourceBudget::default();
        let mut p = fixtures::parts("docx");
        let mut compressed = false;
        match field {
            0 => b.limits.max_archive_entries = 2,
            1 => {
                b.limits.max_archive_entry_bytes = 1024;
                p[2].1 = format!(r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{}</document>"#,"x".repeat(1500)).into_bytes();
            }
            2 => b.limits.max_xml_depth = 1,
            3 => b.limits.max_xml_events = 1,
            4 => b.limits.max_xml_token_bytes = 64,
            5 => b.limits.max_xml_attributes = 1,
            6 | 7 => {
                p.push(("word/next.xml".into(), b"<next/>".to_vec()));
                p.push((
                    "word/_rels/document.xml.rels".into(),
                    fixtures::rels(&[("next", "urn:next", "next.xml")]),
                ));
                if field == 6 {
                    b.limits.max_relationships = 1;
                } else {
                    b.limits.max_relationship_depth = 1;
                }
            }
            8 => {
                b.limits.max_decoded_text_bytes = 1024;
                p[2].1 = format!(r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{}</document>"#,"x".repeat(1500)).into_bytes();
            }
            9 => {
                b.limits.max_decompressed_bytes = 1024;
                p[2].1 = format!(r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{}</document>"#,"x".repeat(700)).into_bytes();
            }
            10 => {
                b.limits.max_compression_ratio = 1;
                compressed = true;
            }
            _ => {
                b.limits.max_input_bytes = 1024;
                p[2].1 = format!(r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{}</document>"#,"x".repeat(1500)).into_bytes();
            }
        }
        let bytes = if compressed {
            fixtures::deflated(&p)
        } else {
            fixtures::stored(&p)
        };
        assert_eq!(
            probe(bytes.clone(), "synthetic.docx", &ResourceBudget::default()),
            ExtractionState::Completed,
            "control {field}"
        );
        // Input admission is independently enforced by the parent; use the
        // native probe to check worker-side admission for that one case.
        if field == 11 {
            let mut worker = SpawnedWorker::spawn_synthetic_fixture(
                Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker")),
                &b,
                "office-package",
            )
            .unwrap();
            let result = worker
                .send_request(
                    &request(bytes, "synthetic.docx"),
                    &ResourceBudget::default(),
                    &Cancellation::default(),
                    Duration::from_secs(10),
                )
                .unwrap();
            assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
        } else {
            assert_eq!(
                probe(bytes, "synthetic.docx", &b),
                ExtractionState::ResourceLimitExceeded,
                "field {field}"
            );
        }
    }
}
#[test]
fn docx_admission_is_registered_without_native_fallback() {
    let result = ParserRegistry::with_document_parsers().extract(
        &request(fixtures::stored(&fixtures::parts("docx")), "synthetic.docx"),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(
        result.failure,
        Some(recalldesk_extractor::ExtractionFailure::WorkerExited)
    );
}
#[test]
fn invalid_numeric_worker_arguments_fail_before_reading() {
    for arg in [
        "--archive-entry-limit",
        "--archive-entry-count-limit",
        "--xml-depth-limit",
        "--xml-event-limit",
        "--xml-token-limit",
        "--xml-attribute-limit",
        "--relationship-limit",
        "--relationship-depth-limit",
        "--parsing-duration-ns",
    ] {
        for value in ["0", "invalid", "18446744073709551616"] {
            let status =
                std::process::Command::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"))
                    .args(["--recalldesk-extractor-worker", arg, value])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap();
            assert_eq!(status.code(), Some(2), "{arg} {value}");
        }
    }
}

#[test]
#[cfg(debug_assertions)]
fn office_worker_receives_its_own_deadline_and_is_reaped() {
    let mut child_budget = ResourceBudget::default();
    child_budget.limits.parsing_duration = Duration::from_nanos(1);
    let mut worker = SpawnedWorker::spawn_synthetic_fixture(
        Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker")),
        &child_budget,
        "office-package",
    )
    .unwrap();
    // A generous independent parent budget makes this a child-side deadline
    // assertion rather than a race with the parent's timeout loop.
    let result = worker
        .send_request(
            &request(fixtures::stored(&fixtures::parts("docx")), "synthetic.docx"),
            &ResourceBudget::default(),
            &Cancellation::default(),
            Duration::from_secs(10),
        )
        .unwrap();
    assert_eq!(result.state, ExtractionState::TimedOut);
    assert!(worker.try_wait().is_some());
}
