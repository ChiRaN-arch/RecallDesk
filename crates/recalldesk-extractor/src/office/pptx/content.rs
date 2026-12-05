//! Bounded staging and atomic publication for the contained PPTX worker.
use super::super::Relationship;
use super::*;

const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const HYPERLINK: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";
const NOTES_SLIDE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";
const NOTES_MASTER_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster";
const NOTES_SLIDE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";
const NOTES_MASTER: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TitleKind {
    None,
    Title,
    CenteredTitle,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaceholderKind {
    Unspecified,
    Title,
    CenteredTitle,
    Body,
    SlideImage,
    Other,
}
#[derive(Debug, PartialEq, Eq)]
struct ShapeMetadata {
    id: u32,
    ancestors: Vec<u32>,
    title: TitleKind,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CellLocation {
    table: u32,
    row: u32,
    cell: u32,
}
#[derive(Debug, PartialEq, Eq)]
struct Paragraph {
    shape_id: u32,
    cell: Option<CellLocation>,
    ordinal: u32,
    text: String,
}
#[derive(Clone, Copy)]
enum TextTarget {
    Slide,
    Notes,
}
#[derive(Debug, PartialEq, Eq)]
struct NoteParagraph {
    ordinal: u32,
    text: String,
}
#[derive(Debug, PartialEq, Eq)]
struct SpeakerNotes {
    part: String,
    body_shape_id: Option<u32>,
    paragraphs: Vec<NoteParagraph>,
}
#[derive(Debug, PartialEq, Eq)]
struct SlideContent {
    identity: Slide,
    shapes: Vec<ShapeMetadata>,
    paragraphs: Vec<Paragraph>,
    notes: Option<SpeakerNotes>,
}
#[derive(Debug, PartialEq, Eq)]
struct StagedPresentation {
    slides: Vec<SlideContent>,
    output_bytes: u64,
    segment_count: u64,
}

#[derive(Default)]
struct Totals {
    retained: u64,
    output: u64,
    shapes: u64,
    paragraphs: u64,
    rows: u64,
    cells: u64,
    tables: u64,
    emitted: u64,
}
impl Totals {
    fn retain(&mut self, bytes: u64, budget: &ResourceBudget) -> Result<()> {
        add(
            &mut self.retained,
            bytes,
            budget.limits.max_decoded_text_bytes,
        )
    }
}

fn extract(
    data: &[u8],
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> Result<StagedPresentation> {
    let mut work = Work::new(budget, cancel)?;
    let mut package = Package::open(data, &mut work)?;
    extract_package(&mut package, &mut work)
}
fn extract_package(package: &mut Package<'_>, work: &mut Work<'_>) -> Result<StagedPresentation> {
    let info = identify_package_with_xml(package, work, |_, _| Ok(()))?;
    let presentation = discover_identified(package, work, &info)?;
    let mut totals = Totals::default();
    let mut slides = Vec::new();
    let mut notes_parts = BTreeSet::new();
    for identity in presentation.slides {
        work.check()?;
        if identity.visibility != Visibility::Visible {
            continue;
        }
        let data = package.read(&identity.part, work)?;
        let tree = Tree::parse(&data, work, &mut totals)?;
        totals.retain(std::mem::size_of::<SlideContent>() as u64, work.budget)?;
        let mut out = SlideContent {
            identity,
            shapes: Vec::new(),
            paragraphs: Vec::new(),
            notes: None,
        };
        let relationships = info
            .relationships
            .get(&out.identity.part)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut parser = Parser {
            tree: &tree,
            work,
            totals: &mut totals,
            relationships,
            ids: BTreeSet::new(),
            out: &mut out,
            table_ordinal: 0,
            notes_body_count: 0,
        };
        parser.slide()?;
        drop(parser);
        let slide_part = out.identity.part.as_str();
        let mut notes_target = None;
        if let Some(relationships) = info.relationships.get(slide_part) {
            for relationship in relationships {
                work.check()?;
                if relationship.kind == NOTES_SLIDE_REL
                    && notes_target.replace(relationship.target.as_str()).is_some()
                {
                    return Err(OfficeError::Xml);
                }
            }
        }
        if let Some(notes_part) = notes_target {
            validate_notes_association(&info, slide_part, notes_part, work)?;
            totals.retain(std::mem::size_of::<&str>() as u64, work.budget)?;
            if !notes_parts.insert(notes_part) {
                return Err(OfficeError::Xml);
            }
            totals.retain(std::mem::size_of::<SpeakerNotes>() as u64, work.budget)?;
            totals.retain(notes_part.len() as u64, work.budget)?;
            out.notes = Some(SpeakerNotes {
                part: notes_part.to_owned(),
                body_shape_id: None,
                paragraphs: Vec::new(),
            });
            let notes_data = package.read(notes_part, work)?;
            let tree = Tree::parse(&notes_data, work, &mut totals)?;
            let relationships = info
                .relationships
                .get(notes_part)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut parser = Parser {
                tree: &tree,
                work,
                totals: &mut totals,
                relationships,
                ids: BTreeSet::new(),
                out: &mut out,
                table_ordinal: 0,
                notes_body_count: 0,
            };
            parser.notes()?;
        }
        slides.try_reserve(1).map_err(|_| OfficeError::Limit)?;
        slides.push(out);
    }
    work.check()?;
    Ok(StagedPresentation {
        slides,
        output_bytes: totals.output,
        segment_count: totals.emitted,
    })
}

pub(crate) fn extract_public(
    request: &crate::ExtractionRequest,
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> crate::ExtractionResult {
    let started = std::time::Instant::now();
    let outcome = extract(&request.bytes, budget, cancel)
        .and_then(|staged| publish(staged, budget, cancel, started));
    let (state, failure, slides, segments, output, count) = match outcome {
        Ok((slides, segments, output, count)) => (
            crate::ExtractionState::Completed,
            None,
            slides.0,
            segments,
            output,
            count,
        ),
        Err(error) => {
            let (state, failure) = match error {
                OfficeError::Cancelled => (
                    crate::ExtractionState::Cancelled,
                    crate::ExtractionFailure::Cancelled,
                ),
                OfficeError::TimedOut => (
                    crate::ExtractionState::TimedOut,
                    crate::ExtractionFailure::TimedOut,
                ),
                OfficeError::Limit => (
                    crate::ExtractionState::ResourceLimitExceeded,
                    crate::ExtractionFailure::ResourceLimitExceeded,
                ),
                OfficeError::Unsupported
                | OfficeError::Encoding
                | OfficeError::LegacyOrEncrypted => (
                    crate::ExtractionState::Unsupported,
                    crate::ExtractionFailure::UnsupportedFormat,
                ),
                _ => (
                    crate::ExtractionState::ParserFailed,
                    crate::ExtractionFailure::ParserFailed("invalid PPTX package".into()),
                ),
            };
            (state, Some(failure), Vec::new(), Vec::new(), 0, 0)
        }
    };
    crate::ExtractionResult {
        job_id: request.job_id,
        state,
        segments,
        warnings: Vec::new(),
        statistics: crate::ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: output,
            segment_count: count,
            elapsed_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        },
        failure,
        text_metadata: None,
        pdf_metadata: None,
        document_parts: Vec::new(),
        parser_identity: Some("pptx-core/1".into()),
        worksheets: Vec::new(),
        presentation_slides: slides,
    }
}

struct PublicSlides(Vec<crate::PresentationSlideMetadata>);
fn publish(
    staged: StagedPresentation,
    budget: &ResourceBudget,
    cancel: &Cancellation,
    started: std::time::Instant,
) -> Result<(PublicSlides, Vec<crate::TextSegment>, u64, u32)> {
    let mut metadata = Vec::new();
    let mut metadata_bytes = 0u64;
    let mut segments = Vec::new();
    let mut output = 0u64;
    let mut count = 0u32;
    for (index, slide) in staged.slides.into_iter().enumerate() {
        cancel_check(cancel, budget, started)?;
        let id = crate::PresentationSlideId(
            u32::try_from(index)
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(OfficeError::Limit)?,
        );
        add(
            &mut metadata_bytes,
            (std::mem::size_of::<crate::PresentationSlideMetadata>()
                + slide.identity.part.len()
                + slide.notes.as_ref().map_or(0, |notes| notes.part.len())) as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        let notes_part = slide.notes.as_ref().map(|notes| notes.part.clone());
        metadata.try_reserve(1).map_err(|_| OfficeError::Limit)?;
        metadata.push(crate::PresentationSlideMetadata {
            id,
            presentation_ordinal: slide.identity.ordinal,
            package_part: slide.identity.part,
            notes_part,
        });
        let mut shape_titles = BTreeMap::new();
        for shape in &slide.shapes {
            cancel_check(cancel, budget, started)?;
            shape_titles.insert(shape.id, shape);
        }
        for paragraph in slide.paragraphs {
            cancel_check(cancel, budget, started)?;
            let shape = shape_titles
                .get(&paragraph.shape_id)
                .ok_or(OfficeError::Xml)?;
            add(
                &mut metadata_bytes,
                (std::mem::size_of::<crate::SourceLocation>()
                    + std::mem::size_of_val(shape.ancestors.as_slice())) as u64,
                budget.limits.max_decoded_text_bytes,
            )?;
            let mut ancestors = Vec::new();
            ancestors
                .try_reserve_exact(shape.ancestors.len())
                .map_err(|_| OfficeError::Limit)?;
            ancestors.extend_from_slice(&shape.ancestors);
            let location = if let Some(cell) = paragraph.cell {
                crate::SourceLocation::PresentationTableCell {
                    slide_id: id,
                    graphic_frame_id: paragraph.shape_id,
                    table: cell.table,
                    row: cell.row,
                    cell: cell.cell,
                    paragraph: paragraph.ordinal,
                    ancestors,
                    role: crate::PresentationContentRole::SlideText,
                }
            } else {
                crate::SourceLocation::PresentationText {
                    slide_id: id,
                    shape_id: paragraph.shape_id,
                    ancestors,
                    paragraph: paragraph.ordinal,
                    title_kind: public_title(shape.title),
                    role: crate::PresentationContentRole::SlideText,
                }
            };
            push_segment(
                &mut segments,
                &mut output,
                &mut count,
                location,
                paragraph.text,
                budget,
            )?;
        }
        if let Some(notes) = slide.notes {
            for paragraph in notes.paragraphs {
                let body = notes.body_shape_id.ok_or(OfficeError::Xml)?;
                cancel_check(cancel, budget, started)?;
                let location = crate::SourceLocation::PresentationText {
                    slide_id: id,
                    shape_id: body,
                    ancestors: Vec::new(),
                    paragraph: paragraph.ordinal,
                    title_kind: crate::PresentationTitleKind::None,
                    role: crate::PresentationContentRole::SpeakerNotes,
                };
                add(
                    &mut metadata_bytes,
                    std::mem::size_of::<crate::SourceLocation>() as u64,
                    budget.limits.max_decoded_text_bytes,
                )?;
                push_segment(
                    &mut segments,
                    &mut output,
                    &mut count,
                    location,
                    paragraph.text,
                    budget,
                )?;
            }
        }
    }
    cancel_check(cancel, budget, started)?;
    if output != staged.output_bytes || u64::from(count) != staged.segment_count {
        return Err(OfficeError::Xml);
    }
    Ok((PublicSlides(metadata), segments, output, count))
}
fn public_title(title: TitleKind) -> crate::PresentationTitleKind {
    match title {
        TitleKind::None => crate::PresentationTitleKind::None,
        TitleKind::Title => crate::PresentationTitleKind::Title,
        TitleKind::CenteredTitle => crate::PresentationTitleKind::CenteredTitle,
    }
}
fn cancel_check(
    cancel: &Cancellation,
    budget: &ResourceBudget,
    started: std::time::Instant,
) -> Result<()> {
    #[cfg(test)]
    PUBLISH_STEP.with(|hook| {
        if let Some(hook) = hook.borrow().as_ref() {
            hook();
        }
    });
    if cancel.is_cancelled() {
        return Err(OfficeError::Cancelled);
    }
    if started.elapsed() >= budget.limits.parsing_duration {
        return Err(OfficeError::TimedOut);
    }
    Ok(())
}
fn push_segment(
    segments: &mut Vec<crate::TextSegment>,
    output: &mut u64,
    count: &mut u32,
    location: crate::SourceLocation,
    text: String,
    budget: &ResourceBudget,
) -> Result<()> {
    *count = count
        .checked_add(1)
        .filter(|n| *n <= budget.limits.max_segments)
        .ok_or(OfficeError::Limit)?;
    add(
        output,
        text.len() as u64,
        budget.limits.max_output_text_bytes,
    )?;
    segments.try_reserve(1).map_err(|_| OfficeError::Limit)?;
    segments.push(crate::TextSegment {
        kind: crate::SegmentKind::Paragraph,
        location,
        text,
    });
    Ok(())
}

fn validate_notes_association(
    info: &super::super::Identification,
    slide_part: &str,
    notes_part: &str,
    work: &Work<'_>,
) -> Result<()> {
    work.check()?;
    part_name(notes_part)?;
    if info.content_types.get(notes_part).map(|v| v.as_ref()) != Some(NOTES_SLIDE) {
        return Err(OfficeError::Unsupported);
    }
    let relationships = info
        .relationships
        .get(notes_part)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut slide_link = None;
    let mut notes_master = None;
    for relationship in relationships {
        work.check()?;
        if relationship.kind == SLIDE_REL
            && slide_link.replace(relationship.target.as_str()).is_some()
        {
            return Err(OfficeError::Xml);
        }
        if relationship.kind == NOTES_MASTER_REL
            && notes_master.replace(relationship.target.as_str()).is_some()
        {
            return Err(OfficeError::Xml);
        }
        if relationship.kind != SLIDE_REL
            && relationship.kind != NOTES_MASTER_REL
            && relationship.kind != HYPERLINK
        {
            return Err(OfficeError::Unsupported);
        }
    }
    if slide_link != Some(slide_part) {
        return Err(OfficeError::Xml);
    }
    if let Some(notes_master) = notes_master
        && info.content_types.get(notes_master).map(|v| v.as_ref()) != Some(NOTES_MASTER)
    {
        return Err(OfficeError::Unsupported);
    }
    Ok(())
}

// One slide's bounded event tree permits validating nonvisual metadata and merge
// rectangles before text staging. Payload charges are cumulative even after drop.
struct Tree {
    nodes: Vec<TreeNode>,
}
struct TreeNode {
    element: Element,
    children: Vec<usize>,
    text: String,
}
impl Tree {
    fn parse(data: &[u8], work: &mut Work<'_>, totals: &mut Totals) -> Result<Self> {
        let mut tree = Self { nodes: Vec::new() };
        let mut stack: Vec<usize> = Vec::new();
        xml::parse(data, work, |event| {
            match event {
                Node::Start(element) => {
                    totals.retain(std::mem::size_of::<TreeNode>() as u64, work.budget)?;
                    totals.retain(
                        (element.namespace.len() + element.local.len()) as u64,
                        work.budget,
                    )?;
                    for ((ns, key), value) in &element.attributes {
                        totals.retain(
                            std::mem::size_of::<((String, String), String)>() as u64,
                            work.budget,
                        )?;
                        totals.retain((ns.len() + key.len() + value.len()) as u64, work.budget)?;
                    }
                    let next_index = tree.nodes.len();
                    if let Some(parent) = stack.last() {
                        totals.retain(std::mem::size_of::<usize>() as u64, work.budget)?;
                        let node = &mut tree.nodes[*parent];
                        node.children
                            .try_reserve(1)
                            .map_err(|_| OfficeError::Limit)?;
                        node.children.push(next_index);
                    }
                    let index = tree.nodes.len();
                    tree.nodes.try_reserve(1).map_err(|_| OfficeError::Limit)?;
                    tree.nodes.push(TreeNode {
                        element,
                        children: Vec::new(),
                        text: String::new(),
                    });
                    stack.push(index);
                }
                Node::Text(text) => {
                    let Some(&index) = stack.last() else {
                        if text.trim().is_empty() {
                            return Ok(());
                        }
                        return Err(OfficeError::Xml);
                    };
                    let node = &mut tree.nodes[index];
                    if node.is(A, "t") || node.is(A, "tableStyleId") {
                        totals.retain(text.len() as u64, work.budget)?;
                        node.text
                            .try_reserve(text.len())
                            .map_err(|_| OfficeError::Limit)?;
                        node.text.push_str(&text);
                    } else if !text.trim().is_empty() {
                        return Err(OfficeError::Unsupported);
                    }
                }
                Node::End => {
                    stack.pop().ok_or(OfficeError::Xml)?;
                }
            }
            Ok(())
        })?;
        Ok(tree)
    }
    fn node(&self, index: usize) -> &TreeNode {
        &self.nodes[index]
    }
}
impl TreeNode {
    fn is(&self, ns: &str, name: &str) -> bool {
        self.element.namespace == ns && self.element.local == name
    }
    fn attrs(&self, allowed: &[&str]) -> Result<()> {
        attributes(&self.element, allowed)
    }
    fn attr(&self, name: &str) -> Option<&str> {
        self.element.attribute(name)
    }
    fn leaf(&self) -> Result<()> {
        if self.children.is_empty() {
            Ok(())
        } else {
            Err(OfficeError::Unsupported)
        }
    }
}
fn uint(value: &str) -> Result<u32> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(OfficeError::Xml);
    }
    value.parse().map_err(|_| OfficeError::Xml)
}
fn positive(value: &str) -> Result<u32> {
    uint(value).and_then(|n| if n > 0 { Ok(n) } else { Err(OfficeError::Xml) })
}
fn ordinal(index: usize) -> Result<u32> {
    u32::try_from(index)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or(OfficeError::Limit)
}

struct Parser<'a, 'w> {
    tree: &'a Tree,
    work: &'a Work<'w>,
    totals: &'a mut Totals,
    relationships: &'a [Relationship],
    ids: BTreeSet<u32>,
    out: &'a mut SlideContent,
    table_ordinal: u32,
    notes_body_count: u64,
}
impl Parser<'_, '_> {
    fn slide(&mut self) -> Result<()> {
        let root = self.tree.node(0);
        if !root.is(P, "sld") {
            return Err(OfficeError::Unsupported);
        }
        root.attrs(&["show", "showMasterSp", "showMasterPhAnim"])?;
        let mut common = false;
        let mut colors = false;
        for &child in &root.children {
            self.work.check()?;
            let node = self.tree.node(child);
            if node.is(P, "cSld") && !common && !colors {
                node.attrs(&["name"])?;
                if node.children.len() != 1 || !self.tree.node(node.children[0]).is(P, "spTree") {
                    return Err(OfficeError::Unsupported);
                }
                common = true;
                self.group(node.children[0], &[], false)?;
            } else if node.is(P, "clrMapOvr") && !colors {
                colors = true;
                self.format(child)?;
            } else {
                return Err(OfficeError::Unsupported);
            }
        }
        if !common {
            return Err(OfficeError::Xml);
        }
        Ok(())
    }
    fn notes(&mut self) -> Result<()> {
        let root = self.tree.node(0);
        if !root.is(P, "notes") {
            return Err(OfficeError::Unsupported);
        }
        root.attrs(&[])?;
        let mut common = false;
        let mut colors = false;
        for &child in &root.children {
            self.work.check()?;
            let node = self.tree.node(child);
            if node.is(P, "cSld") && !common && !colors {
                node.attrs(&["name"])?;
                if node.children.len() != 1 || !self.tree.node(node.children[0]).is(P, "spTree") {
                    return Err(OfficeError::Unsupported);
                }
                common = true;
                self.notes_group(node.children[0], false, 0)?;
            } else if node.is(P, "clrMapOvr") && !colors {
                colors = true;
                self.format(child)?;
            } else {
                return Err(OfficeError::Unsupported);
            }
        }
        if !common {
            return Err(OfficeError::Xml);
        }
        Ok(())
    }
    fn explicit_hidden(&self, wrapper_index: usize) -> Result<Option<bool>> {
        let wrapper = self.tree.node(wrapper_index);
        let common = wrapper.children.first().ok_or(OfficeError::Xml)?;
        let common = self.tree.node(*common);
        common.attr("hidden").map(boolean).transpose()
    }
    fn notes_group(&mut self, index: usize, inherited_hidden: bool, depth: usize) -> Result<()> {
        self.work.check()?;
        let depth_cap = 8usize.min(usize::from(self.work.budget.limits.max_xml_depth));
        if depth >= depth_cap {
            return Err(OfficeError::Limit);
        }
        let node = self.tree.node(index);
        node.attrs(&[])?;
        if node.children.len() < 2 {
            return Err(OfficeError::Xml);
        }
        let wrapper = node.children[0];
        let (_, hidden, title, placeholder) = self.nonvisual(wrapper, "nvGrpSpPr", "cNvGrpSpPr")?;
        if title != TitleKind::None || placeholder != PlaceholderKind::Unspecified {
            return Err(OfficeError::Unsupported);
        }
        if inherited_hidden && self.explicit_hidden(wrapper)? == Some(false) {
            return Err(OfficeError::Xml);
        }
        let hidden = hidden || inherited_hidden;
        if !self.tree.node(node.children[1]).is(P, "grpSpPr") {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[1])?;
        for &child in &node.children[2..] {
            self.work.check()?;
            let child_node = self.tree.node(child);
            if child_node.is(P, "grpSp") {
                self.notes_group(child, hidden, depth + 1)?;
            } else if child_node.is(P, "sp") {
                self.notes_shape(child, hidden)?;
            } else {
                return Err(OfficeError::Unsupported);
            }
        }
        Ok(())
    }
    fn notes_shape(&mut self, index: usize, inherited_hidden: bool) -> Result<()> {
        self.work.check()?;
        let node = self.tree.node(index);
        node.attrs(&[])?;
        if !(2..=3).contains(&node.children.len()) {
            return Err(OfficeError::Xml);
        }
        let wrapper = node.children[0];
        let (id, hidden, _, placeholder) = self.nonvisual(wrapper, "nvSpPr", "cNvSpPr")?;
        if inherited_hidden && self.explicit_hidden(wrapper)? == Some(false) {
            return Err(OfficeError::Xml);
        }
        let hidden = hidden || inherited_hidden;
        if !self.tree.node(node.children[1]).is(P, "spPr") {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[1])?;
        if let Some(&body) = node.children.get(2) {
            if !self.tree.node(body).is(P, "txBody") {
                return Err(OfficeError::Unsupported);
            }
            let is_body = placeholder == PlaceholderKind::Body;
            if is_body {
                add(
                    &mut self.notes_body_count,
                    1,
                    u64::from(self.work.budget.limits.max_segments),
                )?;
                if self.notes_body_count > 1 {
                    return Err(OfficeError::Xml);
                }
                if !hidden {
                    let notes = self.out.notes.as_mut().ok_or(OfficeError::Xml)?;
                    if notes.body_shape_id.replace(id).is_some() {
                        return Err(OfficeError::Xml);
                    }
                }
            }
            self.text_body(body, id, None, hidden || !is_body, TextTarget::Notes)?;
        } else if placeholder == PlaceholderKind::Body {
            add(
                &mut self.notes_body_count,
                1,
                u64::from(self.work.budget.limits.max_segments),
            )?;
            if self.notes_body_count > 1 {
                return Err(OfficeError::Xml);
            }
            if !hidden {
                let notes = self.out.notes.as_mut().ok_or(OfficeError::Xml)?;
                if notes.body_shape_id.replace(id).is_some() {
                    return Err(OfficeError::Xml);
                }
            }
        }
        Ok(())
    }
    fn group(&mut self, index: usize, ancestors: &[u32], inherited_hidden: bool) -> Result<()> {
        self.work.check()?;
        if ancestors.len() >= 8
            || ancestors.len() >= usize::from(self.work.budget.limits.max_xml_depth)
        {
            return Err(OfficeError::Limit);
        }
        let node = self.tree.node(index);
        node.attrs(&[])?;
        if node.children.len() < 2 {
            return Err(OfficeError::Xml);
        }
        let (id, hidden, title, placeholder) =
            self.nonvisual(node.children[0], "nvGrpSpPr", "cNvGrpSpPr")?;
        if title != TitleKind::None || placeholder == PlaceholderKind::SlideImage {
            return Err(OfficeError::Unsupported);
        }
        let hidden = hidden || inherited_hidden;
        if !self.tree.node(node.children[1]).is(P, "grpSpPr") {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[1])?;
        self.shape_metadata(id, ancestors, title, hidden)?;
        self.totals.retain(
            ((ancestors.len() + 1) * std::mem::size_of::<u32>()) as u64,
            self.work.budget,
        )?;
        let mut path = Vec::new();
        path.try_reserve_exact(ancestors.len() + 1)
            .map_err(|_| OfficeError::Limit)?;
        path.extend_from_slice(ancestors);
        path.push(id);
        for &child in &node.children[2..] {
            self.work.check()?;
            let n = self.tree.node(child);
            if n.is(P, "grpSp") {
                self.group(child, &path, hidden)?;
            } else if n.is(P, "sp") {
                self.shape(child, &path, hidden)?;
            } else if n.is(P, "graphicFrame") {
                self.frame(child, &path, hidden)?;
            } else {
                return Err(OfficeError::Unsupported);
            }
        }
        Ok(())
    }
    fn nonvisual(
        &mut self,
        index: usize,
        wrapper: &str,
        properties: &str,
    ) -> Result<(u32, bool, TitleKind, PlaceholderKind)> {
        self.work.check()?;
        #[cfg(test)]
        CONTENT_STEP.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        self.work.check()?;
        add(
            &mut self.totals.shapes,
            1,
            u64::from(self.work.budget.limits.max_segments),
        )?;
        let node = self.tree.node(index);
        if !node.is(P, wrapper) || node.children.len() != 3 {
            return Err(OfficeError::Xml);
        }
        node.attrs(&[])?;
        let common = self.tree.node(node.children[0]);
        if !common.is(P, "cNvPr") {
            return Err(OfficeError::Xml);
        }
        common.attrs(&["id", "name", "descr", "title", "hidden"])?;
        let id = positive(common.attr("id").ok_or(OfficeError::Xml)?)?;
        if common.attr("name").is_none() || !self.ids.insert(id) {
            return Err(OfficeError::Xml);
        }
        let hidden = common
            .attr("hidden")
            .map(boolean)
            .transpose()?
            .unwrap_or(false);
        for &child in &common.children {
            self.hyperlink(child)?;
        }
        let props = self.tree.node(node.children[1]);
        if !props.is(P, properties) {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[1])?;
        let app = self.tree.node(node.children[2]);
        if !app.is(P, "nvPr") {
            return Err(OfficeError::Xml);
        }
        app.attrs(&[])?;
        let mut title = TitleKind::None;
        let mut placeholder = PlaceholderKind::Unspecified;
        if app.children.len() > 1 {
            return Err(OfficeError::Unsupported);
        }
        if let Some(&ph) = app.children.first() {
            let ph = self.tree.node(ph);
            if !ph.is(P, "ph") {
                return Err(OfficeError::Unsupported);
            }
            ph.attrs(&["type", "idx", "orient", "sz", "hasCustomPrompt"])?;
            ph.leaf()?;
            if let Some(value) = ph.attr("idx") {
                uint(value)?;
            }
            if let Some(value) = ph.attr("hasCustomPrompt") {
                boolean(value)?;
            }
            if ph
                .attr("orient")
                .is_some_and(|v| !matches!(v, "horz" | "vert"))
                || ph
                    .attr("sz")
                    .is_some_and(|v| !matches!(v, "full" | "half" | "quarter"))
            {
                return Err(OfficeError::Unsupported);
            }
            placeholder = match ph.attr("type") {
                Some("title") => PlaceholderKind::Title,
                Some("ctrTitle") => PlaceholderKind::CenteredTitle,
                Some("body") => PlaceholderKind::Body,
                None => PlaceholderKind::Unspecified,
                Some(
                    "subTitle" | "obj" | "dt" | "ftr" | "sldNum" | "hdr" | "chart" | "tbl"
                    | "clipArt" | "dgm" | "media" | "pic",
                ) => PlaceholderKind::Other,
                Some("sldImg") => PlaceholderKind::SlideImage,
                _ => return Err(OfficeError::Unsupported),
            };
            title = match placeholder {
                PlaceholderKind::Title => TitleKind::Title,
                PlaceholderKind::CenteredTitle => TitleKind::CenteredTitle,
                _ => TitleKind::None,
            };
        }
        Ok((id, hidden, title, placeholder))
    }
    fn shape_metadata(
        &mut self,
        id: u32,
        ancestors: &[u32],
        title: TitleKind,
        hidden: bool,
    ) -> Result<()> {
        if hidden {
            return Ok(());
        }
        self.totals.retain(
            std::mem::size_of::<ShapeMetadata>() as u64,
            self.work.budget,
        )?;
        self.totals
            .retain(std::mem::size_of_val(ancestors) as u64, self.work.budget)?;
        let mut path = Vec::new();
        path.try_reserve_exact(ancestors.len())
            .map_err(|_| OfficeError::Limit)?;
        path.extend_from_slice(ancestors);
        self.out
            .shapes
            .try_reserve(1)
            .map_err(|_| OfficeError::Limit)?;
        self.out.shapes.push(ShapeMetadata {
            id,
            ancestors: path,
            title,
        });
        Ok(())
    }
    fn shape(&mut self, index: usize, ancestors: &[u32], inherited_hidden: bool) -> Result<()> {
        let node = self.tree.node(index);
        node.attrs(&[])?;
        if !(2..=3).contains(&node.children.len()) {
            return Err(OfficeError::Xml);
        }
        let (id, hidden, title, placeholder) =
            self.nonvisual(node.children[0], "nvSpPr", "cNvSpPr")?;
        if placeholder == PlaceholderKind::SlideImage {
            return Err(OfficeError::Unsupported);
        }
        let hidden = hidden || inherited_hidden;
        if !self.tree.node(node.children[1]).is(P, "spPr") {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[1])?;
        self.shape_metadata(id, ancestors, title, hidden)?;
        if let Some(&body) = node.children.get(2) {
            if !self.tree.node(body).is(P, "txBody") {
                return Err(OfficeError::Unsupported);
            }
            self.text_body(body, id, None, hidden, TextTarget::Slide)?;
        }
        Ok(())
    }
    fn frame(&mut self, index: usize, ancestors: &[u32], inherited_hidden: bool) -> Result<()> {
        let node = self.tree.node(index);
        node.attrs(&[])?;
        if node.children.len() != 3 {
            return Err(OfficeError::Xml);
        }
        let (id, hidden, title, placeholder) =
            self.nonvisual(node.children[0], "nvGraphicFramePr", "cNvGraphicFramePr")?;
        if placeholder == PlaceholderKind::SlideImage {
            return Err(OfficeError::Unsupported);
        }
        let hidden = hidden || inherited_hidden;
        self.shape_metadata(id, ancestors, title, hidden)?;
        if !self.tree.node(node.children[1]).is(P, "xfrm") {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[1])?;
        let graphic = self.tree.node(node.children[2]);
        if !graphic.is(A, "graphic") || graphic.children.len() != 1 {
            return Err(OfficeError::Unsupported);
        }
        graphic.attrs(&[])?;
        let data = self.tree.node(graphic.children[0]);
        data.attrs(&["uri"])?;
        if !data.is(A, "graphicData")
            || data.attr("uri") != Some("http://schemas.openxmlformats.org/drawingml/2006/table")
            || data.children.len() != 1
            || !self.tree.node(data.children[0]).is(A, "tbl")
        {
            return Err(OfficeError::Unsupported);
        }
        self.table(data.children[0], id, hidden)
    }
    fn append(&mut self, text: &mut String, value: &str, hidden: bool) -> Result<()> {
        self.work.check()?;
        if hidden {
            return Ok(());
        }
        add(
            &mut self.totals.output,
            value.len() as u64,
            self.work.budget.limits.max_output_text_bytes,
        )?;
        self.totals.retain(value.len() as u64, self.work.budget)?;
        text.try_reserve(value.len())
            .map_err(|_| OfficeError::Limit)?;
        text.push_str(value);
        Ok(())
    }
    fn text_body(
        &mut self,
        index: usize,
        id: u32,
        cell: Option<CellLocation>,
        hidden: bool,
        target: TextTarget,
    ) -> Result<()> {
        let node = self.tree.node(index);
        node.attrs(&[])?;
        if node.children.len() < 2
            || !self.tree.node(node.children[0]).is(A, "bodyPr")
            || !self.tree.node(node.children[1]).is(A, "lstStyle")
        {
            return Err(OfficeError::Xml);
        }
        self.format(node.children[0])?;
        self.format(node.children[1])?;
        for (i, &child) in node.children[2..].iter().enumerate() {
            self.work.check()?;
            if !self.tree.node(child).is(A, "p") {
                return Err(OfficeError::Unsupported);
            }
            add(
                &mut self.totals.paragraphs,
                1,
                u64::from(self.work.budget.limits.max_segments),
            )?;
            let mut text = String::new();
            self.paragraph(child, &mut text, hidden)?;
            if !hidden {
                add(
                    &mut self.totals.emitted,
                    1,
                    u64::from(self.work.budget.limits.max_segments),
                )?;
                let metadata_bytes = match target {
                    TextTarget::Slide => std::mem::size_of::<Paragraph>() as u64,
                    TextTarget::Notes => std::mem::size_of::<NoteParagraph>() as u64,
                };
                self.totals.retain(metadata_bytes, self.work.budget)?;
                match target {
                    TextTarget::Slide => {
                        self.out
                            .paragraphs
                            .try_reserve(1)
                            .map_err(|_| OfficeError::Limit)?;
                        self.out.paragraphs.push(Paragraph {
                            shape_id: id,
                            cell,
                            ordinal: ordinal(i)?,
                            text,
                        });
                    }
                    TextTarget::Notes => {
                        if cell.is_some() {
                            return Err(OfficeError::Xml);
                        }
                        let notes = self.out.notes.as_mut().ok_or(OfficeError::Xml)?;
                        notes
                            .paragraphs
                            .try_reserve(1)
                            .map_err(|_| OfficeError::Limit)?;
                        notes.paragraphs.push(NoteParagraph {
                            ordinal: ordinal(i)?,
                            text,
                        });
                    }
                }
            }
        }
        Ok(())
    }
    fn paragraph(&mut self, index: usize, text: &mut String, hidden: bool) -> Result<()> {
        let node = self.tree.node(index);
        node.attrs(&[])?;
        let mut end = false;
        for (i, &child) in node.children.iter().enumerate() {
            self.work.check()?;
            let n = self.tree.node(child);
            if end {
                return Err(OfficeError::Xml);
            }
            if n.is(A, "pPr") && i == 0 {
                self.format(child)?;
            } else if n.is(A, "endParaRPr") {
                self.format(child)?;
                end = true;
            } else if n.is(A, "br") {
                n.attrs(&[])?;
                if n.children.len() > 1 {
                    return Err(OfficeError::Xml);
                }
                if let Some(&pr) = n.children.first() {
                    if !self.tree.node(pr).is(A, "rPr") {
                        return Err(OfficeError::Xml);
                    }
                    self.format(pr)?;
                }
                self.append(text, "\n", hidden)?;
            } else if n.is(A, "r") || n.is(A, "fld") {
                self.run(child, text, hidden)?;
            } else {
                return Err(OfficeError::Unsupported);
            }
        }
        Ok(())
    }
    fn run(&mut self, index: usize, text: &mut String, hidden: bool) -> Result<()> {
        let node = self.tree.node(index);
        if node.is(A, "fld") {
            node.attrs(&["id", "type"])?;
            let id = node.attr("id").ok_or(OfficeError::Xml)?;
            if id.is_empty() || id.len() > 1024 || id.chars().any(char::is_whitespace) {
                return Err(OfficeError::Xml);
            }
        } else {
            node.attrs(&[])?;
        }
        let mut had_text = false;
        let mut had_props = false;
        let mut had_ppr = false;
        for &child in &node.children {
            self.work.check()?;
            let n = self.tree.node(child);
            if n.is(A, "rPr") && !had_props && !had_ppr && !had_text {
                had_props = true;
                self.format(child)?;
            } else if n.is(A, "pPr") && node.is(A, "fld") && !had_ppr && !had_text {
                had_ppr = true;
                self.format(child)?;
            } else if n.is(A, "t") && !had_text {
                had_text = true;
                n.leaf()?;
                if n.element
                    .attributes
                    .keys()
                    .any(|(ns, key)| ns != XML || key != "space")
                {
                    return Err(OfficeError::Unsupported);
                }
                if let Some(value) = n.element.attributes.get(&(XML.into(), "space".into()))
                    && !matches!(value.as_str(), "default" | "preserve")
                {
                    return Err(OfficeError::Xml);
                }
                self.append(text, &n.text, hidden)?;
            } else {
                return Err(OfficeError::Unsupported);
            }
        }
        if !had_text {
            return Err(OfficeError::Xml);
        }
        Ok(())
    }
    fn hyperlink(&self, index: usize) -> Result<()> {
        self.work.check()?;
        let node = self.tree.node(index);
        if !(node.is(A, "hlinkClick") || node.is(A, "hlinkMouseOver")) {
            return Err(OfficeError::Unsupported);
        }
        node.leaf()?;
        for (ns, key) in node.element.attributes.keys() {
            if !((ns == R && key == "id")
                || (ns.is_empty()
                    && [
                        "action",
                        "tooltip",
                        "history",
                        "highlightClick",
                        "endSnd",
                        "tgtFrame",
                        "invalidUrl",
                    ]
                    .contains(&key.as_str())))
            {
                return Err(OfficeError::Unsupported);
            }
        }
        if let Some(id) = node.element.attributes.get(&(R.into(), "id".into())) {
            let mut found = false;
            for relationship in self.relationships {
                self.work.check()?;
                if relationship.id == *id && relationship.kind == HYPERLINK {
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(OfficeError::Missing);
            }
        }
        Ok(())
    }
    // Explicit formatting grammar, never a general subtree/text skip.
    fn format(&self, index: usize) -> Result<()> {
        self.work.check()?;
        let node = self.tree.node(index);
        let ns = node.element.namespace.as_str();
        let name = node.element.local.as_str();
        if ns != A && ns != P {
            return Err(OfficeError::Unsupported);
        }
        let attrs: &[&str] = match (ns, name) {
            (P, "spPr" | "grpSpPr") => &["bwMode"],
            (P, "xfrm") | (A, "xfrm") => &["rot", "flipH", "flipV"],
            (P, "cNvSpPr") => &["txBox"],
            (A, "bodyPr") => &[
                "rot",
                "spcFirstLastPara",
                "vertOverflow",
                "horzOverflow",
                "vert",
                "wrap",
                "lIns",
                "tIns",
                "rIns",
                "bIns",
                "numCol",
                "spcCol",
                "rtlCol",
                "fromWordArt",
                "anchor",
                "anchorCtr",
                "forceAA",
                "upright",
                "compatLnSpc",
            ],
            (A, "pPr") => &[
                "marL",
                "marR",
                "lvl",
                "indent",
                "algn",
                "defTabSz",
                "rtl",
                "eaLnBrk",
                "fontAlgn",
                "latinLnBrk",
                "hangingPunct",
            ],
            (A, "rPr" | "defRPr" | "endParaRPr") => &[
                "kumimoji",
                "lang",
                "altLang",
                "sz",
                "b",
                "i",
                "u",
                "strike",
                "kern",
                "cap",
                "spc",
                "normalizeH",
                "baseline",
                "noProof",
                "dirty",
                "err",
                "smtClean",
                "smtId",
                "bmk",
            ],
            (A, "off" | "chOff") => &["x", "y"],
            (A, "ext" | "chExt") => &["cx", "cy"],
            (A, "spLocks" | "grpSpLocks" | "graphicFrameLocks") => &[
                "noGrp",
                "noUngrp",
                "noSelect",
                "noRot",
                "noChangeAspect",
                "noMove",
                "noResize",
                "noEditPoints",
                "noAdjustHandles",
                "noChangeArrowheads",
                "noChangeShapeType",
                "noTextEdit",
                "noDrilldown",
            ],
            (A, "prstGeom") => &["prst"],
            (A, "gd") => &["name", "fmla"],
            (A, "srgbClr" | "schemeClr" | "prstDash") => &["val"],
            (A, "latin" | "ea" | "cs") => &["typeface", "panose", "pitchFamily", "charset"],
            (A, "ln") => &["w", "cap", "cmpd", "algn"],
            (A, "normAutofit") => &["fontScale", "lnSpcReduction"],
            (A, "tblPr") => &[
                "rtl", "firstRow", "firstCol", "lastRow", "lastCol", "bandRow", "bandCol",
            ],
            (A, "tcPr") => &[
                "marL",
                "marR",
                "marT",
                "marB",
                "vert",
                "anchor",
                "anchorCtr",
                "horzOverflow",
            ],
            _ => &[],
        };
        node.attrs(attrs)?;
        let allowed: &[&str] = match (ns, name) {
            (P, "spPr" | "grpSpPr") => &["xfrm", "prstGeom", "noFill", "solidFill", "ln"],
            (P, "xfrm") | (A, "xfrm") => &["off", "ext", "chOff", "chExt"],
            (P, "cNvSpPr") => &["spLocks"],
            (P, "cNvGrpSpPr") => &["grpSpLocks"],
            (P, "cNvGraphicFramePr") => &["graphicFrameLocks"],
            (P, "clrMapOvr") => &["masterClrMapping"],
            (A, "bodyPr") => &["noAutofit", "normAutofit", "spAutoFit"],
            (A, "lstStyle") => &[],
            (A, "pPr") => &["defRPr", "buNone"],
            (A, "rPr" | "defRPr" | "endParaRPr") => &[
                "solidFill",
                "latin",
                "ea",
                "cs",
                "hlinkClick",
                "hlinkMouseOver",
            ],
            (A, "prstGeom") => &["avLst"],
            (A, "avLst") => &["gd"],
            (A, "solidFill") => &["srgbClr", "schemeClr"],
            (A, "ln") => &["noFill", "solidFill", "prstDash"],
            (A, "tblPr") => &["tableStyleId"],
            (A, "tcPr") => &["noFill", "solidFill"],
            (
                A,
                "off" | "ext" | "chOff" | "chExt" | "spLocks" | "grpSpLocks" | "graphicFrameLocks"
                | "masterClrMapping" | "noFill" | "noAutofit" | "normAutofit" | "spAutoFit"
                | "buNone" | "latin" | "ea" | "cs" | "gd" | "srgbClr" | "schemeClr" | "prstDash"
                | "tableStyleId",
            ) => &[],
            _ => return Err(OfficeError::Unsupported),
        };
        for &child in &node.children {
            let n = self.tree.node(child);
            if n.element.namespace != A || !allowed.contains(&n.element.local.as_str()) {
                return Err(OfficeError::Unsupported);
            }
            if n.is(A, "hlinkClick") || n.is(A, "hlinkMouseOver") {
                self.hyperlink(child)?;
            } else {
                self.format(child)?;
            }
        }
        Ok(())
    }
}

mod table;
#[cfg(test)]
thread_local! { static CONTENT_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }
#[cfg(test)]
thread_local! { static PUBLISH_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }
#[cfg(test)]
mod tests;
