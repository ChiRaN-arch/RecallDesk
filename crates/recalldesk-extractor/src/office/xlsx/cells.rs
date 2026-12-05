//! Private staged values; never a worker adapter or public source-location API.
use super::super::xml::Element;
use super::*;
use std::borrow::Cow;

const SST_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
const SST_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const MAX_ROW: u32 = 1_048_576;
const MAX_COL: u32 = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    Empty,
    Number,
    SharedString,
    InlineString,
    Boolean,
    Error,
    Date,
    StoredString,
}
/// Unverified stored result; never calculated or checked for staleness.
#[derive(Debug, PartialEq, Eq)]
struct CachedValue {
    kind: ValueKind,
    text: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Cell {
    reference: String,
    row: u32,
    column: u32,
    kind: ValueKind,
    text: Option<String>,
    formula: Option<String>,
    cached: Option<CachedValue>,
}
#[derive(Debug, PartialEq, Eq)]
struct ExtractedWorksheet {
    identity: Worksheet,
    cells: Vec<Cell>,
}
#[derive(Debug, PartialEq, Eq)]
struct ExtractedWorkbook {
    worksheets: Vec<ExtractedWorksheet>,
    output_bytes: u64,
    cell_count: u64,
}

#[derive(Default)]
struct Totals {
    retained: u64,
    output: u64,
    rows: u64,
    cells: u64,
    emitted: u64,
}

fn extract(
    data: &[u8],
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> Result<ExtractedWorkbook> {
    let mut work = Work::new(budget, cancel)?;
    let mut package = Package::open(data, &mut work)?;
    let info = identify_package_with_xml(&mut package, &mut work, |_, _| Ok(()))?;
    let workbook = discover_identified(&mut package, &mut work, &info)?;
    let mut totals = Totals::default();
    let strings = shared_strings(&mut package, &mut work, &info, &mut totals)?;
    let mut worksheets = Vec::new();
    for identity in workbook.worksheets {
        work.check()?;
        if identity.visibility != Visibility::Visible {
            continue;
        }
        let data = package.read(&identity.part, &mut work)?;
        let cells = worksheet(&data, &mut work, &strings, &mut totals)?;
        add(
            &mut totals.retained,
            std::mem::size_of::<ExtractedWorksheet>() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        worksheets.push(ExtractedWorksheet { identity, cells });
    }
    work.check()?;
    Ok(ExtractedWorkbook {
        worksheets,
        output_bytes: totals.output,
        cell_count: totals.emitted,
    })
}

fn attributes(e: &Element, allowed: &[&str]) -> Result<()> {
    if e.attributes
        .keys()
        .any(|(ns, k)| !ns.is_empty() || !allowed.contains(&k.as_str()))
    {
        return Err(OfficeError::Unsupported);
    }
    Ok(())
}
fn uint(s: &str) -> Result<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(OfficeError::Xml);
    }
    s.parse().map_err(|_| OfficeError::Xml)
}
fn boolean(value: Option<&str>) -> Result<bool> {
    match value {
        None | Some("0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        _ => Err(OfficeError::Xml),
    }
}
fn coordinate(s: &str) -> Result<(u32, u32)> {
    let split = s.bytes().take_while(u8::is_ascii_uppercase).count();
    if split == 0 || split > 3 {
        return Err(OfficeError::Xml);
    }
    let mut col = 0u32;
    for b in s[..split].bytes() {
        col = col
            .checked_mul(26)
            .and_then(|n| n.checked_add(u32::from(b - b'A' + 1)))
            .ok_or(OfficeError::Limit)?;
    }
    let r = &s[split..];
    if r.starts_with('0') {
        return Err(OfficeError::Xml);
    }
    let row = uint(r)?;
    if row == 0 || row > MAX_ROW || col > MAX_COL {
        return Err(OfficeError::Xml);
    }
    Ok((row, col))
}

// A small event consumer shared by SST entries and inline strings. All text in
// t is preserved exactly after XML normalization; phonetic/formatting text is
// never appended. Unknown structures fail instead of exposing hidden semantics.
#[derive(Default)]
struct Rich {
    stack: Vec<String>,
    text: String,
    plain: bool,
    runs: bool,
    run_text: bool,
    run_properties: bool,
}
impl Rich {
    fn event(&mut self, node: &Node, total: &mut u64, cap: u64) -> Result<()> {
        match node {
            Node::Start(e) => {
                if e.namespace != S {
                    return Err(OfficeError::Unsupported);
                }
                match (self.stack.last().map(String::as_str), e.local.as_str()) {
                    (None, "si" | "is") => attributes(e, &[])?,
                    (Some("si" | "is"), "t") if !self.plain && !self.runs => self.plain = true,
                    (Some("si" | "is"), "r") if !self.plain => {
                        attributes(e, &[])?;
                        self.runs = true;
                        self.run_text = false;
                        self.run_properties = false;
                    }
                    (Some("r"), "rPr") if !self.run_text && !self.run_properties => {
                        attributes(e, &[])?;
                        self.run_properties = true;
                    }
                    (Some("r"), "t") if !self.run_text => self.run_text = true,
                    (
                        Some("rPr"),
                        "rFont" | "charset" | "family" | "b" | "i" | "strike" | "outline"
                        | "shadow" | "condense" | "extend" | "color" | "sz" | "u" | "vertAlign"
                        | "scheme",
                    ) => {}
                    (Some("si" | "is"), "rPh" | "phoneticPr") => {}
                    (Some("rPh"), "t") => {}
                    _ => return Err(OfficeError::Unsupported),
                }
                if e.local == "t" {
                    if e.attributes.keys().any(|(ns, k)| ns != XML || k != "space") {
                        return Err(OfficeError::Unsupported);
                    }
                    if let Some(v) = e.attributes.get(&(XML.into(), "space".into()))
                        && !matches!(v.as_str(), "default" | "preserve")
                    {
                        return Err(OfficeError::Xml);
                    }
                }
                self.stack.push(e.local.clone());
            }
            Node::Text(t) => {
                if self.stack.last().is_some_and(|s| s == "t") {
                    if !self.stack.iter().any(|s| s == "rPh") {
                        add(total, t.len() as u64, cap)?;
                        self.text
                            .try_reserve(t.len())
                            .map_err(|_| OfficeError::Limit)?;
                        self.text.push_str(t);
                    }
                } else if !t.trim().is_empty() {
                    return Err(OfficeError::Xml);
                }
            }
            Node::End => {
                let name = self.stack.pop().ok_or(OfficeError::Xml)?;
                if name == "r" && !self.run_text {
                    return Err(OfficeError::Xml);
                }
            }
        }
        Ok(())
    }
}

fn shared_strings(
    package: &mut Package<'_>,
    work: &mut Work<'_>,
    info: &super::super::Identification,
    totals: &mut Totals,
) -> Result<Vec<String>> {
    let mut target = None;
    for rel in info
        .relationships
        .get(&info.main_part)
        .into_iter()
        .flatten()
    {
        work.check()?;
        if rel.kind == SST_REL && target.replace(rel.target.as_str()).is_some() {
            return Err(OfficeError::Xml);
        }
    }
    let Some(target) = target else {
        return Ok(Vec::new());
    };
    part_name(target)?;
    if info.content_types.get(target).map(|s| s.as_ref()) != Some(SST_TYPE) {
        return Err(OfficeError::Unsupported);
    }
    let data = package.read(target, work)?;
    let cap = work.budget.limits.max_decoded_text_bytes;
    let max = work.budget.limits.max_segments as usize;
    let mut strings = Vec::new();
    let mut rich: Option<Rich> = None;
    let mut depth = 0u16;
    xml::parse(&data, work, |node| {
        if let Node::Start(e) = &node {
            depth = depth.checked_add(1).ok_or(OfficeError::Limit)?;
            if depth == 1 {
                if e.namespace != S || e.local != "sst" {
                    return Err(OfficeError::Unsupported);
                }
                attributes(e, &["count", "uniqueCount"])?;
                for value in e.attributes.values() {
                    uint(value)?;
                } // Never reserve from declarations.
            } else if depth == 2 {
                if e.namespace != S || e.local != "si" {
                    return Err(OfficeError::Unsupported);
                }
                if strings.len() >= max {
                    return Err(OfficeError::Limit);
                }
                add(
                    &mut totals.retained,
                    std::mem::size_of::<String>() as u64,
                    cap,
                )?;
                rich = Some(Rich::default());
            }
        }
        if let Some(item) = &mut rich {
            item.event(&node, &mut totals.retained, cap)?;
        } else if let Node::Text(t) = &node
            && !t.trim().is_empty()
        {
            return Err(OfficeError::Xml);
        }
        if matches!(node, Node::End) {
            if depth == 2 {
                strings.push(rich.take().ok_or(OfficeError::Xml)?.text);
            }
            depth = depth.checked_sub(1).ok_or(OfficeError::Xml)?;
        }
        Ok(())
    })?;
    Ok(strings)
}

#[derive(Default)]
struct Pending {
    reference: String,
    row: u32,
    col: u32,
    kind: String,
    value: Option<String>,
    inline: Option<Rich>,
    formula: Option<String>,
}

fn worksheet(
    data: &[u8],
    work: &mut Work<'_>,
    strings: &[String],
    totals: &mut Totals,
) -> Result<Vec<Cell>> {
    let l = &work.budget.limits;
    let mut stack: Vec<String> = Vec::new();
    let mut containers = BTreeSet::new();
    let mut cols: Vec<(u32, u32)> = Vec::new();
    let mut last_col_range = 0;
    let mut row = 0;
    let mut hidden_row = false;
    let mut last_col = 0;
    let mut pending: Option<Pending> = None;
    let mut cells = Vec::new();
    xml::parse(data, work, |node| {
        if let Some(rich) = pending.as_mut().and_then(|c| c.inline.as_mut())
            && !rich.stack.is_empty()
        {
            rich.event(&node, &mut totals.retained, l.max_decoded_text_bytes)?;
            if rich.stack.is_empty() {
                stack.pop().ok_or(OfficeError::Xml)?;
            }
            return Ok(());
        }
        match &node {
            Node::Start(e) => {
                if e.namespace != S {
                    return Err(OfficeError::Unsupported);
                }
                match (stack.last().map(String::as_str), e.local.as_str()) {
                    (None, "worksheet") => attributes(e, &[])?,
                    (Some("worksheet"), "dimension" | "sheetFormatPr" | "cols" | "sheetData") => {
                        if !containers.insert(e.local.clone()) {
                            return Err(OfficeError::Xml);
                        }
                        if e.local != "sheetData" && containers.contains("sheetData") {
                            return Err(OfficeError::Unsupported);
                        }
                        match e.local.as_str() {
                            "dimension" => {
                                attributes(e, &["ref"])?;
                            }
                            "sheetFormatPr" => {
                                attributes(
                                    e,
                                    &[
                                        "defaultRowHeight",
                                        "baseColWidth",
                                        "defaultColWidth",
                                        "zeroHeight",
                                    ],
                                )?;
                                if boolean(e.attribute("zeroHeight"))? {
                                    return Err(OfficeError::Unsupported);
                                }
                            }
                            _ => attributes(e, &[])?,
                        }
                    }
                    (Some("cols"), "col") => {
                        attributes(
                            e,
                            &[
                                "min",
                                "max",
                                "hidden",
                                "width",
                                "customWidth",
                                "style",
                                "bestFit",
                            ],
                        )?;
                        let min = uint(e.attribute("min").ok_or(OfficeError::Xml)?)?;
                        let max = uint(e.attribute("max").ok_or(OfficeError::Xml)?)?;
                        if min == 0 || min > max || max > MAX_COL || min <= last_col_range {
                            return Err(OfficeError::Unsupported);
                        }
                        last_col_range = max;
                        if boolean(e.attribute("hidden"))? {
                            add(
                                &mut totals.retained,
                                std::mem::size_of::<(u32, u32)>() as u64,
                                l.max_decoded_text_bytes,
                            )?;
                            cols.push((min, max));
                        }
                    }
                    (Some("sheetData"), "row") => {
                        attributes(e, &["r", "hidden", "spans"])?;
                        let next = uint(e.attribute("r").ok_or(OfficeError::Xml)?)?;
                        if next == 0 || next > MAX_ROW || next <= row {
                            return Err(OfficeError::Xml);
                        }
                        row = next;
                        last_col = 0;
                        hidden_row = boolean(e.attribute("hidden"))?;
                        add(&mut totals.rows, 1, u64::from(l.max_segments))?;
                    }
                    (Some("row"), "c") => {
                        #[cfg(test)]
                        CELL_STEP.with(|hook| {
                            if let Some(hook) = hook.borrow().as_ref() {
                                hook();
                            }
                        });
                        attributes(e, &["r", "t", "s"])?;
                        add(&mut totals.cells, 1, u64::from(l.max_segments))?;
                        let reference = e.attribute("r").ok_or(OfficeError::Xml)?;
                        let (r, col) = coordinate(reference)?;
                        if r != row || col <= last_col {
                            return Err(OfficeError::Xml);
                        }
                        last_col = col;
                        let kind = e.attribute("t").unwrap_or("n");
                        if !["n", "s", "inlineStr", "b", "e", "d", "str"].contains(&kind) {
                            return Err(OfficeError::Unsupported);
                        }
                        add(
                            &mut totals.retained,
                            (std::mem::size_of::<Cell>() + reference.len()) as u64,
                            l.max_decoded_text_bytes,
                        )?;
                        pending = Some(Pending {
                            reference: reference.into(),
                            row: r,
                            col,
                            kind: kind.into(),
                            ..Pending::default()
                        });
                    }
                    (Some("c"), "f") => {
                        attributes(e, &["t"])?;
                        if e.attribute("t").is_some_and(|t| t != "normal") {
                            return Err(OfficeError::Unsupported);
                        }
                        let c = pending.as_mut().ok_or(OfficeError::Xml)?;
                        if c.formula.is_some()
                            || c.value.is_some()
                            || c.inline.is_some()
                            || matches!(c.kind.as_str(), "s" | "inlineStr")
                        {
                            return Err(OfficeError::Xml);
                        }
                        c.formula = Some(String::new());
                    }
                    (Some("c"), "v") => {
                        attributes(e, &[])?;
                        let c = pending.as_mut().ok_or(OfficeError::Xml)?;
                        if c.kind == "inlineStr" || c.value.is_some() {
                            return Err(OfficeError::Xml);
                        }
                        c.value = Some(String::new());
                    }
                    (Some("c"), "is") => {
                        let c = pending.as_mut().ok_or(OfficeError::Xml)?;
                        if c.kind != "inlineStr" || c.inline.is_some() || c.formula.is_some() {
                            return Err(OfficeError::Xml);
                        }
                        let mut rich = Rich::default();
                        rich.event(&node, &mut totals.retained, l.max_decoded_text_bytes)?;
                        c.inline = Some(rich);
                        // Rich owns its subtree; keep only the is placeholder here.
                    }
                    _ => return Err(OfficeError::Unsupported),
                }
                stack.push(e.local.clone());
            }
            Node::Text(t) => {
                if stack.last().is_some_and(|s| s == "v" || s == "f") {
                    add(
                        &mut totals.retained,
                        t.len() as u64,
                        l.max_decoded_text_bytes,
                    )?;
                    let c = pending.as_mut().ok_or(OfficeError::Xml)?;
                    // Eligible scalar text and formulas become output verbatim.
                    // Bound their combined buffers before growth, while shared
                    // indices and hidden cells keep their separate retention cap.
                    if c.kind != "s"
                        && !hidden_row
                        && !cols
                            .get(cols.partition_point(|(_, max)| *max < c.col))
                            .is_some_and(|(min, _)| *min <= c.col)
                    {
                        let _bytes = (c.formula.as_ref().map_or(0, String::len) as u64)
                            .checked_add(c.value.as_ref().map_or(0, String::len) as u64)
                            .and_then(|n| n.checked_add(t.len() as u64))
                            .filter(|n| *n <= l.max_output_text_bytes.saturating_sub(totals.output))
                            .ok_or(OfficeError::Limit)?;
                    }
                    let value = if stack.last().is_some_and(|s| s == "f") {
                        c.formula.as_mut()
                    } else {
                        c.value.as_mut()
                    }
                    .ok_or(OfficeError::Xml)?;
                    value.try_reserve(t.len()).map_err(|_| OfficeError::Limit)?;
                    value.push_str(t);
                } else if !t.trim().is_empty() {
                    return Err(OfficeError::Xml);
                }
            }
            Node::End => {
                let end = stack.pop().ok_or(OfficeError::Xml)?;
                if end == "f"
                    && pending
                        .as_ref()
                        .and_then(|c| c.formula.as_ref())
                        .is_none_or(|f| f.trim().is_empty())
                {
                    return Err(OfficeError::Xml);
                }
                if end == "c" {
                    let c = pending.take().ok_or(OfficeError::Xml)?;
                    if c.kind == "str" && c.formula.is_none() {
                        return Err(OfficeError::Xml);
                    }
                    let (kind, text) = resolve(c.kind.as_str(), c.value, c.inline, strings)?;
                    if !hidden_row
                        && !cols
                            .get(cols.partition_point(|(_, max)| *max < c.col))
                            .is_some_and(|(min, _)| *min <= c.col)
                    {
                        add(&mut totals.emitted, 1, u64::from(l.max_segments))?;
                        if let Some(formula) = &c.formula {
                            add(
                                &mut totals.output,
                                formula.len() as u64,
                                l.max_output_text_bytes,
                            )?;
                        }
                        if let Some(t) = &text {
                            add(&mut totals.output, t.len() as u64, l.max_output_text_bytes)?;
                        }
                        let text = text.map(owned_text).transpose()?;
                        let (text, cached) = if c.formula.is_some() {
                            (None, text.map(|text| CachedValue { kind, text }))
                        } else {
                            (text, None)
                        };
                        cells.push(Cell {
                            reference: c.reference,
                            row: c.row,
                            column: c.col,
                            kind,
                            text,
                            formula: c.formula,
                            cached,
                        });
                    }
                }
            }
        }
        Ok(())
    })?;
    if !stack.is_empty() || pending.is_some() {
        return Err(OfficeError::Xml);
    }
    Ok(cells)
}

fn resolve<'a>(
    kind: &str,
    value: Option<String>,
    inline: Option<Rich>,
    strings: &'a [String],
) -> Result<(ValueKind, Option<Cow<'a, str>>)> {
    if kind == "inlineStr" {
        return Ok(match inline {
            Some(r) => (ValueKind::InlineString, Some(Cow::Owned(r.text))),
            None => (ValueKind::Empty, None),
        });
    }
    let Some(value) = value else {
        return Ok((ValueKind::Empty, None));
    };
    if kind == "s" {
        let index = usize::try_from(uint(&value)?).map_err(|_| OfficeError::Limit)?;
        return Ok((
            ValueKind::SharedString,
            Some(Cow::Borrowed(
                strings.get(index).ok_or(OfficeError::Missing)?.as_str(),
            )),
        ));
    }
    let typed = match kind {
        "b" if matches!(value.as_str(), "0" | "1") => Some(ValueKind::Boolean),
        "e" if [
            "#NULL!",
            "#DIV/0!",
            "#VALUE!",
            "#REF!",
            "#NAME?",
            "#NUM!",
            "#N/A",
            "#GETTING_DATA",
        ]
        .contains(&value.as_str()) =>
        {
            Some(ValueKind::Error)
        }
        "d" if iso_date(&value) => Some(ValueKind::Date),
        "str" => Some(ValueKind::StoredString),
        "n" => None,
        _ => return Err(OfficeError::Xml),
    };
    if let Some(kind) = typed {
        return Ok((kind, Some(Cow::Owned(value))));
    }
    if value.is_empty() {
        return Ok((ValueKind::Empty, None));
    }
    if !numeric(&value) {
        return Err(OfficeError::Xml);
    }
    Ok((ValueKind::Number, Some(Cow::Owned(value))))
}

// Deliberately narrow ISO profile: Gregorian date, optionally a full time,
// fractional seconds and Z/offset. Validate without conversion or formatting.
fn iso_date(value: &str) -> bool {
    if !value.is_ascii() {
        return false;
    }
    let bytes = value.as_bytes();
    let number = |start: usize, end: usize| -> Option<u32> {
        let digits = value.get(start..end)?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    };
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (number(0, 4), number(5, 7), number(8, 10)) else {
        return false;
    };
    if year == 0 {
        return false;
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if day == 0 || day > days {
        return false;
    }
    if bytes.len() == 10 {
        return true;
    }
    if bytes.len() < 19 || bytes[10] != b'T' || bytes[13] != b':' || bytes[16] != b':' {
        return false;
    }
    let (Some(h), Some(m), Some(s)) = (number(11, 13), number(14, 16), number(17, 19)) else {
        return false;
    };
    if h > 23 || m > 59 || s > 59 {
        return false;
    }
    let mut end = 19;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == start {
            return false;
        }
    }
    let tail = &value[end..];
    if tail.is_empty() || tail == "Z" {
        return true;
    }
    if tail.len() != 6 || !tail.starts_with(['+', '-']) || tail.as_bytes()[3] != b':' {
        return false;
    }
    let (Some(h), Some(m)) = (number(end + 1, end + 3), number(end + 4, end + 6)) else {
        return false;
    };
    h <= 14 && m <= 59 && (h != 14 || m == 0)
}

fn numeric(value: &str) -> bool {
    let mut s = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut digits = 0;
    while s.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        s = &s[1..];
        digits += 1;
    }
    if let Some(rest) = s.strip_prefix('.') {
        s = rest;
        while s.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            s = &s[1..];
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if let Some(rest) = s.strip_prefix(['e', 'E']) {
        s = rest.strip_prefix(['+', '-']).unwrap_or(rest);
        return !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    }
    s.is_empty()
}

fn owned_text(text: Cow<'_, str>) -> Result<String> {
    match text {
        Cow::Owned(text) => Ok(text),
        Cow::Borrowed(text) => {
            let mut owned = String::new();
            owned
                .try_reserve_exact(text.len())
                .map_err(|_| OfficeError::Limit)?;
            owned.push_str(text);
            Ok(owned)
        }
    }
}

#[cfg(test)]
thread_local! { static CELL_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }

#[cfg(test)]
mod tests;

#[cfg(test)]
mod formula_tests;

mod public;

pub(super) fn extract_public(
    request: &super::super::super::ExtractionRequest,
    budget: &super::super::super::ResourceBudget,
    cancellation: &super::super::super::Cancellation,
) -> super::super::super::ExtractionResult {
    let mut result = public::public_result(request, budget, cancellation);
    result.parser_identity = Some("xlsx-core/1".into());
    result
}
