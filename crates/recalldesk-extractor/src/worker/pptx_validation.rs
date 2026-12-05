//! Independent checks of observable PPTX output, without reading source bytes.
use crate::*;
use std::collections::{BTreeMap, BTreeSet};
type Result<T> = std::result::Result<T, ExtractionFailure>;
fn invalid<T>() -> Result<T> {
    Err(ExtractionFailure::IpcProtocol)
}
fn charge(total: &mut u64, n: u64, cap: u64) -> Result<()> {
    *total = total
        .checked_add(n)
        .filter(|v| *v <= cap)
        .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
    Ok(())
}
fn path(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 1024
        && s.is_ascii()
        && !s
            .bytes()
            .any(|b| b <= 32 || b >= 127 || b"\\:%?#<>|\"*".contains(&b))
        && !s.split('/').any(|p| {
            p.is_empty()
                || p == "."
                || p == ".."
                || p.ends_with('.')
                || p.eq_ignore_ascii_case("_rels")
        })
        && !s.to_ascii_lowercase().ends_with(".rels")
        && !s.eq_ignore_ascii_case("[Content_Types].xml")
}
pub(super) fn validate(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
) -> Result<()> {
    let l = &budget.limits;
    if result.job_id != request.job_id
        || !result.worksheets.is_empty()
        || !result.document_parts.is_empty()
        || result.text_metadata.is_some()
        || result.pdf_metadata.is_some()
        || !result.warnings.is_empty()
    {
        return invalid();
    }
    if result.parser_identity.is_none() {
        if result.failure.is_some()
            && result.segments.is_empty()
            && result.presentation_slides.is_empty()
            && result.statistics.input_bytes == 0
            && result.statistics.output_text_bytes == 0
            && result.statistics.segment_count == 0
            && result.statistics.elapsed_ms == 0
        {
            return Ok(());
        }
        return invalid();
    }
    if result.parser_identity.as_deref() != Some("pptx-core/1")
        || result.statistics.input_bytes != request.bytes.len() as u64
        || result.state == ExtractionState::Partial
    {
        return invalid();
    }
    if matches!(
        result.failure,
        Some(
            ExtractionFailure::WorkerExited
                | ExtractionFailure::WorkerCrashed
                | ExtractionFailure::WorkerCleanupFailed
                | ExtractionFailure::IpcProtocol
                | ExtractionFailure::IpcMalformed
        )
    ) {
        return invalid();
    }
    if result.state != ExtractionState::Completed {
        if !result.segments.is_empty()
            || !result.presentation_slides.is_empty()
            || result.statistics.output_text_bytes != 0
            || result.statistics.segment_count != 0
        {
            return invalid();
        }
        return Ok(());
    }
    if result.failure.is_some() {
        return invalid();
    }
    let slide_cap = l
        .max_document_pages
        .min(l.max_archive_entries)
        .min(l.max_relationships);
    if result.presentation_slides.len() > slide_cap as usize
        || result.segments.len() > l.max_segments as usize
    {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    let mut metadata = 0;
    let mut parts = BTreeSet::new();
    let mut ordinal = 0;
    let mut notes_count = 0u64;
    for (i, slide) in result.presentation_slides.iter().enumerate() {
        if slide.id.0 as usize != i + 1
            || slide.presentation_ordinal <= ordinal
            || slide.presentation_ordinal > slide_cap
            || !path(&slide.package_part)
            || !parts.insert(slide.package_part.to_ascii_lowercase())
        {
            return invalid();
        }
        ordinal = slide.presentation_ordinal;
        charge(
            &mut metadata,
            std::mem::size_of::<PresentationSlideMetadata>() as u64,
            l.max_decoded_text_bytes,
        )?;
        charge(
            &mut metadata,
            slide.package_part.len() as u64,
            l.max_decoded_text_bytes,
        )?;
        if let Some(notes) = &slide.notes_part {
            if !path(notes) || !parts.insert(notes.to_ascii_lowercase()) {
                return invalid();
            }
            charge(&mut metadata, notes.len() as u64, l.max_decoded_text_bytes)?;
            charge(&mut notes_count, 1, u64::from(slide_cap))?;
        }
    }
    // Even unpublished ordinal gaps imply unique slide parts and declarations.
    // Every package has content types, root relationships and a main part.
    let slide_count = u64::from(ordinal);
    let mut required_entries = 3;
    charge(
        &mut required_entries,
        slide_count,
        u64::from(l.max_archive_entries),
    )?;
    charge(
        &mut required_entries,
        u64::from(ordinal != 0),
        u64::from(l.max_archive_entries),
    )?;
    charge(
        &mut required_entries,
        notes_count
            .checked_mul(3)
            .ok_or(ExtractionFailure::ResourceLimitExceeded)?,
        u64::from(l.max_archive_entries),
    )?;
    let mut required_relationships = 1;
    charge(
        &mut required_relationships,
        slide_count,
        u64::from(l.max_relationships),
    )?;
    charge(
        &mut required_relationships,
        notes_count
            .checked_mul(2)
            .ok_or(ExtractionFailure::ResourceLimitExceeded)?,
        u64::from(l.max_relationships),
    )?;
    let mut current = 0;
    let mut local = Local::default();
    let mut shapes = 0;
    // Every published slide and validated notes part has a root shape tree,
    // including those with no emitted paragraphs.
    for slide in &result.presentation_slides {
        charge(
            &mut shapes,
            1 + u64::from(slide.notes_part.is_some()),
            u64::from(l.max_segments),
        )?;
    }
    let mut rows = 0;
    let mut cells = 0;
    let mut tables = 0;
    let mut output = 0;
    for segment in &result.segments {
        if segment.kind != SegmentKind::Paragraph {
            return invalid();
        }
        let (slide, shape, ancestors, paragraph, title, role, table) = match &segment.location {
            SourceLocation::PresentationText {
                slide_id,
                shape_id,
                ancestors,
                paragraph,
                title_kind,
                role,
            } => (
                *slide_id,
                *shape_id,
                ancestors,
                *paragraph,
                *title_kind,
                *role,
                None,
            ),
            SourceLocation::PresentationTableCell {
                slide_id,
                graphic_frame_id,
                table,
                row,
                cell,
                paragraph,
                ancestors,
                role,
            } => (
                *slide_id,
                *graphic_frame_id,
                ancestors,
                *paragraph,
                PresentationTitleKind::None,
                *role,
                Some((*table, *row, *cell)),
            ),
            _ => return invalid(),
        };
        if slide.0 == 0 || slide.0 < current || slide.0 as usize > result.presentation_slides.len()
        {
            return invalid();
        }
        if slide.0 != current {
            current = slide.0;
            local = Local::default();
        }
        if shape == 0
            || paragraph == 0
            || ancestors.len() > 8
            || ancestors.len() > l.max_xml_depth as usize
            || ancestors.contains(&0)
            || ancestors.contains(&shape)
            || ancestors.iter().collect::<BTreeSet<_>>().len() != ancestors.len()
        {
            return invalid();
        }
        charge(
            &mut metadata,
            std::mem::size_of::<SourceLocation>() as u64,
            l.max_decoded_text_bytes,
        )?;
        charge(
            &mut metadata,
            (ancestors.len() as u64)
                .checked_mul(4)
                .ok_or(ExtractionFailure::ResourceLimitExceeded)?,
            l.max_decoded_text_bytes,
        )?;
        charge(
            &mut output,
            segment.text.len() as u64,
            l.max_output_text_bytes.min(l.max_decoded_text_bytes),
        )?;
        if role == PresentationContentRole::SpeakerNotes {
            if result.presentation_slides[slide.0 as usize - 1]
                .notes_part
                .is_none()
                || table.is_some()
                || !ancestors.is_empty()
                || title != PresentationTitleKind::None
                || local.note_shape.is_some_and(|id| id != shape)
                || local.note_paragraph.checked_add(1) != Some(paragraph)
            {
                return invalid();
            }
            if local.note_shape.is_none() {
                charge(&mut shapes, 1, u64::from(l.max_segments))?;
            }
            local.notes = true;
            local.note_shape = Some(shape);
            local.note_paragraph = paragraph;
            continue;
        }
        if local.notes {
            return invalid();
        }
        let Some(root) = ancestors.first() else {
            return invalid();
        };
        if local.root.is_some_and(|previous| previous != *root) {
            return invalid();
        }
        local.root = Some(*root);
        // XML order is observable through contiguous shape runs and group paths,
        // never through numeric shape-ID magnitude.
        let mut active = ancestors.clone();
        active.push(shape);
        let common = active
            .iter()
            .zip(&local.active)
            .take_while(|(a, b)| a == b)
            .count();
        local.closed.extend(local.active[common..].iter().copied());
        if active.iter().any(|id| local.closed.contains(id)) {
            return invalid();
        }
        for (depth, id) in active.iter().enumerate() {
            let context = (active[..depth].to_vec(), depth == ancestors.len());
            if let Some(previous) = local.identities.get(id) {
                if previous != &context {
                    return invalid();
                }
            } else {
                if depth != 0 {
                    charge(&mut shapes, 1, u64::from(l.max_segments))?;
                }
                local.identities.insert(*id, context);
            }
        }
        local.active = active;
        let kind = (title, table.map(|v| v.0));
        if local
            .kinds
            .get(&shape)
            .is_some_and(|previous| previous != &kind)
        {
            return invalid();
        }
        local.kinds.insert(shape, kind);
        let position = if let Some((t, r, c)) = table {
            if t == 0 || r == 0 || c == 0 || [t, r, c].iter().any(|n| *n > l.max_segments) {
                return invalid();
            }
            if local.table_shapes.get(&t).is_some_and(|id| *id != shape) {
                return invalid();
            }
            if !local.table_shapes.contains_key(&t) {
                if t <= local.last_table {
                    return invalid();
                }
                let skipped = u64::from(t - local.last_table - 1);
                // Every omitted earlier table still requires a distinct frame,
                // at least one physical row and at least one physical cell.
                for total in [&mut shapes, &mut rows, &mut cells] {
                    charge(total, skipped, u64::from(l.max_segments))?;
                }
                charge(
                    &mut tables,
                    u64::from(t - local.last_table),
                    u64::from(l.max_segments),
                )?;
                local.last_table = t;
                local.table_shapes.insert(t, shape);
            }
            let prev = local.positions.entry(t).or_default();
            if (r, c) < *prev {
                return invalid();
            }
            charge(&mut rows, u64::from(r - prev.0), u64::from(l.max_segments))?;
            // A physical table has a fixed grid width, including rows/cells
            // which returned no paragraphs. Coordinates imply a rectangle.
            let dims = local.dimensions.entry(t).or_default();
            let before = u64::from(dims.0) * u64::from(dims.1);
            dims.0 = dims.0.max(r);
            dims.1 = dims.1.max(c);
            let after = u64::from(dims.0)
                .checked_mul(u64::from(dims.1))
                .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
            charge(
                &mut cells,
                after
                    .checked_sub(before)
                    .ok_or(ExtractionFailure::ResourceLimitExceeded)?,
                u64::from(l.max_segments),
            )?;
            *prev = (r, c);
            (r, c)
        } else {
            (0, 0)
        };
        let prev = local
            .paragraphs
            .entry((shape, position.0, position.1))
            .or_default();
        if prev.checked_add(1) != Some(paragraph) {
            return invalid();
        }
        *prev = paragraph;
    }
    if result.statistics.output_text_bytes != output
        || result.statistics.segment_count as usize != result.segments.len()
    {
        return invalid();
    }
    Ok(())
}
#[derive(Default)]
struct Local {
    root: Option<u32>,
    notes: bool,
    note_shape: Option<u32>,
    note_paragraph: u32,
    active: Vec<u32>,
    closed: BTreeSet<u32>,
    identities: BTreeMap<u32, (Vec<u32>, bool)>,
    kinds: BTreeMap<u32, (PresentationTitleKind, Option<u32>)>,
    last_table: u32,
    table_shapes: BTreeMap<u32, u32>,
    positions: BTreeMap<u32, (u32, u32)>,
    dimensions: BTreeMap<u32, (u32, u32)>,
    paragraphs: BTreeMap<(u32, u32, u32), u32>,
}
