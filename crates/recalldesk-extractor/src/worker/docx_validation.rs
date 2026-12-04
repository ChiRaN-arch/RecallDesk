//! Checks returned structure independently; never opens the original package.
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, ExtractionFailure>;
fn invalid<T>() -> Result<T> {
    Err(ExtractionFailure::IpcProtocol)
}
fn charge(total: &mut u64, n: u64, cap: u64) -> Result<()> {
    *total = total
        .checked_add(n)
        .filter(|n| *n <= cap)
        .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
    Ok(())
}

pub(super) fn validate(result: &ExtractionResult, budget: &ResourceBudget) -> Result<()> {
    let l = &budget.limits;
    if result.segments.len() > l.max_segments as usize {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    if result.parser_identity.as_deref() != Some("docx-core/1") {
        // Supervisor-generated failures have no parser and no input statistics.
        if result.parser_identity.is_none()
            && result.text_metadata.is_none()
            && result.pdf_metadata.is_none()
            && result.failure.is_some()
            && result.statistics.input_bytes == 0
            && result.segments.is_empty()
            && result.document_parts.is_empty()
        {
            return Ok(());
        }
        return invalid();
    }
    if result.text_metadata.is_some()
        || result.pdf_metadata.is_some()
        || result.state == ExtractionState::Partial
    {
        return invalid();
    }
    if result.state != ExtractionState::Completed {
        if !result.segments.is_empty() || !result.document_parts.is_empty() {
            return invalid();
        }
        return Ok(());
    }
    if result.document_parts.len() > l.max_archive_entries as usize {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    let mut total = 0;
    let cap = l.max_decoded_text_bytes;
    let mut names = BTreeSet::new();
    let mut slots = BTreeSet::new();
    let mut associations = 0;
    let mut first_section = 0;
    for (i, part) in result.document_parts.iter().enumerate() {
        let expected = u32::try_from(i)
            .ok()
            .and_then(|i| i.checked_add(1))
            .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
        if part.id.0 != expected {
            return invalid();
        }
        let name = &part.package_part;
        if name.is_empty()
            || name.len() > 1024
            || !name.is_ascii()
            || name
                .bytes()
                .any(|b| b <= 32 || b >= 127 || b"\\:%?#<>|\"*".contains(&b))
            || name
                .split('/')
                .any(|c| c.is_empty() || c == "." || c == ".." || c.ends_with('.'))
            || name.ends_with(".rels")
            || name == "[Content_Types].xml"
            || !names.insert(name.to_ascii_lowercase())
            || part.associations.is_empty()
        {
            return invalid();
        }
        charge(
            &mut total,
            std::mem::size_of::<DocumentPartMetadata>() as u64,
            cap,
        )?;
        charge(&mut total, name.len() as u64, cap)?;
        let mut previous = 0;
        for a in &part.associations {
            charge(&mut associations, 1, u64::from(l.max_relationships))?;
            charge(
                &mut total,
                std::mem::size_of::<SectionAssociation>() as u64,
                cap,
            )?;
            if a.section == 0 || a.section > l.max_document_pages || a.section < previous {
                return invalid();
            }
            previous = a.section;
            let kind = match part.kind {
                DocumentPartKind::Header => 0,
                DocumentPartKind::Footer => 1,
            };
            let reference = match a.reference_type {
                SectionReferenceType::Default => 0,
                SectionReferenceType::First => 1,
                SectionReferenceType::Even => 2,
            };
            if !slots.insert((a.section, kind, reference)) {
                return invalid();
            }
        }
        let first = part.associations[0].section;
        if first < first_section {
            return invalid();
        }
        first_section = first;
    }
    let mut current = 0;
    let mut local = Local::default();
    for segment in &result.segments {
        if segment.kind != SegmentKind::Paragraph {
            return invalid();
        }
        match &segment.location {
            SourceLocation::DocumentPart { part_id, location } => {
                if part_id.0 == 0
                    || part_id.0 < current
                    || part_id.0 as usize > result.document_parts.len()
                {
                    return invalid();
                }
                if part_id.0 != current {
                    current = part_id.0;
                    local = Local::default();
                }
                charge(
                    &mut total,
                    (std::mem::size_of::<DocumentPartId>()
                        + std::mem::size_of::<DocumentPartLocation>()) as u64,
                    cap,
                )?;
                local.location(location, l.max_segments)?;
                if let DocumentPartLocation::TableParagraph { ancestors, .. } = location {
                    let bytes = (ancestors.len() as u64)
                        .checked_mul(12)
                        .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
                    charge(&mut total, bytes, cap)?;
                }
            }
            SourceLocation::Paragraph { index } if current == 0 => {
                local.location(
                    &DocumentPartLocation::Paragraph { index: *index },
                    l.max_segments,
                )?;
            }
            SourceLocation::Heading { index, level } if current == 0 => {
                local.location(
                    &DocumentPartLocation::Heading {
                        index: *index,
                        level: *level,
                    },
                    l.max_segments,
                )?;
            }
            SourceLocation::TableParagraph {
                table,
                row,
                cell,
                paragraph,
                heading_level,
                ancestors,
            } if current == 0 => {
                local.table(
                    *table,
                    *row,
                    *cell,
                    *paragraph,
                    *heading_level,
                    ancestors,
                    l.max_segments,
                )?;
            }
            _ => return invalid(),
        }
    }
    Ok(())
}

#[derive(Default)]
struct Local {
    ordinal: u32,
    tables: BTreeMap<u32, Vec<(u32, u32, u32)>>,
    positions: BTreeMap<u32, (u32, u32)>,
    cells: BTreeMap<(u32, u32), u32>,
    row_minimum: u64,
    cell_minimum: u64,
    paragraphs: BTreeMap<(u32, u32, u32), u32>,
    active: Vec<u32>,
    closed: BTreeSet<u32>,
}
impl Local {
    fn next(&mut self) -> Result<u32> {
        self.ordinal = self
            .ordinal
            .checked_add(1)
            .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
        Ok(self.ordinal)
    }
    fn location(&mut self, location: &DocumentPartLocation, max: u32) -> Result<()> {
        match location {
            DocumentPartLocation::Paragraph { index }
            | DocumentPartLocation::Heading { index, .. } => {
                if let DocumentPartLocation::Heading { level, .. } = location
                    && !(1..=9).contains(level)
                {
                    return invalid();
                }
                if *index != self.next()? {
                    return invalid();
                }
                self.closed.extend(self.active.drain(..));
                Ok(())
            }
            DocumentPartLocation::TableParagraph {
                table,
                row,
                cell,
                paragraph,
                heading_level,
                ancestors,
            } => self.table(
                *table,
                *row,
                *cell,
                *paragraph,
                *heading_level,
                ancestors,
                max,
            ),
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn table(
        &mut self,
        table: u32,
        row: u32,
        cell: u32,
        paragraph: u32,
        heading: Option<u8>,
        ancestors: &[(u32, u32, u32)],
        max: u32,
    ) -> Result<()> {
        self.next()?;
        if ancestors.len() >= 8
            || heading.is_some_and(|h| !(1..=9).contains(&h))
            || paragraph == 0
            || paragraph > max
        {
            return invalid();
        }
        let mut path = Vec::new();
        for (depth, &(t, r, c)) in ancestors
            .iter()
            .chain(std::iter::once(&(table, row, cell)))
            .enumerate()
        {
            if [t, r, c].iter().any(|n| *n == 0 || *n > max)
                || path.contains(&t)
                || self.closed.contains(&t)
            {
                return invalid();
            }
            let parent = &ancestors[..depth];
            if let Some(existing) = self.tables.get(&t) {
                if existing != parent {
                    return invalid();
                }
            } else {
                if self
                    .tables
                    .last_key_value()
                    .is_some_and(|(last, _)| t <= *last)
                {
                    return invalid();
                }
                self.tables.insert(t, parent.to_vec());
            }
            let previous = self.positions.entry(t).or_default();
            if (r, c) < *previous {
                return invalid();
            }
            // Returned ordinals establish lower bounds even when intervening
            // rows/cells emitted no paragraphs. Match the worker's per-part
            // aggregate structural caps, including ancestor tables.
            charge(
                &mut self.row_minimum,
                u64::from(r - previous.0),
                u64::from(max),
            )?;
            let cells = self.cells.entry((t, r)).or_default();
            if c > *cells {
                charge(
                    &mut self.cell_minimum,
                    u64::from(c - *cells),
                    u64::from(max),
                )?;
                *cells = c;
            }
            *previous = (r, c);
            path.push(t);
        }
        self.closed
            .extend(self.active.iter().filter(|t| !path.contains(t)).copied());
        self.active = path;
        let previous = self.paragraphs.entry((table, row, cell)).or_default();
        if previous.checked_add(1) != Some(paragraph) {
            return invalid();
        }
        *previous = paragraph;
        Ok(())
    }
}
