//! Shared synthetic-only Office foundation. No format parser is registered.
pub(crate) mod docx;
mod package;
// Private discovery and staging only; no production caller or worker dispatch.
#[allow(dead_code)]
pub(crate) mod pptx;
pub(crate) mod xlsx;
mod xml;

use crate::{
    Cancellation, ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState,
    ExtractionStatistics, ResourceBudget,
};
use package::{Package, part_name};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};
use xml::Node;

type Result<T> = std::result::Result<T, OfficeError>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfficeError {
    Zip,
    Path,
    Xml,
    Encoding,
    Missing,
    Unsupported,
    Encrypted,
    LegacyOrEncrypted,
    RelationshipCycle,
    Limit,
    Cancelled,
    TimedOut,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfficeKind {
    Docx,
    Xlsx,
    Pptx,
}
#[derive(Debug)]
pub(crate) struct Relationship {
    pub id: String,
    pub kind: String,
    pub target: String,
}
#[derive(Debug)]
pub(crate) struct Identification {
    pub kind: OfficeKind,
    pub main_part: String,
    pub relationships: BTreeMap<String, Vec<Relationship>>,
    pub content_types: BTreeMap<String, std::sync::Arc<str>>,
}
struct Work<'a> {
    budget: &'a ResourceBudget,
    cancellation: &'a Cancellation,
    started: Instant,
    decompressed: u64,
    xml_events: u64,
    xml_text: u64,
    xml_bytes: u64,
    failure: Option<OfficeError>,
}
impl<'a> Work<'a> {
    fn new(budget: &'a ResourceBudget, cancellation: &'a Cancellation) -> Result<Self> {
        budget.validate().map_err(|_| OfficeError::Limit)?;
        Ok(Self {
            budget,
            cancellation,
            started: Instant::now(),
            decompressed: 0,
            xml_events: 0,
            xml_text: 0,
            xml_bytes: 0,
            failure: None,
        })
    }
    fn check(&self) -> Result<()> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.cancellation.is_cancelled() {
            return Err(OfficeError::Cancelled);
        }
        if self.started.elapsed() >= self.budget.limits.parsing_duration {
            return Err(OfficeError::TimedOut);
        }
        Ok(())
    }
}
fn add(value: &mut u64, amount: u64, limit: u64) -> Result<()> {
    *value = value
        .checked_add(amount)
        .filter(|v| *v <= limit)
        .ok_or(OfficeError::Limit)?;
    Ok(())
}

const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const PPTX_SLIDE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
const PPTX_NOTES_SLIDE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";
const PPTX_SLIDE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const PPTX_NOTES_SLIDE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";

fn content_types(
    bytes: &[u8],
    work: &mut Work<'_>,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let mut defaults = BTreeMap::new();
    let mut overrides = BTreeMap::new();
    xml::parse(bytes, work, |node| {
        match node {
            Node::Start(e) => {
                if e.namespace != TYPES {
                    return Err(OfficeError::Unsupported);
                }
                if e.depth == 1 {
                    if e.local != "Types" || !e.attributes.is_empty() {
                        return Err(OfficeError::Xml);
                    }
                } else if e.depth == 2 {
                    if e.attributes.len() != 2 {
                        return Err(OfficeError::Xml);
                    }
                    let ct = e.attribute("ContentType").ok_or(OfficeError::Xml)?;
                    if ct.is_empty()
                        || !ct.is_ascii()
                        || ct.bytes().any(|b| b <= 32 || b == 127)
                        || ct.matches('/').count() != 1
                        || ct.starts_with('/')
                        || ct.ends_with('/')
                    {
                        return Err(OfficeError::Xml);
                    }
                    let lower = ct.to_ascii_lowercase();
                    if ["macro", "vba", "activex", "oleobject", "executable"]
                        .iter()
                        .any(|s| lower.contains(s))
                    {
                        return Err(OfficeError::Unsupported);
                    }
                    if e.local == "Default" {
                        let ext = e.attribute("Extension").ok_or(OfficeError::Xml)?;
                        if ext.is_empty()
                            || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
                            || defaults
                                .insert(ext.to_ascii_lowercase(), ct.into())
                                .is_some()
                        {
                            return Err(OfficeError::Xml);
                        }
                    } else if e.local == "Override" {
                        let part = e
                            .attribute("PartName")
                            .and_then(|v| v.strip_prefix('/'))
                            .ok_or(OfficeError::Path)?;
                        part_name(part)?;
                        if overrides.insert(part.to_owned(), ct.into()).is_some() {
                            return Err(OfficeError::Xml);
                        }
                    } else {
                        return Err(OfficeError::Unsupported);
                    }
                } else {
                    return Err(OfficeError::Xml);
                }
            }
            Node::Text(t) if !t.trim().is_empty() => return Err(OfficeError::Xml),
            _ => {}
        }
        Ok(())
    })?;
    Ok((defaults, overrides))
}

fn relationship_source(name: &str) -> Result<String> {
    if name == "_rels/.rels" {
        return Ok(String::new());
    }
    let (dir, file) = if let Some(file) = name.strip_prefix("_rels/") {
        ("", file)
    } else {
        name.rsplit_once("/_rels/").ok_or(OfficeError::Path)?
    };
    let file = file.strip_suffix(".rels").ok_or(OfficeError::Path)?;
    let source = if dir.is_empty() {
        file.to_owned()
    } else {
        format!("{dir}/{file}")
    };
    part_name(&source)?;
    Ok(source)
}
fn resolve(source: &str, target: &str) -> Result<String> {
    // Parse the deliberately narrow RFC 3986 relative-path subset. Reject
    // schemes, authorities, queries, fragments, raw backslashes and IRIs.
    if target.len() > 1024 || !target.is_ascii() {
        return Err(OfficeError::Path);
    }
    let mut decoded = String::new();
    let mut input = target.bytes();
    while let Some(byte) = input.next() {
        let byte = if byte == b'%' {
            let high = input
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or(OfficeError::Path)?;
            let low = input
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or(OfficeError::Path)?;
            let byte = u8::try_from(high * 16 + low).map_err(|_| OfficeError::Path)?;
            // Decode once. Encoded dots, separators, delimiters and percent
            // itself are unsupported, so decoding cannot introduce traversal,
            // change URI components or admit a double-encoded target.
            if !byte.is_ascii_alphanumeric() && !b"-_~".contains(&byte) {
                return Err(OfficeError::Path);
            }
            byte
        } else {
            if !byte.is_ascii_alphanumeric() && !b"-._~!$&'()+,;=@/".contains(&byte) {
                return Err(OfficeError::Path);
            }
            byte
        };
        decoded.push(char::from(byte));
    }
    let target = decoded.as_str();
    if target.starts_with('/') || target.is_empty() || target.ends_with('/') {
        return Err(OfficeError::Path);
    }
    let mut components: Vec<&str> = source
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').collect())
        .unwrap_or_default();
    for part in target.split('/') {
        if part == ".." {
            components.pop().ok_or(OfficeError::Path)?;
        } else {
            part_name(part)?;
            components.push(part);
        }
    }
    let result = components.join("/");
    part_name(&result)?;
    Ok(result)
}
fn relationships(
    bytes: &[u8],
    source: &str,
    work: &mut Work<'_>,
    total: &mut u64,
) -> Result<Vec<Relationship>> {
    let mut output = Vec::new();
    let mut ids = BTreeSet::new();
    let limit = work.budget.limits.max_relationships;
    xml::parse(bytes, work, |node| {
        match node {
            Node::Start(e) => {
                if e.namespace != RELS {
                    return Err(OfficeError::Unsupported);
                }
                if e.depth == 1 {
                    if e.local != "Relationships" || !e.attributes.is_empty() {
                        return Err(OfficeError::Xml);
                    }
                } else if e.depth == 2 && e.local == "Relationship" {
                    add(total, 1, u64::from(limit))?;
                    if let Some(mode) = e.attribute("TargetMode")
                        && mode != "Internal"
                    {
                        return Err(OfficeError::Unsupported);
                    }
                    if e.attributes.keys().any(|(ns, k)| {
                        !ns.is_empty()
                            || !["Id", "Type", "Target", "TargetMode"].contains(&k.as_str())
                    }) {
                        return Err(OfficeError::Xml);
                    }
                    let id = e.attribute("Id").ok_or(OfficeError::Xml)?;
                    let kind = e.attribute("Type").ok_or(OfficeError::Xml)?;
                    if id.is_empty() || kind.is_empty() || !ids.insert(id.to_owned()) {
                        return Err(OfficeError::Xml);
                    }
                    let lower = kind.to_ascii_lowercase();
                    if [
                        "vbaproject",
                        "oleobject",
                        "package",
                        "activex",
                        "externallink",
                        "attachedtemplate",
                    ]
                    .iter()
                    .any(|s| lower.ends_with(s))
                    {
                        return Err(OfficeError::Unsupported);
                    }
                    let target = resolve(source, e.attribute("Target").ok_or(OfficeError::Xml)?)?;
                    output.push(Relationship {
                        id: id.into(),
                        kind: kind.into(),
                        target,
                    });
                } else {
                    return Err(OfficeError::Xml);
                }
            }
            Node::Text(t) if !t.trim().is_empty() => return Err(OfficeError::Xml),
            _ => {}
        }
        Ok(())
    })?;
    Ok(output)
}

struct GraphContext<'a> {
    part_types: &'a BTreeMap<String, std::sync::Arc<str>>,
    pairs: BTreeMap<&'a str, &'a str>,
}
impl<'a> GraphContext<'a> {
    fn new(
        part_types: &'a BTreeMap<String, std::sync::Arc<str>>,
        kind: OfficeKind,
        graph: &'a BTreeMap<String, Vec<Relationship>>,
        mut retained: u64,
        work: &Work<'_>,
    ) -> Result<Self> {
        let mut pairs = BTreeMap::new();
        if kind == OfficeKind::Pptx {
            for (source, edges) in graph {
                for edge in edges {
                    work.check()?;
                    if edge.kind != PPTX_NOTES_SLIDE_REL {
                        continue;
                    }
                    if part_types.get(source).map(|v| v.as_ref()) != Some(PPTX_SLIDE_TYPE)
                        || part_types.get(&edge.target).map(|v| v.as_ref())
                            != Some(PPTX_NOTES_SLIDE_TYPE)
                    {
                        return Err(OfficeError::RelationshipCycle);
                    }
                    let mut back = graph
                        .get(&edge.target)
                        .into_iter()
                        .flatten()
                        .filter(|r| r.kind == PPTX_SLIDE_REL);
                    if back.next().is_none_or(|r| r.target != *source) || back.next().is_some() {
                        return Err(OfficeError::RelationshipCycle);
                    }
                    add(
                        &mut retained,
                        (2 * std::mem::size_of::<(&str, &str)>()) as u64,
                        work.budget.limits.max_decoded_text_bytes,
                    )?;
                    if pairs
                        .insert(source.as_str(), edge.target.as_str())
                        .is_some()
                        || pairs
                            .insert(edge.target.as_str(), source.as_str())
                            .is_some()
                    {
                        return Err(OfficeError::RelationshipCycle);
                    }
                }
            }
            // Include hidden and disconnected parts in ownership validation.
            for (source, edges) in graph {
                if part_types.get(source).map(|v| v.as_ref()) == Some(PPTX_NOTES_SLIDE_TYPE) {
                    for edge in edges {
                        work.check()?;
                        if edge.kind == PPTX_SLIDE_REL
                            && pairs.get(source.as_str()).copied() != Some(edge.target.as_str())
                        {
                            return Err(OfficeError::RelationshipCycle);
                        }
                    }
                }
            }
        }
        Ok(Self { part_types, pairs })
    }
    fn representative<'s>(&self, source: &'s str) -> &'s str
    where
        'a: 's,
    {
        if self.part_types.get(source).map(|v| v.as_ref()) == Some(PPTX_NOTES_SLIDE_TYPE) {
            self.pairs.get(source).copied().unwrap_or(source)
        } else {
            source
        }
    }
}

fn graph_height(
    source: &str,
    graph: &BTreeMap<String, Vec<Relationship>>,
    context: &GraphContext<'_>,
    path: &mut BTreeSet<String>,
    heights: &mut BTreeMap<String, u16>,
    depth: u16,
    work: &Work<'_>,
) -> Result<u16> {
    work.check()?;
    let source = context.representative(source);
    let partner = context.pairs.get(source).copied();
    // Contract a validated pair, retaining both members' outgoing edges. Its
    // internal hop still consumes depth; dropping both edges concealed cycles.
    let internal = u16::from(partner.is_some());
    if depth > work.budget.limits.max_relationship_depth {
        return Err(OfficeError::Limit);
    }
    if path.contains(source) {
        return Err(OfficeError::RelationshipCycle);
    }
    if let Some(height) = heights.get(source) {
        if depth
            .checked_add(*height)
            .is_none_or(|n| n > work.budget.limits.max_relationship_depth)
        {
            return Err(OfficeError::Limit);
        }
        return Ok(*height);
    }
    path.insert(source.into());
    let mut height = internal;
    for member in std::iter::once(source).chain(partner) {
        for edge in graph.get(member).into_iter().flatten() {
            work.check()?;
            if context.pairs.get(member).copied() == Some(edge.target.as_str())
                && ((member == source && edge.kind == PPTX_NOTES_SLIDE_REL)
                    || (member != source && edge.kind == PPTX_SLIDE_REL))
            {
                continue;
            }
            let h = graph_height(
                &edge.target,
                graph,
                context,
                path,
                heights,
                depth.checked_add(1 + internal).ok_or(OfficeError::Limit)?,
                work,
            )?
            .checked_add(1 + internal)
            .ok_or(OfficeError::Limit)?;
            height = height.max(h);
            if height > work.budget.limits.max_relationship_depth {
                return Err(OfficeError::Limit);
            }
        }
    }
    if depth
        .checked_add(height)
        .is_none_or(|n| n > work.budget.limits.max_relationship_depth)
    {
        return Err(OfficeError::Limit);
    }
    path.remove(source);
    heights.insert(source.into(), height);
    Ok(height)
}

fn identify(bytes: &[u8], work: &mut Work<'_>) -> Result<Identification> {
    identify_with_xml(bytes, work, |_, _| Ok(()))
}

// Deliver each validated XML event while the package is inspected. Consumers
// must retain results only after identification and relationship validation
// complete; callbacks can run before the main part has been identified.
fn identify_with_xml(
    bytes: &[u8],
    work: &mut Work<'_>,
    visit: impl FnMut(&str, &Node) -> Result<()>,
) -> Result<Identification> {
    let mut package = Package::open(bytes, work)?;
    identify_package_with_xml(&mut package, work, visit)
}

fn identify_package_with_xml(
    package: &mut Package<'_>,
    work: &mut Work<'_>,
    mut visit: impl FnMut(&str, &Node) -> Result<()>,
) -> Result<Identification> {
    let types = package.read("[Content_Types].xml", work)?;
    let (defaults, overrides) = content_types(&types, work)?;
    drop(types);
    for part in overrides.keys() {
        if !package.entries.contains_key(part) {
            return Err(OfficeError::Missing);
        }
    }
    let mut graph = BTreeMap::new();
    let mut roots = BTreeMap::new();
    let mut part_types = BTreeMap::new();
    let mut type_pool: BTreeMap<String, std::sync::Arc<str>> = BTreeMap::new();
    let mut retained_bytes = 0u64;
    let mut total = 0;
    let names: Vec<_> = package.entries.keys().cloned().collect();
    for name in names {
        work.check()?;
        let lower = name.to_ascii_lowercase();
        if ["vbaproject", "activex", "embeddings", "externallinks"]
            .iter()
            .any(|s| lower.contains(s))
        {
            return Err(OfficeError::Unsupported);
        }
        // Content types were already read and CRC-validated above.
        if name == "[Content_Types].xml" {
            continue;
        }
        // Validate every entry, even unreferenced entries, including CRC/length.
        let data = package.read(&name, work)?;
        if name.ends_with('/') {
            continue;
        }
        let ct = overrides
            .get(&name)
            .or_else(|| {
                name.rsplit_once('.')
                    .and_then(|(_, ext)| defaults.get(&ext.to_ascii_lowercase()))
            })
            .ok_or(OfficeError::Missing)?;
        add(
            &mut retained_bytes,
            name.len() as u64,
            work.budget.limits.max_decoded_text_bytes,
        )?;
        if !type_pool.contains_key(ct) {
            add(
                &mut retained_bytes,
                ct.len() as u64,
                work.budget.limits.max_decoded_text_bytes,
            )?;
            type_pool.insert(ct.clone(), std::sync::Arc::from(ct.as_str()));
        }
        part_types.insert(
            name.clone(),
            type_pool.get(ct).ok_or(OfficeError::Xml)?.clone(),
        );
        if name.ends_with(".rels") {
            if ct != "application/vnd.openxmlformats-package.relationships+xml" {
                return Err(OfficeError::Unsupported);
            }
            let source = relationship_source(&name)?;
            if !source.is_empty() && !package.entries.contains_key(&source) {
                return Err(OfficeError::Missing);
            }
            let edges = relationships(&data, &source, work, &mut total)?;
            for edge in &edges {
                if !package.entries.contains_key(&edge.target)
                    || edge.target.ends_with('/')
                    || edge.target.ends_with(".rels")
                    || edge.target == "[Content_Types].xml"
                {
                    return Err(OfficeError::Missing);
                }
            }
            if graph.insert(source, edges).is_some() {
                return Err(OfficeError::Path);
            }
        } else {
            // XML-only foundation profile: media/embedded binary support must
            // receive a separate policy before format adapters permit it.
            if !name.ends_with(".xml") || !(ct.ends_with("+xml") || ct == "application/xml") {
                return Err(OfficeError::Unsupported);
            }
            xml::parse(&data, work, |node| {
                if let Node::Start(e) = &node
                    && e.depth == 1
                {
                    roots.insert(name.clone(), (e.namespace.clone(), e.local.clone()));
                }
                visit(&name, &node)?;
                Ok(())
            })?;
        }
    }
    let top = graph.get("").ok_or(OfficeError::Missing)?;
    let candidates: Vec<_> = top.iter().filter(|e| e.kind == OFFICE_REL).collect();
    if candidates.len() != 1 {
        return Err(OfficeError::Missing);
    }
    let main = &candidates[0].target;
    let ct = overrides.get(main).ok_or(OfficeError::Missing)?;
    let (kind, ns, local) = match ct.as_str() {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml" => (
            OfficeKind::Docx,
            "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
            "document",
        ),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml" => (
            OfficeKind::Xlsx,
            "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
            "workbook",
        ),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml" => (
            OfficeKind::Pptx,
            "http://schemas.openxmlformats.org/presentationml/2006/main",
            "presentation",
        ),
        _ => return Err(OfficeError::Unsupported),
    };
    if roots.get(main).is_none_or(|(n, l)| n != ns || l != local) {
        return Err(OfficeError::Missing);
    }
    let mut heights = BTreeMap::new();
    let graph_context = GraphContext::new(&part_types, kind, &graph, retained_bytes, work)?;
    for source in graph.keys() {
        graph_height(
            source,
            &graph,
            &graph_context,
            &mut BTreeSet::new(),
            &mut heights,
            0,
            work,
        )?;
    }
    work.check()?;
    Ok(Identification {
        kind,
        main_part: main.clone(),
        relationships: graph,
        content_types: part_types,
    })
}

/// Native synthetic harness only. Completion means package validation, not text
/// extraction. No registry, personal-source, or frontend entry point uses this.
pub(crate) fn probe(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    cancellation: &Cancellation,
) -> ExtractionResult {
    let started = Instant::now();
    let outcome =
        Work::new(budget, cancellation).and_then(|mut work| identify(&request.bytes, &mut work));
    let (state, failure) = match outcome {
        Ok(info) => {
            // Keep metadata in the internal foundation for future adapters;
            // do not expand IPC into a premature Office extraction contract.
            let _ = (
                info.kind,
                info.main_part,
                info.relationships.values().flatten().map(|r| &r.id).next(),
            );
            (ExtractionState::Completed, None)
        }
        Err(e) => {
            let (s, f) = match e {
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
                    ExtractionFailure::ParserFailed("invalid Office package".into()),
                ),
            };
            (s, Some(f))
        }
    };
    ExtractionResult {
        job_id: request.job_id,
        state,
        segments: vec![],
        warnings: vec![],
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: 0,
            segment_count: 0,
            elapsed_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        },
        failure,
        text_metadata: None,
        pdf_metadata: None,
        document_parts: vec![],
        parser_identity: None,
        worksheets: vec![],
        presentation_slides: vec![],
    }
}

#[cfg(test)]
mod tests;
