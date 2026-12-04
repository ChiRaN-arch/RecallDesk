//! UTF-8 XML 1.0 pull parsing; no DTD, resolver I/O, or DOM.
use super::{OfficeError, Result, Work, add};
use quick_xml::{
    Reader,
    events::Event,
    name::{NamespaceResolver, ResolveResult},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub(crate) struct Element {
    pub namespace: String,
    pub local: String,
    pub attributes: BTreeMap<(String, String), String>,
    pub depth: u16,
}
impl Element {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .get(&(String::new(), name.into()))
            .map(String::as_str)
    }
}
pub(crate) enum Node {
    Start(Element),
    End,
    Text(String),
}

fn namespace(value: ResolveResult<'_>) -> Result<String> {
    match value {
        ResolveResult::Unbound => Ok(String::new()),
        ResolveResult::Bound(value) => Ok(value.as_ref().to_owned()),
        ResolveResult::Unknown(_) => Err(OfficeError::Xml),
    }
}
fn characters(text: &str) -> Result<()> {
    if text.chars().all(|c| matches!(c, '\t' | '\r' | '\n' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')) {
        Ok(())
    } else {
        Err(OfficeError::Xml)
    }
}
fn name(value: &str) -> Result<()> {
    // Conservative ASCII QName profile, with one optional namespace prefix.
    let mut count = 0;
    for part in value.split(':') {
        count += 1;
        if part.is_empty()
            || !part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        {
            return Err(OfficeError::Xml);
        }
    }
    if count > 2 {
        return Err(OfficeError::Xml);
    }
    Ok(())
}

// Bound lexical tokens before quick-xml can copy an opening name onto its
// internal element stack. This is a conservative lexer, not a second XML parser.
fn preflight_tokens(text: &str, work: &Work<'_>) -> Result<()> {
    let bytes = text.as_bytes();
    let cap = work.budget.limits.max_xml_token_bytes as usize;
    let mut offset = 0;
    while offset < bytes.len() {
        work.check()?;
        let rest = &bytes[offset..];
        let scan = &rest[..rest.len().min(cap)];
        let length = if rest.starts_with(b"<!DOCTYPE") {
            return Err(OfficeError::Xml);
        } else if rest.starts_with(b"<!--")
            || rest.starts_with(b"<![CDATA[")
            || rest.starts_with(b"<?")
        {
            let end: &[u8] = if rest.starts_with(b"<!--") {
                b"-->"
            } else if rest.starts_with(b"<?") {
                b"?>"
            } else {
                b"]]>"
            };
            scan.windows(end.len())
                .position(|v| v == end)
                .map(|n| n + end.len())
        } else if rest[0] == b'<' {
            let mut quote = None;
            let mut end = None;
            for (i, b) in scan.iter().copied().enumerate().skip(1) {
                match (quote, b) {
                    (Some(q), b) if q == b => quote = None,
                    (None, b'\'' | b'"') => quote = Some(b),
                    (None, b'>') => {
                        end = Some(i + 1);
                        break;
                    }
                    _ => {}
                }
            }
            end
        } else if rest[0] == b'&' {
            scan.iter().position(|b| *b == b';').map(|n| n + 1)
        } else {
            rest[..rest.len().min(cap + 1)]
                .iter()
                .position(|b| matches!(b, b'<' | b'&'))
                .or_else(|| (rest.len() <= cap).then_some(rest.len()))
        };
        let length = length.ok_or(if rest.len() > cap {
            OfficeError::Limit
        } else {
            OfficeError::Xml
        })?;
        if length > cap {
            return Err(OfficeError::Limit);
        }
        offset = offset.checked_add(length).ok_or(OfficeError::Limit)?;
    }
    Ok(())
}

pub(crate) fn parse(
    bytes: &[u8],
    work: &mut Work<'_>,
    visit: impl FnMut(Node) -> Result<()>,
) -> Result<()> {
    work.check()?;
    let result = parse_inner(bytes, work, visit);
    if let Err(error) = result {
        work.failure = Some(error);
    }
    result
}

fn parse_inner(
    bytes: &[u8],
    work: &mut Work<'_>,
    mut visit: impl FnMut(Node) -> Result<()>,
) -> Result<()> {
    work.check()?;
    if bytes.len() as u64 > work.budget.limits.max_archive_entry_bytes {
        return Err(OfficeError::Limit);
    }
    // Independently bound XML work, including cached data parsed again without
    // a new archive read. This is separate from actual decompression accounting.
    add(
        &mut work.xml_bytes,
        bytes.len() as u64,
        work.budget.limits.max_decompressed_bytes,
    )?;
    let text = std::str::from_utf8(bytes).map_err(|_| OfficeError::Encoding)?;
    // Validate without allocating an encoding conversion buffer.
    for (index, c) in text.chars().enumerate() {
        if index % 1024 == 0 {
            work.check()?;
        }
        characters(c.encode_utf8(&mut [0; 4]))?;
    }
    preflight_tokens(text, work)?;
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_comments = true;
    reader.config_mut().trim_markup_names_in_closing_tags = false;
    let mut namespaces = NamespaceResolver::default();
    let mut depth = 0u16;
    let mut roots = 0u32;
    let mut declaration = false;
    loop {
        work.check()?;
        let before = reader.buffer_position();
        let event = reader.read_event().map_err(|_| OfficeError::Xml)?;
        // Slice-backed Reader borrows tokens. Check before allocating names,
        // attributes, decoded values, or namespace bindings.
        if reader
            .buffer_position()
            .checked_sub(before)
            .ok_or(OfficeError::Xml)?
            > u64::from(work.budget.limits.max_xml_token_bytes)
        {
            return Err(OfficeError::Limit);
        }
        add(&mut work.xml_events, 1, work.budget.limits.max_xml_events)?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let empty = matches!(event, Event::Empty(_));
                if depth == 0 {
                    roots += 1;
                    if roots != 1 {
                        return Err(OfficeError::Xml);
                    }
                }
                depth = depth.checked_add(1).ok_or(OfficeError::Limit)?;
                if depth > work.budget.limits.max_xml_depth {
                    return Err(OfficeError::Limit);
                }
                name(start.name().as_ref())?;
                // Check count and syntax before NamespaceResolver::push allocates.
                let mut count = 0u16;
                for attr in start.attributes() {
                    count = count.checked_add(1).ok_or(OfficeError::Limit)?;
                    if count > work.budget.limits.max_xml_attributes {
                        return Err(OfficeError::Limit);
                    }
                    let attr = attr.map_err(|_| OfficeError::Xml)?;
                    name(attr.key.as_ref())?;
                    if attr.value.contains('<') {
                        return Err(OfficeError::Xml);
                    }
                    // Raw UTF-8 attribute length is a conservative upper bound
                    // on decoding. Include namespace declarations as well.
                    add(
                        &mut work.xml_text,
                        attr.value.len() as u64,
                        work.budget.limits.max_decoded_text_bytes,
                    )?;
                    let decoded = attr
                        .normalized_value_with(
                            quick_xml::XmlVersion::Implicit1_0,
                            1,
                            quick_xml::escape::resolve_xml_entity,
                        )
                        .map_err(|_| OfficeError::Xml)?;
                    characters(&decoded)?;
                    // Namespace URIs with references are unsupported rather than
                    // relying on quick-xml's raw namespace-value comparisons.
                    if (attr.key.as_ref() == "xmlns" || attr.key.as_ref().starts_with("xmlns:"))
                        && attr.value.contains('&')
                    {
                        return Err(OfficeError::Xml);
                    }
                }
                namespaces.push(start).map_err(|_| OfficeError::Xml)?;
                let (ns, local) = namespaces.resolve_element(start.name());
                let ns = namespace(ns)?;
                if ns == "http://www.w3.org/2001/XInclude" {
                    return Err(OfficeError::Unsupported);
                }
                let mut attributes = BTreeMap::new();
                let mut expanded = BTreeSet::new();
                for attr in start.attributes() {
                    let attr = attr.map_err(|_| OfficeError::Xml)?;
                    if attr.key.as_ref() == "xmlns" || attr.key.as_ref().starts_with("xmlns:") {
                        continue;
                    }
                    let (ns, local) = namespaces.resolve_attribute(attr.key);
                    let key = (namespace(ns)?, local.as_ref().to_owned());
                    if !expanded.insert(key.clone()) {
                        return Err(OfficeError::Xml);
                    }
                    let value = attr
                        .normalized_value_with(
                            quick_xml::XmlVersion::Implicit1_0,
                            1,
                            quick_xml::escape::resolve_xml_entity,
                        )
                        .map_err(|_| OfficeError::Xml)?
                        .into_owned();
                    attributes.insert(key, value);
                }
                visit(Node::Start(Element {
                    namespace: ns,
                    local: local.as_ref().to_owned(),
                    attributes,
                    depth,
                }))?;
                if empty {
                    visit(Node::End)?;
                    depth -= 1;
                    namespaces.pop();
                }
            }
            Event::End(end) => {
                name(end.name().as_ref())?;
                depth = depth.checked_sub(1).ok_or(OfficeError::Xml)?;
                visit(Node::End)?;
                namespaces.pop();
            }
            Event::Text(value) => {
                let raw = value.as_ref();
                if raw.contains("]]>") {
                    return Err(OfficeError::Xml);
                }
                if depth == 0 && !raw.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')) {
                    return Err(OfficeError::Xml);
                }
                add(
                    &mut work.xml_text,
                    raw.len() as u64,
                    work.budget.limits.max_decoded_text_bytes,
                )?;
                visit(Node::Text(value.xml10_content().into_owned()))?;
            }
            Event::CData(value) => {
                if depth == 0 {
                    return Err(OfficeError::Xml);
                }
                add(
                    &mut work.xml_text,
                    value.len() as u64,
                    work.budget.limits.max_decoded_text_bytes,
                )?;
                visit(Node::Text(value.xml10_content().into_owned()))?;
            }
            Event::GeneralRef(value) => {
                if depth == 0 {
                    return Err(OfficeError::Xml);
                }
                let encoded = format!("&{};", value.as_ref());
                let decoded = quick_xml::escape::unescape_with(
                    &encoded,
                    quick_xml::escape::resolve_xml_entity,
                )
                .map_err(|_| OfficeError::Xml)?;
                characters(&decoded)?;
                add(
                    &mut work.xml_text,
                    decoded.len() as u64,
                    work.budget.limits.max_decoded_text_bytes,
                )?;
                visit(Node::Text(decoded.into_owned()))?;
            }
            Event::Decl(value) => {
                if declaration
                    || roots != 0
                    || before != 0
                    || value.version().map_err(|_| OfficeError::Xml)?.as_ref() != "1.0"
                {
                    return Err(OfficeError::Xml);
                }
                declaration = true;
                let attributes = quick_xml::events::BytesStart::from_content(value.as_ref(), 3);
                let mut previous = 0;
                for (index, attr) in attributes.attributes().enumerate() {
                    if index >= usize::from(work.budget.limits.max_xml_attributes) {
                        return Err(OfficeError::Limit);
                    }
                    let attr = attr.map_err(|_| OfficeError::Xml)?;
                    let order = match attr.key.as_ref() {
                        "version" if attr.value == "1.0" => 1,
                        "encoding" if attr.value.eq_ignore_ascii_case("utf-8") => 2,
                        "standalone" if matches!(attr.value.as_ref(), "yes" | "no") => 3,
                        "encoding" => return Err(OfficeError::Encoding),
                        _ => return Err(OfficeError::Xml),
                    };
                    if order <= previous {
                        return Err(OfficeError::Xml);
                    }
                    previous = order;
                }
            }
            Event::DocType(_) => return Err(OfficeError::Xml),
            Event::PI(_) => return Err(OfficeError::Unsupported),
            Event::Comment(_) => {}
            Event::Eof => {
                if depth != 0 || roots != 1 {
                    return Err(OfficeError::Xml);
                }
                work.check()?;
                return Ok(());
            }
        }
    }
}
