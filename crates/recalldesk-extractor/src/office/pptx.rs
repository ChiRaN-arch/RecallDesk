//! Private presentation discovery, with no text extraction or worker dispatch.
use super::{
    Cancellation, OfficeError, OfficeKind, Package, ResourceBudget, Result, Work, add,
    identify_package_with_xml, part_name,
    xml::{self, Element, Node},
};
use std::collections::{BTreeMap, BTreeSet};

const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PRESENTATION: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
const SLIDE: &str = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const SLIDE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Visible,
    Hidden,
}

#[derive(Debug, PartialEq, Eq)]
struct Slide {
    ordinal: u32,
    slide_id: u32,
    relationship_id: String,
    part: String,
    visibility: Visibility,
}

#[derive(Debug, PartialEq, Eq)]
struct Presentation {
    part: String,
    slides: Vec<Slide>,
}
impl Presentation {
    // All future text/notes consumers must use this eligibility boundary.
    fn eligible_slides(&self) -> impl Iterator<Item = &Slide> {
        self.slides
            .iter()
            .filter(|slide| slide.visibility == Visibility::Visible)
    }
}

fn discover(data: &[u8], budget: &ResourceBudget, cancel: &Cancellation) -> Result<Presentation> {
    let mut work = Work::new(budget, cancel)?;
    let mut package = Package::open(data, &mut work)?;
    discover_package(&mut package, &mut work)
}

fn discover_package(package: &mut Package<'_>, work: &mut Work<'_>) -> Result<Presentation> {
    let info = identify_package_with_xml(package, work, |_, _| Ok(()))?;
    discover_identified(package, work, &info)
}

// A later internal consumer can reuse already validated identification and the
// same Package/Work, without reopening or repeating whole-package validation.
fn discover_identified(
    package: &mut Package<'_>,
    work: &mut Work<'_>,
    info: &super::Identification,
) -> Result<Presentation> {
    work.check()?;
    if info.kind != OfficeKind::Pptx
        || info.content_types.get(&info.main_part).map(|v| v.as_ref()) != Some(PRESENTATION)
    {
        return Err(OfficeError::Unsupported);
    }
    let cap = work.budget.limits.max_decoded_text_bytes;
    let mut retained = 0;
    add(
        &mut retained,
        std::mem::size_of::<Presentation>() as u64,
        cap,
    )?;
    add(&mut retained, info.main_part.len() as u64, cap)?;
    let data = package.read(&info.main_part, work)?;
    let mut slides = declarations(&data, work, &mut retained)?;
    drop(data);
    let mut by_id = BTreeMap::new();
    for relationship in info
        .relationships
        .get(&info.main_part)
        .into_iter()
        .flatten()
    {
        work.check()?;
        add(
            &mut retained,
            std::mem::size_of::<(&str, &super::Relationship)>() as u64,
            cap,
        )?;
        if by_id
            .insert(relationship.id.as_str(), relationship)
            .is_some()
        {
            return Err(OfficeError::Xml);
        }
    }
    let mut targets = BTreeSet::new();
    for slide in &mut slides {
        #[cfg(test)]
        DISCOVERY_STEP.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        work.check()?;
        let relationship = by_id
            .get(slide.relationship_id.as_str())
            .ok_or(OfficeError::Missing)?;
        if relationship.kind != SLIDE_REL
            || info
                .content_types
                .get(&relationship.target)
                .map(|v| v.as_ref())
                != Some(SLIDE)
        {
            return Err(OfficeError::Unsupported);
        }
        part_name(&relationship.target)?;
        if !targets.insert(relationship.target.as_str()) {
            return Err(OfficeError::Xml);
        }
        add(&mut retained, relationship.target.len() as u64, cap)?;
        let data = package.read(&relationship.target, work)?;
        slide.visibility = slide_visibility(&data, work)?;
        slide.part = relationship.target.clone();
    }
    work.check()?;
    Ok(Presentation {
        part: info.main_part.clone(),
        slides,
    })
}

fn attributes(e: &Element, allowed: &[&str]) -> Result<()> {
    if e.attributes
        .keys()
        .any(|(ns, key)| !ns.is_empty() || !allowed.contains(&key.as_str()))
    {
        return Err(OfficeError::Unsupported);
    }
    Ok(())
}

fn declarations(data: &[u8], work: &mut Work<'_>, retained: &mut u64) -> Result<Vec<Slide>> {
    let cap = work.budget.limits.max_decoded_text_bytes;
    let count_cap = work
        .budget
        .limits
        .max_document_pages
        .min(work.budget.limits.max_archive_entries)
        .min(work.budget.limits.max_relationships);
    let mut stack: Vec<String> = Vec::new();
    let mut containers = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut relationships = BTreeSet::new();
    let mut slides = Vec::new();
    xml::parse(data, work, |node| {
        match node {
            Node::Start(e) => {
                if e.namespace != P {
                    return Err(OfficeError::Unsupported);
                }
                match (stack.last().map(String::as_str), e.local.as_str()) {
                    (None, "presentation") => attributes(&e, &[])?,
                    (Some("presentation"), "sldIdLst") => {
                        attributes(&e, &[])?;
                        if !containers.insert(e.local.clone()) {
                            return Err(OfficeError::Xml);
                        }
                    }
                    (Some("sldIdLst"), "sldId") => {
                        let ordinal = u32::try_from(slides.len())
                            .ok()
                            .and_then(|n| n.checked_add(1))
                            .filter(|n| *n <= count_cap)
                            .ok_or(OfficeError::Limit)?;
                        if e.attributes.keys().any(|(ns, key)| {
                            !((ns.is_empty() && key == "id") || (ns == R && key == "id"))
                        }) {
                            return Err(OfficeError::Unsupported);
                        }
                        let id = e.attribute("id").ok_or(OfficeError::Xml)?;
                        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                            return Err(OfficeError::Xml);
                        }
                        let slide_id = id
                            .parse::<u32>()
                            .ok()
                            .filter(|n| (256..=2_147_483_647).contains(n))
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
                        add(retained, std::mem::size_of::<Slide>() as u64, cap)?;
                        add(
                            retained,
                            (relationship_id.len() as u64)
                                .checked_mul(2)
                                .ok_or(OfficeError::Limit)?,
                            cap,
                        )?;
                        if !ids.insert(slide_id) || !relationships.insert(relationship_id.clone()) {
                            return Err(OfficeError::Xml);
                        }
                        slides.try_reserve(1).map_err(|_| OfficeError::Limit)?;
                        slides.push(Slide {
                            ordinal,
                            slide_id,
                            relationship_id: relationship_id.clone(),
                            part: String::new(),
                            visibility: Visibility::Hidden,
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
    work.check()?;
    Ok(slides)
}

fn boolean(value: &str) -> Result<bool> {
    match value {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(OfficeError::Xml),
    }
}

fn slide_visibility(data: &[u8], work: &mut Work<'_>) -> Result<Visibility> {
    let mut visibility = Visibility::Hidden;
    xml::parse(data, work, |node| {
        if let Node::Start(e) = node
            && e.depth == 1
        {
            if e.namespace != P || e.local != "sld" {
                return Err(OfficeError::Unsupported);
            }
            attributes(&e, &["show", "showMasterSp", "showMasterPhAnim"])?;
            for value in e.attributes.values() {
                boolean(value)?;
            }
            visibility = if e
                .attribute("show")
                .map(boolean)
                .transpose()?
                .unwrap_or(true)
            {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
        }
        // Descendants are XML-validated only. No shape, text, notes or rendering
        // semantics are interpreted or retained at this milestone.
        Ok(())
    })?;
    Ok(visibility)
}

#[cfg(test)]
thread_local! { static DISCOVERY_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }

#[cfg(test)]
mod tests;

pub(crate) mod content;
