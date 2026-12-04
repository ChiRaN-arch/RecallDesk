//! Small generated fixtures only; includes a raw writer for hostile ZIP headers.
use std::io::{Cursor, Write};

pub fn parts(kind: &str) -> Vec<(String, Vec<u8>)> {
    let (path, mime, ns, root) = match kind {
        "xlsx" => (
            "xl/workbook.xml",
            "spreadsheetml.sheet",
            "spreadsheetml",
            "workbook",
        ),
        "pptx" => (
            "ppt/presentation.xml",
            "presentationml.presentation",
            "presentationml",
            "presentation",
        ),
        _ => (
            "word/document.xml",
            "wordprocessingml.document",
            "wordprocessingml",
            "document",
        ),
    };
    vec![
        ("[Content_Types].xml".into(), format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.{mime}.main+xml"/></Types>"#).into_bytes()),
        ("_rels/.rels".into(), rels(&[("r1", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument", path)])),
        (path.into(), format!(r#"<m:{root} xmlns:m="http://schemas.openxmlformats.org/{ns}/2006/main"/>"#).into_bytes()),
    ]
}
pub fn rels(items: &[(&str, &str, &str)]) -> Vec<u8> {
    let body: String = items
        .iter()
        .map(|(id, kind, target)| {
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#)
        })
        .collect();
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#).into_bytes()
}
fn crc(bytes: &[u8]) -> u32 {
    let mut value = !0u32;
    for byte in bytes {
        value ^= u32::from(*byte);
        for _ in 0..8 {
            value = (value >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(value & 1)));
        }
    }
    !value
}
pub fn stored(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut central = Vec::new();
    for (name, data) in parts {
        let offset = output.len() as u32;
        let mut local = vec![0; 30];
        local[..4].copy_from_slice(b"PK\x03\x04");
        local[4..6].copy_from_slice(&20u16.to_le_bytes());
        local[14..18].copy_from_slice(&crc(data).to_le_bytes());
        local[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
        local[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
        local[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        output.extend_from_slice(&local);
        output.extend_from_slice(name.as_bytes());
        output.extend_from_slice(data);
        let mut header = vec![0; 46];
        header[..4].copy_from_slice(b"PK\x01\x02");
        header[4..6].copy_from_slice(&20u16.to_le_bytes());
        header[6..8].copy_from_slice(&20u16.to_le_bytes());
        header[8..28].copy_from_slice(&local[6..26]);
        header[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        header[42..46].copy_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(&header);
        central.extend_from_slice(name.as_bytes());
    }
    let mut end = vec![0; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8..10].copy_from_slice(&(parts.len() as u16).to_le_bytes());
    end[10..12].copy_from_slice(&(parts.len() as u16).to_le_bytes());
    end[12..16].copy_from_slice(&(central.len() as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(output.len() as u32).to_le_bytes());
    output.extend(central);
    output.extend(end);
    output
}
pub fn deflated(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in parts {
        writer
            .start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}
