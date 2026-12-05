//! Metadata-only XLSX discovery. Visibility is descriptive, never authorization.
use super::{
    Cancellation, OfficeError, OfficeKind, Package, ResourceBudget, Result, Work, add,
    identify_package_with_xml, part_name,
    xml::{self, Node},
};
use std::collections::{BTreeMap, BTreeSet};

const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const WORKBOOK: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
const WORKSHEET: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const WORKSHEET_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Visible,
    Hidden,
    VeryHidden,
}

#[derive(Debug, PartialEq, Eq)]
struct Worksheet {
    ordinal: u32,
    name: String,
    sheet_id: u32,
    relationship_id: String,
    visibility: Visibility,
    part: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Workbook {
    part: String,
    worksheets: Vec<Worksheet>,
}

#[cfg(test)]
fn discover(data: &[u8], budget: &ResourceBudget, cancel: &Cancellation) -> Result<Workbook> {
    let mut work = Work::new(budget, cancel)?;
    let mut package = Package::open(data, &mut work)?;
    discover_package(&mut package, &mut work)
}

// Keep both objects owned by the caller so later private stages can reuse them.
#[cfg(test)]
fn discover_package(package: &mut Package<'_>, work: &mut Work<'_>) -> Result<Workbook> {
    let info = identify_package_with_xml(package, work, |_, _| Ok(()))?;
    discover_identified(package, work, &info)
}

fn discover_identified(
    package: &mut Package<'_>,
    work: &mut Work<'_>,
    info: &super::Identification,
) -> Result<Workbook> {
    if info.kind != OfficeKind::Xlsx
        || info.content_types.get(&info.main_part).map(|v| v.as_ref()) != Some(WORKBOOK)
    {
        return Err(OfficeError::Unsupported);
    }
    let mut retained = 0;
    let cap = work.budget.limits.max_decoded_text_bytes;
    add(&mut retained, std::mem::size_of::<Workbook>() as u64, cap)?;
    add(&mut retained, info.main_part.len() as u64, cap)?;
    let data = package.read(&info.main_part, work)?;
    let mut sheets = declarations(&data, work, &mut retained)?;
    drop(data);
    let relationships = info
        .relationships
        .get(&info.main_part)
        .ok_or(OfficeError::Missing)?;
    let mut by_id = BTreeMap::new();
    for relationship in relationships {
        work.check()?;
        add(
            &mut retained,
            std::mem::size_of::<(&str, &super::Relationship)>() as u64,
            cap,
        )?;
        by_id.insert(relationship.id.as_str(), relationship);
    }
    let mut targets = BTreeSet::new();
    for sheet in &mut sheets {
        work.check()?;
        let relationship = by_id
            .get(sheet.relationship_id.as_str())
            .ok_or(OfficeError::Missing)?;
        if relationship.kind != WORKSHEET_REL
            || info
                .content_types
                .get(&relationship.target)
                .map(|v| v.as_ref())
                != Some(WORKSHEET)
        {
            return Err(OfficeError::Unsupported);
        }
        part_name(&relationship.target)?;
        if !targets.insert(relationship.target.as_str()) {
            return Err(OfficeError::Xml);
        }
        add(&mut retained, relationship.target.len() as u64, cap)?;
        // Re-read only selected parts, never run another package validation.
        // Both the read and XML parse charge the original cumulative Work.
        let data = package.read(&relationship.target, work)?;
        xml::parse(&data, work, |node| {
            if let Node::Start(e) = node
                && e.depth == 1
                && (e.namespace != S || e.local != "worksheet")
            {
                return Err(OfficeError::Unsupported);
            }
            Ok(())
        })?;
        sheet.part = relationship.target.clone();
    }
    work.check()?;
    Ok(Workbook {
        part: info.main_part.clone(),
        worksheets: sheets,
    })
}

fn declarations(data: &[u8], work: &mut Work<'_>, retained: &mut u64) -> Result<Vec<Worksheet>> {
    let cap = work.budget.limits.max_decoded_text_bytes;
    let count_cap = work
        .budget
        .limits
        .max_document_pages
        .min(work.budget.limits.max_archive_entries)
        .min(work.budget.limits.max_relationships);
    let mut stack: Vec<String> = Vec::new();
    let mut sheets = Vec::new();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut relationships = BTreeSet::new();
    let mut containers = BTreeSet::new();
    xml::parse(data, work, |node| {
        match node {
            Node::Start(e) => {
                if e.namespace != S {
                    return Err(OfficeError::Unsupported);
                }
                match (stack.last().map(String::as_str), e.local.as_str()) {
                    (None, "workbook") => {
                        if !e.attributes.is_empty() {
                            return Err(OfficeError::Unsupported);
                        }
                    }
                    (
                        Some("workbook"),
                        "sheets" | "fileVersion" | "workbookPr" | "bookViews" | "calcPr",
                    ) => {
                        if !containers.insert(e.local.clone()) {
                            return Err(OfficeError::Xml);
                        }
                        if e.local == "sheets" && !e.attributes.is_empty() {
                            return Err(OfficeError::Xml);
                        }
                    }
                    (Some("bookViews"), "workbookView") => {}
                    (Some("sheets"), "sheet") => {
                        let ordinal = u32::try_from(sheets.len())
                            .ok()
                            .and_then(|n| n.checked_add(1))
                            .filter(|n| *n <= count_cap)
                            .ok_or(OfficeError::Limit)?;
                        if e.attributes.keys().any(|(ns, k)| {
                            !((ns.is_empty() && ["name", "sheetId", "state"].contains(&k.as_str()))
                                || (ns == R && k == "id"))
                        }) {
                            return Err(OfficeError::Unsupported);
                        }
                        let name = e.attribute("name").ok_or(OfficeError::Xml)?;
                        if name.is_empty()
                            || name.encode_utf16().count() > 31
                            || name.starts_with('\'')
                            || name.ends_with('\'')
                            || name
                                .chars()
                                .any(|c| c.is_control() || ":\\/?*[]".contains(c))
                        {
                            return Err(OfficeError::Xml);
                        }
                        let id = e.attribute("sheetId").ok_or(OfficeError::Xml)?;
                        if !id.bytes().all(|c| c.is_ascii_digit()) {
                            return Err(OfficeError::Xml);
                        }
                        let sheet_id = id
                            .parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or(OfficeError::Xml)?;
                        let relationship_id = e
                            .attributes
                            .get(&(R.into(), "id".into()))
                            .ok_or(OfficeError::Xml)?;
                        if relationship_id.is_empty()
                            || relationship_id.len() > 1024
                            || relationship_id.chars().any(char::is_whitespace)
                        {
                            return Err(OfficeError::Xml);
                        }
                        let visibility = match e.attribute("state") {
                            None | Some("visible") => Visibility::Visible,
                            Some("hidden") => Visibility::Hidden,
                            Some("veryHidden") => Visibility::VeryHidden,
                            _ => return Err(OfficeError::Xml),
                        };
                        // Conservative Unicode case key; no locale or normalization dependency.
                        let key: String = name
                            .chars()
                            .flat_map(char::to_uppercase)
                            .flat_map(char::to_lowercase)
                            .collect();
                        add(retained, std::mem::size_of::<Worksheet>() as u64, cap)?;
                        add(retained, name.len() as u64, cap)?;
                        add(retained, key.len() as u64, cap)?;
                        add(
                            retained,
                            (relationship_id.len() as u64)
                                .checked_mul(2)
                                .ok_or(OfficeError::Limit)?,
                            cap,
                        )?;
                        if !ids.insert(sheet_id)
                            || !names.insert(key)
                            || !relationships.insert(relationship_id.clone())
                        {
                            return Err(OfficeError::Xml);
                        }
                        sheets.push(Worksheet {
                            ordinal,
                            name: name.into(),
                            sheet_id,
                            relationship_id: relationship_id.clone(),
                            visibility,
                            part: String::new(),
                        });
                    }
                    _ => return Err(OfficeError::Unsupported),
                }
                stack.push(e.local);
            }
            Node::End => {
                stack.pop().ok_or(OfficeError::Xml)?;
            }
            Node::Text(t) if !t.trim().is_empty() => return Err(OfficeError::Xml),
            _ => {}
        }
        Ok(())
    })?;
    if !stack.is_empty() || sheets.is_empty() || !containers.contains("sheets") {
        return Err(OfficeError::Xml);
    }
    work.check()?;
    Ok(sheets)
}

#[cfg(test)]
#[path = "xlsx/tests.rs"]
mod tests;

mod cells;

pub(crate) fn extract(
    request: &crate::ExtractionRequest,
    budget: &ResourceBudget,
    cancellation: &Cancellation,
) -> crate::ExtractionResult {
    cells::extract_public(request, budget, cancellation)
}
