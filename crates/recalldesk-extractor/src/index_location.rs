//! Versioned, typed location snapshot for the synthetic M5.B index.
use crate::{
    DocumentPartMetadata, PresentationSlideMetadata, ResolvedMetadata, ResolvedSegment,
    SourceLocation, WorksheetMetadata,
};
use recalldesk_database::LocationKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IndexMetadata {
    Inline,
    DocumentPart(DocumentPartMetadata),
    Worksheet(WorksheetMetadata),
    Slide(PresentationSlideMetadata),
}
#[derive(Serialize)]
enum BorrowedMetadata<'a> {
    Inline,
    DocumentPart(&'a DocumentPartMetadata),
    Worksheet(&'a WorksheetMetadata),
    Slide(&'a PresentationSlideMetadata),
}
#[derive(Serialize)]
struct BorrowedSnapshot<'a> {
    version: u8,
    location: &'a SourceLocation,
    metadata: BorrowedMetadata<'a>,
}
#[derive(Deserialize)]
struct OwnedSnapshot {
    version: u8,
    location: SourceLocation,
    metadata: IndexMetadata,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedIndexLocation {
    pub location: SourceLocation,
    pub metadata: IndexMetadata,
}
#[derive(Debug)]
pub enum IndexLocationError {
    Serialization,
    InvalidVersion,
    KindMismatch,
    Oversized,
}

fn kind(location: &SourceLocation) -> LocationKind {
    match location {
        SourceLocation::Line { .. } => LocationKind::Line,
        SourceLocation::LineRange { .. } => LocationKind::LineRange,
        SourceLocation::ByteRange { .. } => LocationKind::ByteRange,
        SourceLocation::Page { .. } => LocationKind::Page,
        SourceLocation::Paragraph { .. } => LocationKind::Paragraph,
        SourceLocation::Heading { .. } => LocationKind::Heading,
        SourceLocation::TableParagraph { .. } => LocationKind::TableParagraph,
        SourceLocation::DocumentPart { .. } => LocationKind::DocumentPart,
        SourceLocation::SpreadsheetCell { .. } => LocationKind::SpreadsheetCell,
        SourceLocation::PresentationText { .. } => LocationKind::PresentationText,
        SourceLocation::PresentationTableCell { .. } => LocationKind::PresentationTableCell,
        SourceLocation::Section { .. } => LocationKind::Section,
        SourceLocation::Sheet { .. } => LocationKind::Sheet,
        SourceLocation::Cell { .. } => LocationKind::Cell,
        SourceLocation::Slide { .. } => LocationKind::Slide,
    }
}
fn encode(
    location: &SourceLocation,
    metadata: ResolvedMetadata<'_>,
) -> Result<(LocationKind, Vec<u8>), IndexLocationError> {
    let shared = match metadata {
        ResolvedMetadata::Inline => BorrowedMetadata::Inline,
        ResolvedMetadata::DocumentPart(p) => BorrowedMetadata::DocumentPart(p),
        ResolvedMetadata::Worksheet(w) => BorrowedMetadata::Worksheet(w),
        ResolvedMetadata::Slide(s) => BorrowedMetadata::Slide(s),
    };
    let payload = serde_json::to_vec(&BorrowedSnapshot {
        version: 1,
        location,
        metadata: shared,
    })
    .map_err(|_| IndexLocationError::Serialization)?;
    if payload.len() > 16 * 1024 {
        return Err(IndexLocationError::Oversized);
    }
    Ok((kind(location), payload))
}
/// Encode only a segment resolved from a structurally validated result.
/// The app still must establish request/source provenance before publication.
pub fn encode_index_location(
    segment: &ResolvedSegment<'_>,
) -> Result<(LocationKind, Vec<u8>), IndexLocationError> {
    encode(segment.location(), segment.metadata())
}

/// Encodes an inline location for an owned synthetic fixture.
pub fn encode_synthetic_inline_location(
    location: &SourceLocation,
) -> Result<(LocationKind, Vec<u8>), IndexLocationError> {
    if matches!(
        location,
        SourceLocation::DocumentPart { .. }
            | SourceLocation::SpreadsheetCell { .. }
            | SourceLocation::PresentationText { .. }
            | SourceLocation::PresentationTableCell { .. }
    ) {
        return Err(IndexLocationError::KindMismatch);
    }
    encode(location, ResolvedMetadata::Inline)
}

pub fn decode_index_location(
    expected: LocationKind,
    payload: &[u8],
) -> Result<DecodedIndexLocation, IndexLocationError> {
    if payload.len() > 16 * 1024 {
        return Err(IndexLocationError::Oversized);
    }
    let snapshot: OwnedSnapshot =
        serde_json::from_slice(payload).map_err(|_| IndexLocationError::Serialization)?;
    if snapshot.version != 1 {
        return Err(IndexLocationError::InvalidVersion);
    }
    if kind(&snapshot.location) != expected {
        return Err(IndexLocationError::KindMismatch);
    }
    let matches = matches!(
        (&snapshot.location, &snapshot.metadata),
        (
            SourceLocation::DocumentPart { .. },
            IndexMetadata::DocumentPart(_)
        ) | (
            SourceLocation::SpreadsheetCell { .. },
            IndexMetadata::Worksheet(_)
        ) | (
            SourceLocation::PresentationText { .. } | SourceLocation::PresentationTableCell { .. },
            IndexMetadata::Slide(_)
        )
    ) || (!matches!(
        snapshot.location,
        SourceLocation::DocumentPart { .. }
            | SourceLocation::SpreadsheetCell { .. }
            | SourceLocation::PresentationText { .. }
            | SourceLocation::PresentationTableCell { .. }
    ) && matches!(snapshot.metadata, IndexMetadata::Inline));
    let referenced_id_matches = match (&snapshot.location, &snapshot.metadata) {
        (SourceLocation::DocumentPart { part_id, .. }, IndexMetadata::DocumentPart(part)) => {
            part.id == *part_id
        }
        (SourceLocation::SpreadsheetCell { worksheet_id, .. }, IndexMetadata::Worksheet(sheet)) => {
            sheet.id == *worksheet_id
        }
        (
            SourceLocation::PresentationText { slide_id, .. }
            | SourceLocation::PresentationTableCell { slide_id, .. },
            IndexMetadata::Slide(slide),
        ) => slide.id == *slide_id,
        _ => true,
    };
    if !matches || !referenced_id_matches {
        return Err(IndexLocationError::KindMismatch);
    }
    Ok(DecodedIndexLocation {
        location: snapshot.location,
        metadata: snapshot.metadata,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_typed_location_roundtrips_and_rejects_mismatch() {
        let location = SourceLocation::Line {
            number: 7,
            start_byte: 11,
            end_byte: 19,
        };
        let (kind, payload) = encode(&location, ResolvedMetadata::Inline).unwrap();
        let decoded = decode_index_location(kind, &payload).unwrap();
        assert_eq!(decoded.location, location);
        assert_eq!(decoded.metadata, IndexMetadata::Inline);
        assert!(matches!(
            decode_index_location(LocationKind::Page, &payload),
            Err(IndexLocationError::KindMismatch)
        ));
    }
    #[test]
    fn spreadsheet_location_preserves_role_and_shared_identity() {
        let sheet = crate::WorksheetMetadata {
            id: crate::WorksheetId(1),
            name: "Budget".into(),
            workbook_ordinal: 3,
            package_part: "xl/worksheets/sheet3.xml".into(),
        };
        let location = SourceLocation::SpreadsheetCell {
            worksheet_id: sheet.id,
            row: 7,
            column: 4,
            value_kind: crate::SpreadsheetValueKind::Formula,
            role: crate::SpreadsheetContentRole::FormulaText,
        };
        let (kind, payload) = encode(&location, ResolvedMetadata::Worksheet(&sheet)).unwrap();
        let decoded = decode_index_location(kind, &payload).unwrap();
        assert_eq!(decoded.location, location);
        assert_eq!(decoded.metadata, IndexMetadata::Worksheet(sheet));
    }
}
