//! Synthetic DOCX core. This module is not registered in the worker registry.
use super::{
    OfficeError, OfficeKind, Work, identify_package_with_xml, package::Package, xml, xml::Node,
};
use crate::{
    Cancellation, DocumentPartId, DocumentPartKind, DocumentPartLocation, DocumentPartMetadata,
    ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState, ExtractionStatistics,
    ResourceBudget, SectionAssociation, SectionReferenceType, SegmentKind, SourceLocation,
    TextSegment,
};
use std::{collections::BTreeMap, time::Instant};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReferenceKind {
    Header,
    Footer,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReferenceType {
    Default,
    First,
    Even,
}
#[derive(Debug, PartialEq, Eq)]
struct SectionReference {
    section: u32,
    kind: ReferenceKind,
    reference_type: ReferenceType,
    relationship_id: String,
}
#[derive(Default)]
struct SectionReferences {
    sections: u32,
    values: Vec<SectionReference>,
    final_seen: bool,
    paragraph_seen: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct ResolvedPart {
    name: String,
    kind: ReferenceKind,
    associations: Vec<(u32, ReferenceType)>,
}

fn resolve_references(
    info: &super::Identification,
    references: &SectionReferences,
    work: &Work<'_>,
) -> super::Result<Vec<ResolvedPart>> {
    let mut parts: Vec<ResolvedPart> = Vec::new();
    let mut indices: BTreeMap<&str, usize> = BTreeMap::new();
    let relationships = info.relationships.get(&info.main_part);
    for reference in &references.values {
        work.check()?;
        let matches: Vec<_> = relationships
            .into_iter()
            .flatten()
            .filter(|r| r.id == reference.relationship_id)
            .collect();
        if matches.len() != 1 {
            return Err(OfficeError::Missing);
        }
        let relationship = matches[0];
        let kind = match reference.kind {
            ReferenceKind::Header => PartKind::Header,
            ReferenceKind::Footer => PartKind::Footer,
        };
        if relationship.kind != kind.role() {
            return Err(OfficeError::Unsupported);
        }
        validate_part(info, &relationship.target, kind)?;
        if let Some(index) = indices.get(relationship.target.as_str()) {
            let part = &mut parts[*index];
            if part.kind != reference.kind {
                return Err(OfficeError::Unsupported);
            }
            part.associations
                .push((reference.section, reference.reference_type));
        } else {
            if parts.len() >= work.budget.limits.max_archive_entries as usize {
                return Err(OfficeError::Limit);
            }
            indices.insert(relationship.target.as_str(), parts.len());
            parts.push(ResolvedPart {
                name: relationship.target.clone(),
                kind: reference.kind,
                associations: vec![(reference.section, reference.reference_type)],
            });
        }
    }
    work.check()?;
    Ok(parts)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PartKind {
    #[default]
    Document,
    Header,
    Footer,
}
impl PartKind {
    fn root(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Header => "hdr",
            Self::Footer => "ftr",
        }
    }
    fn content_type(self) -> &'static str {
        match self {
            Self::Document => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
            }
            Self::Header => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"
            }
            Self::Footer => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"
            }
        }
    }
    fn role(self) -> &'static str {
        match self {
            Self::Document => super::OFFICE_REL,
            Self::Header => {
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header"
            }
            Self::Footer => {
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer"
            }
        }
    }
}
fn validate_part(info: &super::Identification, name: &str, kind: PartKind) -> super::Result<()> {
    if info.content_types.get(name).map(|v| v.as_ref()) != Some(kind.content_type()) {
        return Err(OfficeError::Unsupported);
    }
    let source = if kind == PartKind::Document {
        ""
    } else {
        &info.main_part
    };
    if kind == PartKind::Document && name != info.main_part {
        return Err(OfficeError::Missing);
    }
    if !info
        .relationships
        .get(source)
        .is_some_and(|r| r.iter().any(|r| r.kind == kind.role() && r.target == name))
    {
        return Err(OfficeError::Missing);
    }
    Ok(())
}

#[derive(Default)]
struct Part {
    kind: PartKind,
    stack: Vec<String>,
    paragraphs: Vec<TextSegment>,
    paragraph: Option<String>,
    text: Option<(String, bool)>,
    body_seen: bool,
    properties: Vec<(Option<u8>, Option<String>)>,
    direct: Option<u8>,
    style: Option<String>,
    ignore_depth: usize,
    tables: Vec<TableState>,
    table_count: u32,
    row_count: u32,
    cell_count: u32,
    sections: SectionReferences,
}

#[derive(Default)]
struct TableState {
    id: u32,
    row: u32,
    cell: u32,
    paragraph: u32,
    grid: u32,
    span: bool,
    merge: bool,
    properties_seen: bool,
    grid_seen: bool,
    row_properties_seen: bool,
    cell_properties_seen: bool,
    cell_content: bool,
    row_width: u32,
    inferred_width: Option<u32>,
    cell_span: u32,
    merge_mode: u8,
    previous_merges: std::collections::BTreeSet<(u32, u32)>,
    next_merges: std::collections::BTreeSet<(u32, u32)>,
}

impl Part {
    fn append(&mut self, value: &str, total: &mut u64, limit: u64) -> super::Result<()> {
        let paragraph = self.paragraph.as_mut().ok_or(OfficeError::Xml)?;
        *total = total
            .checked_add(value.len() as u64)
            .filter(|v| *v <= limit)
            .ok_or(OfficeError::Limit)?;
        paragraph
            .try_reserve(value.len())
            .map_err(|_| OfficeError::Limit)?;
        paragraph.push_str(value);
        Ok(())
    }
    fn event(
        &mut self,
        node: &Node,
        total: &mut u64,
        output: u64,
        segments: u32,
        count: &mut u32,
        section_limits: (u32, u32),
    ) -> super::Result<()> {
        match node {
            Node::Start(e) => {
                if e.namespace != W {
                    return Err(OfficeError::Unsupported);
                }
                let parent = self.stack.last().map(String::as_str);
                if self.sections.final_seen && parent == Some("body") {
                    return Err(OfficeError::Xml);
                }
                if self.ignore_depth > 0 {
                    if !format_child(
                        self.stack.last().map(String::as_str).unwrap_or(""),
                        &e.local,
                    ) {
                        return Err(OfficeError::Unsupported);
                    }
                    self.ignore_depth += 1;
                    self.stack.push(e.local.clone());
                    return Ok(());
                }
                match (parent, e.local.as_str()) {
                    (None, root) if root == self.kind.root() => {}
                    (Some("document"), "body") if !self.body_seen => self.body_seen = true,
                    (Some("body" | "tc" | "hdr" | "ftr"), "p") => {
                        self.sections.paragraph_seen = false;
                        if parent == Some("tc") {
                            self.tables.last_mut().ok_or(OfficeError::Xml)?.cell_content = true;
                        }
                        *count = count
                            .checked_add(1)
                            .filter(|v| *v <= segments)
                            .ok_or(OfficeError::Limit)?;
                        self.paragraph = Some(String::new());
                        self.direct = None;
                        self.style = None;
                    }
                    (Some("body" | "tc" | "hdr" | "ftr"), "tbl") => {
                        if parent == Some("tc") {
                            self.tables.last_mut().ok_or(OfficeError::Xml)?.cell_content = true;
                        }
                        if self.tables.len() >= 8 {
                            return Err(OfficeError::Limit);
                        }
                        self.table_count = self
                            .table_count
                            .checked_add(1)
                            .filter(|n| *n <= segments)
                            .ok_or(OfficeError::Limit)?;
                        self.tables.push(TableState {
                            id: self.table_count,
                            ..TableState::default()
                        });
                    }
                    (Some("tbl"), "tblPr") => {
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        if t.properties_seen || t.grid_seen || t.row != 0 {
                            return Err(OfficeError::Xml);
                        }
                        t.properties_seen = true;
                        self.ignore_depth = 1;
                    }
                    (Some("tr"), "trPr") => {
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        if t.row_properties_seen || t.cell != 0 {
                            return Err(OfficeError::Xml);
                        }
                        t.row_properties_seen = true;
                        self.ignore_depth = 1;
                    }
                    (Some("tbl"), "tblGrid") => {
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        if t.grid_seen || t.row != 0 {
                            return Err(OfficeError::Xml);
                        }
                        t.grid_seen = true;
                    }
                    (Some("tc"), "tcPr") => {
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        if t.cell_properties_seen || t.cell_content {
                            return Err(OfficeError::Xml);
                        }
                        t.cell_properties_seen = true;
                    }
                    (Some("tblGrid"), "gridCol") => {
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        t.grid = t
                            .grid
                            .checked_add(1)
                            .filter(|n| *n <= segments)
                            .ok_or(OfficeError::Limit)?;
                    }
                    (Some("tbl"), "tr") => {
                        self.row_count = self
                            .row_count
                            .checked_add(1)
                            .filter(|n| *n <= segments)
                            .ok_or(OfficeError::Limit)?;
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        t.row = t.row.checked_add(1).ok_or(OfficeError::Limit)?;
                        t.cell = 0;
                        t.row_width = 0;
                        t.row_properties_seen = false;
                        t.next_merges.clear();
                    }
                    (Some("tr"), "tc") => {
                        #[cfg(test)]
                        TABLE_STEP.with(|hook| {
                            if let Some(hook) = hook.borrow().as_ref() {
                                hook();
                            }
                        });
                        self.cell_count = self
                            .cell_count
                            .checked_add(1)
                            .filter(|n| *n <= segments)
                            .ok_or(OfficeError::Limit)?;
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        t.cell = t.cell.checked_add(1).ok_or(OfficeError::Limit)?;
                        t.paragraph = 0;
                        t.span = false;
                        t.merge = false;
                        t.cell_properties_seen = false;
                        t.cell_content = false;
                        t.cell_span = 1;
                        t.merge_mode = 0;
                    }
                    (Some("tcPr"), "gridSpan") => {
                        let span = attr(e, "val")?
                            .parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0 && *n <= segments)
                            .ok_or(OfficeError::Limit)?;
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        if t.span {
                            return Err(OfficeError::Xml);
                        }
                        t.span = true;
                        t.cell_span = span;
                    }
                    (Some("tcPr"), "vMerge") => {
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        if t.merge {
                            return Err(OfficeError::Xml);
                        }
                        t.merge = true;
                        if let Some(value) = e.attributes.get(&(W.into(), "val".into()))
                            && !matches!(value.as_str(), "restart" | "continue")
                        {
                            return Err(OfficeError::Xml);
                        }
                        t.merge_mode = if e
                            .attributes
                            .get(&(W.into(), "val".into()))
                            .is_some_and(|v| v == "restart")
                        {
                            1
                        } else {
                            2
                        };
                    }
                    (Some("tcPr"), "tcW" | "vAlign" | "shd" | "tcMar" | "textDirection") => {
                        self.ignore_depth = 1
                    }
                    (Some("p"), "pPr") => {}
                    (Some("body"), "sectPr") | (Some("pPr"), "sectPr")
                        if self.kind == PartKind::Document =>
                    {
                        if parent == Some("pPr") {
                            if self.stack.len() != 4
                                || self.stack.get(1).map(String::as_str) != Some("body")
                                || self.sections.paragraph_seen
                            {
                                return Err(OfficeError::Xml);
                            }
                            self.sections.paragraph_seen = true;
                        } else {
                            self.sections.final_seen = true;
                        }
                        self.sections.sections = self
                            .sections
                            .sections
                            .checked_add(1)
                            .filter(|v| *v <= section_limits.0)
                            .ok_or(OfficeError::Limit)?;
                    }
                    (Some("sectPr"), "headerReference" | "footerReference") => {
                        let kind = if e.local == "headerReference" {
                            ReferenceKind::Header
                        } else {
                            ReferenceKind::Footer
                        };
                        let reference_type = match e
                            .attributes
                            .get(&(W.into(), "type".into()))
                            .map(String::as_str)
                        {
                            Some("default") => ReferenceType::Default,
                            Some("first") => ReferenceType::First,
                            Some("even") => ReferenceType::Even,
                            _ => return Err(OfficeError::Xml),
                        };
                        let id = e
                            .attributes
                            .get(&(REL.into(), "id".into()))
                            .filter(|id| !id.is_empty() && id.len() <= 1024)
                            .ok_or(OfficeError::Xml)?;
                        if e.attributes.len() != 2 || id.chars().any(char::is_whitespace) {
                            return Err(OfficeError::Xml);
                        }
                        if self.sections.values.len() >= section_limits.1 as usize {
                            return Err(OfficeError::Limit);
                        }
                        if self
                            .sections
                            .values
                            .iter()
                            .rev()
                            .take_while(|r| r.section == self.sections.sections)
                            .any(|r| r.kind == kind && r.reference_type == reference_type)
                        {
                            return Err(OfficeError::Xml);
                        }
                        self.sections.values.push(SectionReference {
                            section: self.sections.sections,
                            kind,
                            reference_type,
                            relationship_id: id.clone(),
                        });
                    }
                    (Some("pPr"), "outlineLvl") => {
                        if self.direct.is_some() {
                            return Err(OfficeError::Xml);
                        }
                        self.direct = Some(outline(e)?);
                    }
                    (Some("pPr"), "pStyle") => {
                        if self.style.is_some() {
                            return Err(OfficeError::Xml);
                        }
                        self.style = Some(attr(e, "val")?.to_owned());
                    }
                    (
                        Some("pPr"),
                        "jc"
                        | "ind"
                        | "spacing"
                        | "keepNext"
                        | "keepLines"
                        | "widowControl"
                        | "contextualSpacing"
                        | "pageBreakBefore"
                        | "snapToGrid"
                        | "textAlignment"
                        | "bidi"
                        | "suppressAutoHyphens"
                        | "shd"
                        | "pBdr"
                        | "tabs",
                    ) => self.ignore_depth = 1,
                    (Some("p"), "r" | "hyperlink") | (Some("hyperlink"), "r") => {}
                    (Some("r"), "t") => {
                        let preserve = match e
                            .attributes
                            .get(&(XML.into(), "space".into()))
                            .map(String::as_str)
                        {
                            None | Some("default") => false,
                            Some("preserve") => true,
                            _ => return Err(OfficeError::Xml),
                        };
                        self.text = Some((String::new(), preserve));
                    }
                    (Some("r"), "tab") => self.append("\t", total, output)?,
                    (Some("r"), "br" | "cr") => self.append("\n", total, output)?,
                    // Fail explicitly on structures whose text semantics are
                    // outside this core, including tables and tracked changes.
                    _ => return Err(OfficeError::Unsupported),
                }
                self.stack.push(e.local.clone());
            }
            Node::Text(value) => {
                if self.ignore_depth > 0 {
                    if !value.trim().is_empty() {
                        return Err(OfficeError::Unsupported);
                    }
                    return Ok(());
                }
                if self.stack.last().is_some_and(|s| s == "t") {
                    let (text, _) = self.text.as_mut().ok_or(OfficeError::Xml)?;
                    // Bound temporary text before allocation, including text
                    // eventually trimmed under xml:space="default".
                    if (text.len() as u64)
                        .checked_add(value.len() as u64)
                        .is_none_or(|v| v > output.saturating_sub(*total))
                    {
                        return Err(OfficeError::Limit);
                    }
                    text.try_reserve(value.len())
                        .map_err(|_| OfficeError::Limit)?;
                    text.push_str(value);
                } else if !value.trim().is_empty() {
                    return Err(OfficeError::Xml);
                }
            }
            Node::End => {
                let name = self.stack.pop().ok_or(OfficeError::Xml)?;
                if self.ignore_depth > 0 {
                    self.ignore_depth -= 1;
                    return Ok(());
                }
                if name == "t" {
                    let (value, preserve) = self.text.take().ok_or(OfficeError::Xml)?;
                    let value = if preserve {
                        value.as_str()
                    } else {
                        value.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
                    };
                    self.append(value, total, output)?;
                } else if name == "p" {
                    let text = self.paragraph.take().ok_or(OfficeError::Xml)?;
                    let index = u32::try_from(self.paragraphs.len())
                        .ok()
                        .and_then(|n| n.checked_add(1))
                        .ok_or(OfficeError::Limit)?;
                    let location = if self.stack.last().is_some_and(|s| s == "tc") {
                        let ancestors = self
                            .tables
                            .iter()
                            .take(self.tables.len().saturating_sub(1))
                            .map(|t| (t.id, t.row, t.cell))
                            .collect();
                        let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                        t.paragraph = t.paragraph.checked_add(1).ok_or(OfficeError::Limit)?;
                        SourceLocation::TableParagraph {
                            table: t.id,
                            row: t.row,
                            cell: t.cell,
                            paragraph: t.paragraph,
                            heading_level: None,
                            ancestors,
                        }
                    } else {
                        SourceLocation::Paragraph { index }
                    };
                    self.paragraphs.push(TextSegment {
                        kind: SegmentKind::Paragraph,
                        location,
                        text,
                    });
                    self.properties
                        .push((self.direct.take(), self.style.take()));
                } else if name == "tbl" {
                    let table = self.tables.pop().ok_or(OfficeError::Xml)?;
                    if table.row == 0 {
                        return Err(OfficeError::Unsupported);
                    }
                } else if name == "tblGrid" {
                    if self.tables.last().ok_or(OfficeError::Xml)?.grid == 0 {
                        return Err(OfficeError::Xml);
                    }
                } else if name == "tc" {
                    let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                    let start = t.row_width;
                    let end = start
                        .checked_add(t.cell_span)
                        .filter(|v| *v <= segments)
                        .ok_or(OfficeError::Limit)?;
                    if t.grid_seen && end > t.grid {
                        return Err(OfficeError::Xml);
                    }
                    if t.merge_mode == 2 && !t.previous_merges.contains(&(start, end)) {
                        return Err(OfficeError::Xml);
                    }
                    if t.merge_mode != 0 {
                        t.next_merges.insert((start, end));
                    }
                    t.row_width = end;
                } else if name == "tr" {
                    let t = self.tables.last_mut().ok_or(OfficeError::Xml)?;
                    if t.cell == 0 {
                        return Err(OfficeError::Xml);
                    }
                    let width = if t.grid_seen {
                        t.grid
                    } else {
                        *t.inferred_width.get_or_insert(t.row_width)
                    };
                    if t.row_width != width {
                        return Err(OfficeError::Xml);
                    }
                    std::mem::swap(&mut t.previous_merges, &mut t.next_merges);
                }
            }
        }
        Ok(())
    }
}

fn attr<'a>(e: &'a super::xml::Element, key: &str) -> super::Result<&'a str> {
    e.attributes
        .get(&(W.into(), key.into()))
        .map(String::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or(OfficeError::Xml)
}
fn outline(e: &super::xml::Element) -> super::Result<u8> {
    attr(e, "val")?
        .parse::<u8>()
        .ok()
        .filter(|v| *v <= 9)
        .ok_or(OfficeError::Xml)
}

#[derive(Default)]
struct Style {
    base: Option<String>,
    outline: Option<u8>,
    default: bool,
    kind: String,
}
#[derive(Default)]
struct Styles {
    stack: Vec<String>,
    values: BTreeMap<String, Style>,
    current: Option<(String, Style)>,
    default: Option<String>,
    default_types: std::collections::BTreeSet<String>,
    ignored: usize,
}
impl Styles {
    fn event(&mut self, node: &Node, max: u32) -> super::Result<()> {
        match node {
            Node::Start(e) => {
                if e.namespace != W {
                    return Err(OfficeError::Unsupported);
                }
                if self.ignored > 0 {
                    if !format_child(
                        self.stack.last().map(String::as_str).unwrap_or(""),
                        &e.local,
                    ) {
                        return Err(OfficeError::Unsupported);
                    }
                    self.ignored = self.ignored.checked_add(1).ok_or(OfficeError::Limit)?;
                    self.stack.push(e.local.clone());
                    return Ok(());
                }
                let parent = self.stack.last().map(String::as_str);
                match (parent, e.local.as_str()) {
                    (None, "styles") => {}
                    (Some("styles"), "style") => {
                        let kind = attr(e, "type")?;
                        if !["paragraph", "character", "table", "numbering"].contains(&kind) {
                            return Err(OfficeError::Unsupported);
                        }
                        if self.values.len() >= max as usize {
                            return Err(OfficeError::Limit);
                        }
                        let id = attr(e, "styleId")?.to_owned();
                        let default = match e
                            .attributes
                            .get(&(W.into(), "default".into()))
                            .map(String::as_str)
                        {
                            None | Some("0" | "false" | "off") => false,
                            Some("1" | "true" | "on") => true,
                            _ => return Err(OfficeError::Xml),
                        };
                        self.current = Some((
                            id,
                            Style {
                                default,
                                kind: kind.to_owned(),
                                ..Style::default()
                            },
                        ));
                    }
                    (Some("style"), "basedOn") => {
                        let style = &mut self.current.as_mut().ok_or(OfficeError::Xml)?.1;
                        if style.base.replace(attr(e, "val")?.to_owned()).is_some() {
                            return Err(OfficeError::Xml);
                        }
                    }
                    (Some("style"), "pPr") => {}
                    (Some("pPr"), "outlineLvl") => {
                        let style = &mut self.current.as_mut().ok_or(OfficeError::Xml)?.1;
                        if style.outline.replace(outline(e)?).is_some() {
                            return Err(OfficeError::Xml);
                        }
                    }
                    (
                        Some("style"),
                        "name" | "aliases" | "qFormat" | "uiPriority" | "semiHidden"
                        | "unhideWhenUsed" | "next" | "link" | "rsid",
                    ) => {}
                    (Some("styles"), "docDefaults" | "latentStyles")
                    | (Some("style"), "rPr" | "tblPr" | "trPr" | "tcPr" | "tblStylePr") => {
                        self.ignored = 1
                    }
                    (Some("pPr"), property) if formatting(property) => self.ignored = 1,
                    _ => return Err(OfficeError::Unsupported),
                }
                self.stack.push(e.local.clone());
            }
            Node::End => {
                let ended = self.stack.pop().ok_or(OfficeError::Xml)?;
                if self.ignored > 0 {
                    self.ignored -= 1;
                    return Ok(());
                }
                if ended == "style" {
                    let (id, style) = self.current.take().ok_or(OfficeError::Xml)?;
                    if style.default {
                        if !self.default_types.insert(style.kind.clone()) {
                            return Err(OfficeError::Xml);
                        }
                        if style.kind == "paragraph" {
                            self.default = Some(id.clone());
                        }
                    }
                    if self.values.insert(id, style).is_some() {
                        return Err(OfficeError::Xml);
                    }
                }
            }
            Node::Text(t) if !t.trim().is_empty() => return Err(OfficeError::Xml),
            _ => {}
        }
        Ok(())
    }
    fn level(&self, id: &str, work: &Work<'_>) -> super::Result<Option<u8>> {
        let mut seen = std::collections::BTreeSet::new();
        let mut current = Some(id);
        let mut result = None;
        while let Some(name) = current {
            work.check()?;
            if !seen.insert(name) {
                return Err(OfficeError::Xml);
            }
            if seen.len() > work.budget.limits.max_relationship_depth as usize {
                return Err(OfficeError::Limit);
            }
            let Some(style) = self.values.get(name) else {
                break;
            };
            #[cfg(test)]
            STYLE_STEP.with(|hook| {
                if let Some(hook) = hook.borrow().as_ref() {
                    hook();
                }
            });
            if style.kind != "paragraph" {
                return Err(OfficeError::Xml);
            }
            if result.is_none() {
                result = style.outline;
            }
            current = style.base.as_deref();
        }
        Ok(result)
    }
}

#[cfg(test)]
thread_local! { static STYLE_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }
#[cfg(test)]
thread_local! { static TABLE_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }

#[cfg(test)]
thread_local! { static PUBLIC_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }

fn format_child(parent: &str, child: &str) -> bool {
    match parent {
        "docDefaults" => matches!(child, "rPrDefault" | "pPrDefault"),
        "rPrDefault" => child == "rPr",
        "pPrDefault" => child == "pPr",
        "latentStyles" => child == "lsdException",
        "tblStylePr" => matches!(child, "pPr" | "rPr" | "tblPr" | "trPr" | "tcPr"),
        "pPr" => matches!(
            child,
            "jc" | "ind"
                | "spacing"
                | "keepNext"
                | "keepLines"
                | "widowControl"
                | "contextualSpacing"
                | "pageBreakBefore"
                | "snapToGrid"
                | "textAlignment"
                | "bidi"
                | "suppressAutoHyphens"
                | "shd"
                | "pBdr"
                | "tabs"
                | "numPr"
        ),
        "rPr" => matches!(
            child,
            "b" | "bCs"
                | "i"
                | "iCs"
                | "caps"
                | "smallCaps"
                | "strike"
                | "dstrike"
                | "outline"
                | "shadow"
                | "emboss"
                | "imprint"
                | "noProof"
                | "snapToGrid"
                | "color"
                | "sz"
                | "szCs"
                | "u"
                | "rFonts"
                | "lang"
                | "spacing"
                | "kern"
                | "position"
                | "highlight"
                | "vertAlign"
                | "shd"
                | "bdr"
        ),
        "pBdr" | "tblBorders" => matches!(
            child,
            "top" | "bottom" | "left" | "right" | "between" | "bar" | "insideH" | "insideV"
        ),
        "tabs" => child == "tab",
        "numPr" => matches!(child, "ilvl" | "numId"),
        "tblPr" => matches!(
            child,
            "tblBorders"
                | "tblW"
                | "tblInd"
                | "tblCellMar"
                | "tblLook"
                | "tblLayout"
                | "tblCellSpacing"
                | "shd"
                | "jc"
        ),
        "tblCellMar" | "tcMar" => matches!(child, "top" | "bottom" | "left" | "right"),
        "trPr" => matches!(child, "cantSplit" | "trHeight"),
        "tcPr" => matches!(
            child,
            "tcMar" | "gridSpan" | "vAlign" | "textDirection" | "shd"
        ),
        _ => false,
    }
}

// Only formatting and metadata elements are ignored. Unknown elements and
// foreign namespaces still fail after the common bounded XML validation.
fn formatting(name: &str) -> bool {
    matches!(
        name,
        "rPr"
            | "rPrDefault"
            | "pPr"
            | "pPrDefault"
            | "docDefaults"
            | "latentStyles"
            | "lsdException"
            | "tblPr"
            | "trPr"
            | "tcPr"
            | "tblStylePr"
            | "name"
            | "aliases"
            | "b"
            | "bCs"
            | "i"
            | "iCs"
            | "caps"
            | "smallCaps"
            | "strike"
            | "dstrike"
            | "outline"
            | "shadow"
            | "emboss"
            | "imprint"
            | "noProof"
            | "snapToGrid"
            | "color"
            | "sz"
            | "szCs"
            | "u"
            | "rFonts"
            | "lang"
            | "spacing"
            | "kern"
            | "position"
            | "highlight"
            | "vertAlign"
            | "shd"
            | "bdr"
            | "jc"
            | "ind"
            | "keepNext"
            | "keepLines"
            | "widowControl"
            | "contextualSpacing"
            | "pageBreakBefore"
            | "textAlignment"
            | "bidi"
            | "suppressAutoHyphens"
            | "pBdr"
            | "top"
            | "bottom"
            | "left"
            | "right"
            | "between"
            | "bar"
            | "tabs"
            | "tab"
            | "numPr"
            | "ilvl"
            | "numId"
            | "tblBorders"
            | "insideH"
            | "insideV"
            | "tblW"
            | "tblInd"
            | "tblCellMar"
            | "tcMar"
            | "gridSpan"
            | "vAlign"
            | "cantSplit"
            | "trHeight"
            | "tblLook"
            | "tblLayout"
            | "tblCellSpacing"
            | "textDirection"
    )
}

/// Extracts a deliberately restricted DOCX core from supplied bytes. It has no
/// filesystem access and is not a registered or contained production parser.
pub(crate) fn extract(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> ExtractionResult {
    public_result(request, budget, cancel)
}

// Local locations are meaningful only together with the enclosing part identity.
// Task 4B.3 will map these staged parts into unambiguous public locations.
#[derive(Debug, PartialEq, Eq)]
struct StagedPart {
    identity: ResolvedPart,
    segments: Vec<TextSegment>,
}

#[derive(Debug, PartialEq, Eq)]
struct StagedDocument {
    body: Vec<TextSegment>,
    parts: Vec<StagedPart>,
    output_text_bytes: u64,
    segment_count: u32,
}

fn validate_finished_part(part: &Part) -> super::Result<()> {
    if (part.kind == PartKind::Document && !part.body_seen)
        || !part.stack.is_empty()
        || part.paragraph.is_some()
        || part.text.is_some()
        || !part.tables.is_empty()
        || part.ignore_depth != 0
        || part.paragraphs.len() != part.properties.len()
    {
        return Err(OfficeError::Xml);
    }
    Ok(())
}

fn resolve_headings(
    part: &mut Part,
    selected: Option<&Styles>,
    work: &Work<'_>,
) -> super::Result<()> {
    for (segment, (direct, style)) in part.paragraphs.iter_mut().zip(&part.properties) {
        work.check()?;
        let inherited = if let Some(styles) = selected {
            match style.as_deref().or(styles.default.as_deref()) {
                Some(id) => styles.level(id, work)?,
                None => None,
            }
        } else {
            None
        };
        let level = direct.or(inherited);
        if let Some(level @ 0..=8) = level {
            match &mut segment.location {
                SourceLocation::Paragraph { index } => {
                    segment.location = SourceLocation::Heading {
                        index: *index,
                        level: level + 1,
                    }
                }
                SourceLocation::TableParagraph { heading_level, .. } => {
                    *heading_level = Some(level + 1)
                }
                _ => return Err(OfficeError::Xml),
            }
        }
    }
    Ok(())
}

fn read_selected_part(
    package: &mut Package<'_>,
    work: &mut Work<'_>,
    info: &super::Identification,
    resolved: &ResolvedPart,
    bytes: &mut u64,
    count: &mut u32,
) -> super::Result<Part> {
    let kind = match resolved.kind {
        ReferenceKind::Header => PartKind::Header,
        ReferenceKind::Footer => PartKind::Footer,
    };
    validate_part(info, &resolved.name, kind)?;
    let mut part = Part {
        kind,
        ..Part::default()
    };
    let data = package.read(&resolved.name, work)?;
    let limits = &work.budget.limits;
    xml::parse(&data, work, |node| {
        part.event(
            &node,
            bytes,
            limits.max_output_text_bytes,
            limits.max_segments,
            count,
            (limits.max_document_pages, limits.max_relationships),
        )
    })?;
    validate_finished_part(&part)?;
    work.check()?;
    Ok(part)
}

fn extract_part(
    data: &[u8],
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> super::Result<StagedDocument> {
    let mut work = Work::new(budget, cancel)?;
    let mut package = Package::open(data, &mut work)?;
    let mut parts: BTreeMap<String, Part> = BTreeMap::new();
    let mut bytes = 0u64;
    let mut count = 0u32;
    let mut candidate: Option<String> = None;
    let mut styles: BTreeMap<String, Styles> = BTreeMap::new();
    let info = identify_package_with_xml(&mut package, &mut work, |name, node| {
        if let Node::Start(e) = node
            && e.depth == 1
            && e.namespace == W
            && e.local == "styles"
        {
            if !styles.is_empty() {
                return Err(OfficeError::Unsupported);
            }
            styles.insert(name.to_owned(), Styles::default());
        }
        if let Some(style) = styles.get_mut(name) {
            style.event(
                node,
                budget.limits.max_xml_events.min(u64::from(u32::MAX)) as u32,
            )?;
        }
        if let Node::Start(e) = node
            && e.depth == 1
            && e.namespace == W
            && e.local == PartKind::Document.root()
        {
            // Keep the candidate selection bounded and reject ambiguous
            // Word document roots instead of allocating multiple results.
            if candidate.is_some() {
                return Err(OfficeError::Unsupported);
            }
            candidate = Some(name.to_owned());
            parts.insert(
                name.to_owned(),
                Part {
                    kind: PartKind::Document,
                    ..Part::default()
                },
            );
        }
        if let Some(part) = parts.get_mut(name) {
            part.event(
                node,
                &mut bytes,
                budget.limits.max_output_text_bytes,
                budget.limits.max_segments,
                &mut count,
                (
                    budget.limits.max_document_pages,
                    budget.limits.max_relationships,
                ),
            )?;
        }
        Ok(())
    })?;
    work.check()?;
    if info.kind != OfficeKind::Docx {
        return Err(OfficeError::Unsupported);
    }
    let name = &info.main_part;
    validate_part(&info, name, PartKind::Document)?;
    let mut part = parts.remove(name).ok_or(OfficeError::Missing)?;
    validate_finished_part(&part)?;
    let resolved = resolve_references(&info, &part.sections, &work)?;
    let relations = info.relationships.get(&info.main_part);
    let mut targets = relations.into_iter().flatten().filter(|r| {
        r.kind == "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles"
    });
    let styles_target = targets.next().map(|r| r.target.as_str());
    if targets.next().is_some() {
        return Err(OfficeError::Xml);
    }
    let selected = match styles_target {
        Some(target) => Some(styles.get(target).ok_or(OfficeError::Xml)?),
        None if styles.is_empty() => None,
        None => return Err(OfficeError::Unsupported),
    };
    if let Some(styles) = selected {
        for (id, style) in &styles.values {
            if let Some(base) = style.base.as_ref().and_then(|id| styles.values.get(id))
                && base.kind != style.kind
            {
                return Err(OfficeError::Xml);
            }
            if style.kind == "paragraph" {
                styles.level(id, &work)?;
            }
        }
    }
    resolve_headings(&mut part, selected, &work)?;
    let mut selected_parts = Vec::new();
    for identity in resolved {
        work.check()?;
        let mut selected_part = read_selected_part(
            &mut package,
            &mut work,
            &info,
            &identity,
            &mut bytes,
            &mut count,
        )?;
        resolve_headings(&mut selected_part, selected, &work)?;
        selected_parts.push(StagedPart {
            identity,
            segments: selected_part.paragraphs,
        });
    }
    work.check()?;
    Ok(StagedDocument {
        body: part.paragraphs,
        parts: selected_parts,
        output_text_bytes: bytes,
        segment_count: count,
    })
}

type PublicDocument = (Vec<TextSegment>, Vec<DocumentPartMetadata>, u64, u32);

fn publish_document(
    document: StagedDocument,
    budget: &ResourceBudget,
    cancel: &Cancellation,
    started: Instant,
) -> super::Result<PublicDocument> {
    let check = || {
        if cancel.is_cancelled() {
            return Err(OfficeError::Cancelled);
        }
        if started.elapsed() >= budget.limits.parsing_duration {
            return Err(OfficeError::TimedOut);
        }
        Ok(())
    };
    let mut metadata_bytes = 0;
    let mut segments = document.body;
    let mut metadata = Vec::new();
    for part in document.parts {
        #[cfg(test)]
        PUBLIC_STEP.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        check()?;
        let id = DocumentPartId(
            u32::try_from(metadata.len())
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(OfficeError::Limit)?,
        );
        if metadata.len() >= budget.limits.max_archive_entries as usize
            || part.identity.associations.len() > budget.limits.max_relationships as usize
        {
            return Err(OfficeError::Limit);
        }
        // Charge owned metadata and added location representation to a single
        // bounded allowance, separate from decoded XML and output text.
        super::add(
            &mut metadata_bytes,
            std::mem::size_of::<DocumentPartMetadata>() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        super::add(
            &mut metadata_bytes,
            part.identity.name.len() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        let mut associations = Vec::new();
        for (section, reference_type) in part.identity.associations {
            check()?;
            super::add(
                &mut metadata_bytes,
                std::mem::size_of::<SectionAssociation>() as u64,
                budget.limits.max_decoded_text_bytes,
            )?;
            associations.push(SectionAssociation {
                section,
                reference_type: match reference_type {
                    ReferenceType::Default => SectionReferenceType::Default,
                    ReferenceType::First => SectionReferenceType::First,
                    ReferenceType::Even => SectionReferenceType::Even,
                },
            });
        }
        for mut segment in part.segments {
            check()?;
            super::add(
                &mut metadata_bytes,
                (std::mem::size_of::<DocumentPartId>()
                    + std::mem::size_of::<DocumentPartLocation>()) as u64,
                budget.limits.max_decoded_text_bytes,
            )?;
            let location = match segment.location {
                SourceLocation::Paragraph { index } => DocumentPartLocation::Paragraph { index },
                SourceLocation::Heading { index, level } => {
                    DocumentPartLocation::Heading { index, level }
                }
                SourceLocation::TableParagraph {
                    table,
                    row,
                    cell,
                    paragraph,
                    heading_level,
                    ancestors,
                } => {
                    let bytes = u64::try_from(ancestors.len())
                        .map_err(|_| OfficeError::Limit)?
                        .checked_mul(std::mem::size_of::<(u32, u32, u32)>() as u64)
                        .ok_or(OfficeError::Limit)?;
                    super::add(
                        &mut metadata_bytes,
                        bytes,
                        budget.limits.max_decoded_text_bytes,
                    )?;
                    DocumentPartLocation::TableParagraph {
                        table,
                        row,
                        cell,
                        paragraph,
                        heading_level,
                        ancestors,
                    }
                }
                _ => return Err(OfficeError::Xml),
            };
            segment.location = SourceLocation::DocumentPart {
                part_id: id,
                location,
            };
            segments.push(segment);
        }
        metadata.push(DocumentPartMetadata {
            id,
            kind: match part.identity.kind {
                ReferenceKind::Header => DocumentPartKind::Header,
                ReferenceKind::Footer => DocumentPartKind::Footer,
            },
            package_part: part.identity.name,
            associations,
        });
    }
    check()?;
    Ok((
        segments,
        metadata,
        document.output_text_bytes,
        document.segment_count,
    ))
}

fn public_result(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> ExtractionResult {
    let started = Instant::now();
    let outcome = extract_part(&request.bytes, budget, cancel)
        .and_then(|document| publish_document(document, budget, cancel, started));
    let (state, segments, output, segment_count, document_parts, failure) = match outcome {
        Ok((segments, parts, bytes, count)) => (
            ExtractionState::Completed,
            segments,
            bytes,
            count,
            parts,
            None,
        ),
        Err(e) => {
            let (state, failure) = match e {
                OfficeError::Cancelled => {
                    (ExtractionState::Cancelled, ExtractionFailure::Cancelled)
                }
                OfficeError::TimedOut => (ExtractionState::TimedOut, ExtractionFailure::TimedOut),
                OfficeError::Limit => (
                    ExtractionState::ResourceLimitExceeded,
                    ExtractionFailure::ResourceLimitExceeded,
                ),
                OfficeError::Encrypted => (
                    ExtractionState::Encrypted,
                    ExtractionFailure::EncryptedDocument,
                ),
                OfficeError::Unsupported
                | OfficeError::Encoding
                | OfficeError::LegacyOrEncrypted => (
                    ExtractionState::Unsupported,
                    ExtractionFailure::UnsupportedFormat,
                ),
                _ => (
                    ExtractionState::ParserFailed,
                    ExtractionFailure::ParserFailed("invalid DOCX package".into()),
                ),
            };
            (state, Vec::new(), 0, 0, Vec::new(), Some(failure))
        }
    };
    ExtractionResult {
        job_id: request.job_id,
        state,
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: output,
            segment_count,
            elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        },
        segments,
        warnings: vec![],
        failure,
        text_metadata: None,
        pdf_metadata: None,
        document_parts,
        parser_identity: Some("docx-core/1".into()),
        worksheets: vec![],
        presentation_slides: vec![],
    }
}

#[cfg(test)]
mod style_tests {
    use super::super::tests::fixtures;
    use super::*;
    #[test]
    fn resolved_references_deduplicate_by_target_and_preserve_order() {
        let mut parts = fixtures::parts("docx");
        parts[0].1=String::from_utf8(parts[0].1.clone()).unwrap().replace("</Types>","<Override PartName='/word/h.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml'/><Override PartName='/word/f.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml'/></Types>").into_bytes();
        parts.push((
            "word/h.xml".into(),
            format!("<w:hdr xmlns:w='{W}'/>").into_bytes(),
        ));
        parts.push((
            "word/f.xml".into(),
            format!("<w:ftr xmlns:w='{W}'/>").into_bytes(),
        ));
        parts.push((
            "word/_rels/document.xml.rels".into(),
            fixtures::rels(&[
                ("a", PartKind::Header.role(), "h.xml"),
                ("b", PartKind::Header.role(), "h.xml"),
                ("c", PartKind::Footer.role(), "f.xml"),
            ]),
        ));
        let budget = ResourceBudget::default();
        let cancel = Cancellation::default();
        let mut work = Work::new(&budget, &cancel).unwrap();
        let info = super::super::identify(&fixtures::stored(&parts), &mut work).unwrap();
        let refs = SectionReferences {
            values: vec![
                SectionReference {
                    section: 1,
                    kind: ReferenceKind::Header,
                    reference_type: ReferenceType::Default,
                    relationship_id: "a".into(),
                },
                SectionReference {
                    section: 2,
                    kind: ReferenceKind::Footer,
                    reference_type: ReferenceType::Even,
                    relationship_id: "c".into(),
                },
                SectionReference {
                    section: 2,
                    kind: ReferenceKind::Header,
                    reference_type: ReferenceType::First,
                    relationship_id: "b".into(),
                },
            ],
            ..SectionReferences::default()
        };
        let found = resolve_references(&info, &refs, &work).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "word/h.xml");
        assert_eq!(found[1].name, "word/f.xml");
        assert_eq!(
            found[0].associations,
            [(1, ReferenceType::Default), (2, ReferenceType::First)]
        );
        let mut wrong = refs;
        wrong.values[0].relationship_id = "missing".into();
        assert_eq!(
            resolve_references(&info, &wrong, &work).unwrap_err(),
            OfficeError::Missing
        );
    }
    fn section_part(body: &str, max_sections: u32, max_refs: u32) -> super::super::Result<Part> {
        let xml = format!(
            "<w:document xmlns:w='{W}' xmlns:r='{REL}'><w:body>{body}</w:body></w:document>"
        );
        let budget = ResourceBudget::default();
        let cancel = Cancellation::default();
        let mut work = Work::new(&budget, &cancel)?;
        let mut part = Part::default();
        let mut bytes = 0;
        let mut count = 0;
        super::super::xml::parse(xml.as_bytes(), &mut work, |node| {
            part.event(
                &node,
                &mut bytes,
                1024,
                100,
                &mut count,
                (max_sections, max_refs),
            )
        })?;
        Ok(part)
    }
    #[test]
    fn section_references_collect_across_paragraph_and_final_boundaries() {
        let part=section_part("<w:p><w:pPr><w:sectPr><w:headerReference w:type='first' r:id='h1'/><w:footerReference w:type='even' r:id='f1'/></w:sectPr></w:pPr><w:r><w:t>body</w:t></w:r></w:p><w:sectPr><w:headerReference w:type='default' r:id='h2'/><w:footerReference w:type='first' r:id='f2'/></w:sectPr>",3,5).unwrap();
        assert_eq!(part.paragraphs[0].text, "body");
        assert_eq!(part.sections.sections, 2);
        assert_eq!(
            part.sections.values,
            vec![
                SectionReference {
                    section: 1,
                    kind: ReferenceKind::Header,
                    reference_type: ReferenceType::First,
                    relationship_id: "h1".into()
                },
                SectionReference {
                    section: 1,
                    kind: ReferenceKind::Footer,
                    reference_type: ReferenceType::Even,
                    relationship_id: "f1".into()
                },
                SectionReference {
                    section: 2,
                    kind: ReferenceKind::Header,
                    reference_type: ReferenceType::Default,
                    relationship_id: "h2".into()
                },
                SectionReference {
                    section: 2,
                    kind: ReferenceKind::Footer,
                    reference_type: ReferenceType::First,
                    relationship_id: "f2".into()
                },
            ]
        );
        assert!(part.sections.final_seen);
    }
    #[test]
    fn section_references_reject_invalid_placement_duplicates_and_budgets() {
        for body in [
            "<w:sectPr><w:headerReference w:type='first'/></w:sectPr>",
            "<w:sectPr><w:headerReference w:type='bad' r:id='x'/></w:sectPr>",
            "<w:sectPr><w:headerReference w:type='first' r:id='x'/><w:headerReference w:type='first' r:id='y'/></w:sectPr>",
            "<w:p><w:headerReference w:type='first' r:id='x'/></w:p>",
            "<w:sectPr/><w:p/>",
            "<w:p><w:pPr><w:sectPr/><w:sectPr/></w:pPr></w:p>",
            "<w:sectPr><x:headerReference xmlns:x='urn:wrong' w:type='first' r:id='x'/></w:sectPr>",
        ] {
            assert!(section_part(body, 10, 10).is_err(), "{body}");
        }
        assert!(matches!(
            section_part("<w:p><w:pPr><w:sectPr/></w:pPr></w:p><w:sectPr/>", 1, 10),
            Err(OfficeError::Limit)
        ));
        assert!(matches!(
            section_part(
                "<w:sectPr><w:headerReference w:type='first' r:id='a'/><w:footerReference w:type='even' r:id='b'/></w:sectPr>",
                10,
                1
            ),
            Err(OfficeError::Limit)
        ));
        assert_eq!(section_part("<w:p/>", 10, 10).unwrap().sections.sections, 0);
    }
    #[test]
    fn selected_header_and_footer_validate_role_type_root_and_state() {
        let mut parts = fixtures::parts("docx");
        for (name, root) in [("word/header.xml", "hdr"), ("word/footer.xml", "ftr")] {
            parts.push((name.into(),format!("<w:{root} xmlns:w='{W}'><w:p><w:r><w:t>{root}</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:{root}>").into_bytes()));
        }
        let text=String::from_utf8(parts[0].1.clone()).unwrap().replace("</Types>","<Override PartName='/word/header.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml'/><Override PartName='/word/footer.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml'/></Types>");
        parts[0].1 = text.into_bytes();
        parts.push((
            "word/_rels/document.xml.rels".into(),
            fixtures::rels(&[
                (
                    "h",
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header",
                    "header.xml",
                ),
                (
                    "f",
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer",
                    "footer.xml",
                ),
            ]),
        ));
        let selected = |parts: &[(String, Vec<u8>)], name: &str, kind| {
            let budget = ResourceBudget::default();
            let cancel = Cancellation::default();
            let mut work = Work::new(&budget, &cancel)?;
            let data = fixtures::stored(parts);
            let mut package = Package::open(&data, &mut work)?;
            let info = identify_package_with_xml(&mut package, &mut work, |_, _| Ok(()))?;
            read_selected_part(
                &mut package,
                &mut work,
                &info,
                &ResolvedPart {
                    name: name.into(),
                    kind,
                    associations: vec![],
                },
                &mut 0,
                &mut 0,
            )
        };
        for (kind, name, text) in [
            (ReferenceKind::Header, "word/header.xml", "hdr"),
            (ReferenceKind::Footer, "word/footer.xml", "ftr"),
        ] {
            let part = selected(&parts, name, kind).unwrap();
            assert_eq!(part.paragraphs[0].text, text);
            assert_eq!(
                part.paragraphs[0].location,
                SourceLocation::Paragraph { index: 1 }
            );
            assert!(matches!(
                part.paragraphs[1].location,
                SourceLocation::TableParagraph { table: 1, .. }
            ));
        }
        assert!(selected(&parts, "word/footer.xml", ReferenceKind::Header).is_err());
        parts[3].1 = format!("<w:ftr xmlns:w='{W}'/>").into_bytes();
        assert!(selected(&parts, "word/header.xml", ReferenceKind::Header).is_err());
        parts[3].1 = b"<h:hdr xmlns:h='urn:wrong'/>".to_vec();
        assert!(selected(&parts, "word/header.xml", ReferenceKind::Header).is_err());
    }
    #[test]
    fn active_table_cancellation_discards_staged_text() {
        let mut parts = fixtures::parts("docx");
        parts[2].1=b"<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:p><w:r><w:t>staged</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:body></w:document>".to_vec();
        let req = ExtractionRequest {
            job_id: crate::JobId(1),
            source: crate::AuthorizedSourceIdentity {
                root_id: 1,
                file_id: 1,
                observation_id: 1,
            },
            format_hint: crate::DocumentFormat::Office,
            filename_hint: None,
            bytes: fixtures::stored(&parts),
        };
        let cancel = Cancellation::default();
        let c = cancel.clone();
        let seen = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed = seen.clone();
        TABLE_STEP.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                observed.set(true);
                c.cancel();
            }))
        });
        let result = extract(&req, &ResourceBudget::default(), &cancel);
        TABLE_STEP.with(|hook| *hook.borrow_mut() = None);
        assert!(seen.get());
        assert_eq!(result.state, ExtractionState::Cancelled);
        assert!(result.segments.is_empty());
    }
    #[test]
    fn cancellation_during_active_inheritance_discards_staged_text() {
        let mut parts = fixtures::parts("docx");
        parts[2].1 = b"<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:p><w:pPr><w:pStyle w:val='a'/></w:pPr><w:r><w:t>staged</w:t></w:r></w:p></w:body></w:document>".to_vec();
        parts.push(("word/styles.xml".into(), b"<w:styles xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:style w:type='paragraph' w:styleId='a'><w:basedOn w:val='b'/></w:style><w:style w:type='paragraph' w:styleId='b'><w:basedOn w:val='c'/></w:style><w:style w:type='paragraph' w:styleId='c'><w:pPr><w:outlineLvl w:val='1'/></w:pPr></w:style></w:styles>".to_vec()));
        parts.push((
            "word/_rels/document.xml.rels".into(),
            fixtures::rels(&[(
                "s",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
                "styles.xml",
            )]),
        ));
        let request = ExtractionRequest {
            job_id: crate::JobId(1),
            source: crate::AuthorizedSourceIdentity {
                root_id: 1,
                file_id: 1,
                observation_id: 1,
            },
            format_hint: crate::DocumentFormat::Office,
            filename_hint: None,
            bytes: fixtures::stored(&parts),
        };
        let cancel = Cancellation::default();
        let hook_cancel = cancel.clone();
        let steps = std::rc::Rc::new(std::cell::Cell::new(0));
        let hook_steps = steps.clone();
        STYLE_STEP.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                hook_steps.set(hook_steps.get() + 1);
                if hook_steps.get() == 2 {
                    hook_cancel.cancel();
                }
            }))
        });
        let result = extract(&request, &ResourceBudget::default(), &cancel);
        STYLE_STEP.with(|hook| *hook.borrow_mut() = None);
        assert_eq!(steps.get(), 2);
        assert_eq!(result.state, ExtractionState::Cancelled);
        assert_eq!(result.failure, Some(ExtractionFailure::Cancelled));
        assert!(result.segments.is_empty());
        let mut budget = ResourceBudget::default();
        budget.limits.max_relationship_depth = 1;
        let result = extract(&request, &budget, &Cancellation::default());
        assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
        assert!(result.segments.is_empty());
    }
    #[test]
    fn cancellation_during_style_parsing_and_resolution() {
        let budget = ResourceBudget::default();
        let cancel = Cancellation::default();
        let mut work = Work::new(&budget, &cancel).unwrap();
        let mut styles = Styles::default();
        let xml = b"<w:styles xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:style w:type='paragraph' w:styleId='a'/></w:styles>";
        let result = super::super::xml::parse(xml, &mut work, |node| {
            styles.event(&node, 100)?;
            cancel.cancel();
            Ok(())
        });
        assert_eq!(result, Err(OfficeError::Cancelled));
        let cancel = Cancellation::default();
        let work = Work::new(&budget, &cancel).unwrap();
        styles.values.insert(
            "a".into(),
            Style {
                kind: "paragraph".into(),
                ..Style::default()
            },
        );
        cancel.cancel();
        assert_eq!(styles.level("a", &work), Err(OfficeError::Cancelled));
    }
}

#[cfg(test)]
#[path = "docx/tests.rs"]
mod pipeline_tests;
