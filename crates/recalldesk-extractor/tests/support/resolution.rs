use recalldesk_extractor::{
    ExtractionRequest, ExtractionResult, LocationResolutionError, ResolvedMetadata, ResourceBudget,
    SourceLocation, ValidatedContent,
};

pub fn assert_resolution(req: &ExtractionRequest, result: &ExtractionResult) {
    let content = ValidatedContent::validate(req, result, &ResourceBudget::default()).unwrap();
    assert_eq!(content.resolved_segments().len(), result.segments.len());
    for (i, item) in content.resolved_segments().enumerate() {
        let item = item.unwrap();
        assert!(std::ptr::eq(item.segment(), &result.segments[i]));
        assert!(std::ptr::eq(item.location(), &result.segments[i].location));
        assert!(std::ptr::eq(item.text(), result.segments[i].text.as_str()));
        match (item.location(), item.metadata()) {
            (
                SourceLocation::DocumentPart { part_id, .. },
                ResolvedMetadata::DocumentPart(part),
            ) => {
                assert_eq!(*part_id, part.id);
                assert!(result.document_parts.iter().any(|p| std::ptr::eq(p, part)));
            }
            (
                SourceLocation::SpreadsheetCell { worksheet_id, .. },
                ResolvedMetadata::Worksheet(sheet),
            ) => {
                assert_eq!(*worksheet_id, sheet.id);
                assert!(result.worksheets.iter().any(|s| std::ptr::eq(s, sheet)));
            }
            (
                SourceLocation::PresentationText { slide_id, .. }
                | SourceLocation::PresentationTableCell { slide_id, .. },
                ResolvedMetadata::Slide(slide),
            ) => {
                assert_eq!(*slide_id, slide.id);
                assert!(
                    result
                        .presentation_slides
                        .iter()
                        .any(|s| std::ptr::eq(s, slide))
                );
            }
            (
                SourceLocation::DocumentPart { .. }
                | SourceLocation::SpreadsheetCell { .. }
                | SourceLocation::PresentationText { .. }
                | SourceLocation::PresentationTableCell { .. },
                _,
            ) => panic!("missing shared metadata"),
            (_, ResolvedMetadata::Inline) => {}
            _ => panic!("incompatible metadata"),
        }
    }
    for index in [result.segments.len(), usize::MAX] {
        assert!(matches!(
            content.resolve(index),
            Err(LocationResolutionError::SegmentOutOfBounds)
        ));
    }

    // The lookup relies on metadata order, not an ID scan.
    let mut reordered = result.clone();
    if reordered.document_parts.len() > 1 {
        reordered.document_parts.swap(0, 1);
    } else if reordered.worksheets.len() > 1 {
        reordered.worksheets.swap(0, 1);
    } else if reordered.presentation_slides.len() > 1 {
        reordered.presentation_slides.swap(0, 1);
    } else {
        return;
    }
    assert!(ValidatedContent::validate(req, &reordered, &ResourceBudget::default()).is_err());
}
