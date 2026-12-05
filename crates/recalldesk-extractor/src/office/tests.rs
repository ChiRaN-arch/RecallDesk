use super::*;
#[path = "../../tests/support/office.rs"]
pub(super) mod fixtures;

fn inspect(bytes: &[u8], budget: &ResourceBudget) -> Result<Identification> {
    identify(bytes, &mut Work::new(budget, &Cancellation::default())?)
}
fn xml_result(text: &[u8], budget: &ResourceBudget) -> Result<()> {
    xml::parse(
        text,
        &mut Work::new(budget, &Cancellation::default())?,
        |_| Ok(()),
    )
}
fn open_result(bytes: &[u8], budget: &ResourceBudget) -> Result<()> {
    Package::open(bytes, &mut Work::new(budget, &Cancellation::default())?).map(|_| ())
}
fn central(bytes: &[u8]) -> usize {
    bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap()
}

#[test]
fn identifies_docx() {
    let info = inspect(
        &fixtures::stored(&fixtures::parts("docx")),
        &ResourceBudget::default(),
    )
    .unwrap();
    assert_eq!(info.kind, OfficeKind::Docx);
    assert_eq!(info.main_part, "word/document.xml");
    assert_eq!(info.relationships[""][0].id, "r1");
}

#[test]
fn validated_content_type_resolution_and_ambiguity() {
    let mut parts = fixtures::parts("docx");
    parts.push(("word/other.xml".into(), b"<x/>".to_vec()));
    let info = inspect(&fixtures::stored(&parts), &ResourceBudget::default()).unwrap();
    assert_eq!(
        info.content_types["word/other.xml"].as_ref(),
        "application/xml"
    );
    assert_eq!(
        info.content_types["word/document.xml"].as_ref(),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
    );
    assert!(!info.content_types.contains_key("missing.xml"));
    let original = String::from_utf8(parts[0].1.clone()).unwrap();
    for extra in [
        "<Default Extension='XML' ContentType='application/xml'/>",
        "<Override PartName='/word/document.xml' ContentType='application/xml'/>",
        "<Default Extension='bad' ContentType='invalid'/>",
    ] {
        parts[0].1 = original
            .replace("</Types>", &format!("{extra}</Types>"))
            .into_bytes();
        assert!(inspect(&fixtures::stored(&parts), &ResourceBudget::default()).is_err());
    }
    parts[0].1 = original
        .replace(
            "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
            "",
        )
        .into_bytes();
    assert!(inspect(&fixtures::stored(&parts), &ResourceBudget::default()).is_err());
}

#[test]
fn identification_delivers_part_events_once_and_rejects_bad_relationships() {
    let budget = ResourceBudget::default();
    let cancellation = Cancellation::default();
    let mut work = Work::new(&budget, &cancellation).unwrap();
    let mut parts = fixtures::parts("docx");
    parts[2].1 = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>synthetic</w:t></w:r></w:p></w:body></w:document>"#.to_vec();
    let bytes = fixtures::stored(&parts);
    let mut texts = Vec::new();
    let info = identify_with_xml(&bytes, &mut work, |name, node| {
        if let Node::Text(value) = node {
            texts.push((name.to_owned(), value.clone()));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(info.kind, OfficeKind::Docx);
    assert_eq!(
        texts,
        [("word/document.xml".to_owned(), "synthetic".to_owned())]
    );
    parts[1].1 = fixtures::rels(&[("r1", OFFICE_REL, "missing.xml")]);
    let mut work = Work::new(&budget, &cancellation).unwrap();
    assert!(identify_with_xml(&fixtures::stored(&parts), &mut work, |_, _| Ok(())).is_err());
}
#[test]
fn identifies_xlsx() {
    assert_eq!(
        inspect(
            &fixtures::stored(&fixtures::parts("xlsx")),
            &ResourceBudget::default()
        )
        .unwrap()
        .kind,
        OfficeKind::Xlsx
    );
}
#[test]
fn identifies_pptx() {
    assert_eq!(
        inspect(
            &fixtures::stored(&fixtures::parts("pptx")),
            &ResourceBudget::default()
        )
        .unwrap()
        .kind,
        OfficeKind::Pptx
    );
}
#[test]
fn supports_deflate() {
    inspect(
        &fixtures::deflated(&fixtures::parts("docx")),
        &ResourceBudget::default(),
    )
    .unwrap();
}
#[test]
fn missing_components_and_wrong_namespace_fail() {
    for index in 0..3 {
        let mut parts = fixtures::parts("docx");
        parts.remove(index);
        assert!(inspect(&fixtures::stored(&parts), &ResourceBudget::default()).is_err());
    }
    let mut parts = fixtures::parts("docx");
    parts[2].1 = b"<document xmlns='wrong'/>".to_vec();
    assert!(inspect(&fixtures::stored(&parts), &ResourceBudget::default()).is_err());
}
#[test]
fn invalid_and_truncated_zip_fail() {
    for bytes in [
        b"not zip".to_vec(),
        vec![],
        fixtures::stored(&fixtures::parts("docx"))[..90].to_vec(),
    ] {
        assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
    }
}
#[test]
fn duplicate_entries_fail_before_library_map() {
    let parts = vec![("same.xml".into(), vec![]), ("same.xml".into(), vec![])];
    assert_eq!(
        open_result(&fixtures::stored(&parts), &ResourceBudget::default()),
        Err(OfficeError::Path)
    );
}
#[test]
fn unsafe_names_fail() {
    for name in [
        "../x",
        "/x",
        "C:/x",
        "C:x",
        "\\\\host\\x",
        "//host/x",
        "a\\b",
        "a//b",
        "a/./b",
        "a/../b",
        "a%2fb",
        "a.",
        "a ",
        "a?b",
        "a\0b",
    ] {
        assert_eq!(
            open_result(
                &fixtures::stored(&[(name.into(), vec![])]),
                &ResourceBudget::default()
            ),
            Err(OfficeError::Path),
            "{name}"
        );
    }
}
#[test]
fn case_and_directory_aliases_fail() {
    for (a, b) in [("A.xml", "a.xml"), ("a/", "a"), ("a", "a/b")] {
        assert_eq!(
            open_result(
                &fixtures::stored(&[(a.into(), vec![]), (b.into(), vec![])]),
                &ResourceBudget::default()
            ),
            Err(OfficeError::Path)
        );
    }
}
#[test]
fn local_central_disagreement_fails() {
    let mut bytes = fixtures::stored(&[("x.xml".into(), b"<x/>".to_vec())]);
    bytes[30] = b'y';
    assert_eq!(
        open_result(&bytes, &ResourceBudget::default()),
        Err(OfficeError::Zip)
    );
}
#[test]
fn overlapping_entries_fail() {
    let mut bytes = fixtures::stored(&[("a".into(), vec![]), ("b".into(), vec![])]);
    let c = central(&bytes);
    bytes[c + 47 + 42..c + 47 + 46].copy_from_slice(&0u32.to_le_bytes());
    assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
}
#[test]
fn entry_count_limit_precedes_allocation() {
    let mut b = ResourceBudget::default();
    b.limits.max_archive_entries = 2;
    assert_eq!(
        open_result(&fixtures::stored(&fixtures::parts("docx")), &b),
        Err(OfficeError::Limit)
    );
}
#[test]
fn input_size_limit() {
    let mut b = ResourceBudget::default();
    b.limits.max_input_bytes = 1024;
    assert_eq!(
        open_result(&fixtures::stored(&[("a".into(), vec![0; 1024])]), &b),
        Err(OfficeError::Limit)
    );
}
#[test]
fn entry_size_limit() {
    let mut b = ResourceBudget::default();
    b.limits.max_archive_entry_bytes = 1024;
    assert_eq!(
        open_result(&fixtures::stored(&[("a".into(), vec![0; 1025])]), &b),
        Err(OfficeError::Limit)
    );
}
#[test]
fn aggregate_and_repeated_reads_are_charged() {
    let mut b = ResourceBudget::default();
    b.limits.max_decompressed_bytes = 1024;
    let c = Cancellation::default();
    let mut work = Work::new(&b, &c).unwrap();
    let bytes = fixtures::stored(&[("a".into(), vec![0; 600]), ("b".into(), vec![0; 500])]);
    let mut p = Package::open(&bytes, &mut work).unwrap();
    p.read("a", &mut work).unwrap();
    assert_eq!(work.decompressed, 600);
    assert_eq!(p.read("a", &mut work), Err(OfficeError::Limit));
    let mut work = Work::new(&b, &c).unwrap();
    p.read("a", &mut work).unwrap();
    assert_eq!(p.read("b", &mut work), Err(OfficeError::Limit));
}
#[test]
fn compression_ratio_limit() {
    let mut b = ResourceBudget::default();
    b.limits.max_compression_ratio = 2;
    let bytes = fixtures::deflated(&[(
        "a.xml".into(),
        format!("<x>{}</x>", "a".repeat(2000)).into_bytes(),
    )]);
    assert_eq!(open_result(&bytes, &b), Err(OfficeError::Limit));
}
#[test]
fn crc_and_invalid_deflate_fail() {
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    for deflated in [false, true] {
        let parts = [("a.xml".into(), b"<x>content</x>".to_vec())];
        let mut bytes = if deflated {
            fixtures::deflated(&parts)
        } else {
            fixtures::stored(&parts)
        };
        let name_len = u16::from_le_bytes(bytes[26..28].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(bytes[28..30].try_into().unwrap()) as usize;
        bytes[30 + name_len + extra_len] ^= 0xff;
        let mut work = Work::new(&b, &c).unwrap();
        let mut p = Package::open(&bytes, &mut work).unwrap();
        assert!(p.read("a.xml", &mut work).is_err());
    }
}
#[test]
fn forged_decompressed_size_fails() {
    for size in [3u32, 20] {
        let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
        let c = central(&bytes);
        bytes[22..26].copy_from_slice(&size.to_le_bytes());
        bytes[c + 24..c + 28].copy_from_slice(&size.to_le_bytes());
        let b = ResourceBudget::default();
        let cancel = Cancellation::default();
        let mut work = Work::new(&b, &cancel).unwrap();
        let mut p = Package::open(&bytes, &mut work).unwrap();
        assert!(p.read("a.xml", &mut work).is_err());
    }
}
#[test]
fn malformed_xml_is_never_success() {
    for s in [
        "<x>",
        "<x></y>",
        "<x/><y/>",
        "text<x/>",
        "<x a='1' a='2'/>",
        "<p:x/>",
        "<x a='<bad'/>",
        "<x>&missing;</x>",
        "<x>&#0;</x>",
        "<x>]]></x>",
        "<1bad/>",
        "<x a='&bad;'/>",
        "<x xmlns:a='urn:a' xmlns:b='urn:a' a:t='1' b:t='2'/>",
    ] {
        assert!(
            xml_result(s.as_bytes(), &ResourceBudget::default()).is_err(),
            "{s}"
        );
    }
}
#[test]
fn xml_namespaces_cdata_and_references() {
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    let mut work = Work::new(&b, &c).unwrap();
    let mut values = String::new();
    xml::parse(b"<?xml version='1.0' encoding='UTF-8'?><p:x xmlns:p='urn:x' p:a='&quot;'>&lt;&#65;&#x1f600;<![CDATA[&raw]]></p:x>", &mut work, |node| {
        match node { Node::Start(e) => { assert_eq!(e.namespace,"urn:x"); assert_eq!(e.attributes[&("urn:x".into(),"a".into())], "\""); }, Node::Text(t) => values.push_str(&t), _ => {} } Ok(())
    }).unwrap();
    assert_eq!(values, "<A😀&raw");
}
#[test]
fn xml_depth_limit() {
    let mut b = ResourceBudget::default();
    b.limits.max_xml_depth = 2;
    assert_eq!(
        xml_result(b"<a><b><c/></b></a>", &b),
        Err(OfficeError::Limit)
    );
}
#[test]
fn xml_event_limit_is_aggregate() {
    let mut b = ResourceBudget::default();
    b.limits.max_xml_events = 3;
    let c = Cancellation::default();
    let mut work = Work::new(&b, &c).unwrap();
    xml::parse(b"<a/>", &mut work, |_| Ok(())).unwrap();
    assert_eq!(
        xml::parse(b"<a/>", &mut work, |_| Ok(())),
        Err(OfficeError::Limit)
    );
}
#[test]
fn xml_token_and_attribute_limits() {
    let mut b = ResourceBudget::default();
    b.limits.max_xml_attributes = 1;
    assert_eq!(xml_result(b"<a x='1' y='2'/>", &b), Err(OfficeError::Limit));
    b.limits.max_xml_token_bytes = 64;
    for s in [
        format!("<a>{}</a>", "t".repeat(65)),
        format!("<a x='{}'/>", "v".repeat(65)),
        format!("<!--{}--><a/>", "c".repeat(65)),
    ] {
        assert_eq!(xml_result(s.as_bytes(), &b), Err(OfficeError::Limit));
    }
}
#[test]
fn xml_decoded_text_limit() {
    let mut b = ResourceBudget::default();
    b.limits.max_decoded_text_bytes = 1024;
    assert_eq!(
        xml_result(format!("<a>{}</a>", "t".repeat(1025)).as_bytes(), &b),
        Err(OfficeError::Limit)
    );
}
#[test]
fn dtd_external_entities_and_xinclude_rejected() {
    for s in [
        "<!DOCTYPE a><a/>",
        "<!DOCTYPE a [<!ENTITY e SYSTEM 'file:///secret'>]><a>&e;</a>",
        "<!DOCTYPE a SYSTEM 'https://example.invalid/a'><a/>",
        "<x xmlns='http://www.w3.org/2001/XInclude' href='file:///secret'/>",
        "<?danger x?><a/>",
    ] {
        assert!(xml_result(s.as_bytes(), &ResourceBudget::default()).is_err());
    }
}
#[test]
fn unsupported_encodings() {
    for bytes in [
        b"<?xml version='1.0' encoding='UTF-16'?><a/>".to_vec(),
        vec![0xff, 0xfe, 0, 0],
        b"<?xml version='1.1'?><a/>".to_vec(),
    ] {
        assert!(xml_result(&bytes, &ResourceBudget::default()).is_err());
    }
}
#[test]
fn resolves_internal_targets() {
    assert_eq!(
        resolve("word/document.xml", "../shared/info.xml").unwrap(),
        "shared/info.xml"
    );
    assert_eq!(
        resolve("", "word/document.xml").unwrap(),
        "word/document.xml"
    );
    for target in [
        "../../escape",
        "/a",
        "C:/a",
        "//host/a",
        "https://x",
        "a%2fb",
        "./a",
        "a#fragment",
        "a//b",
        "a\\b",
    ] {
        assert!(resolve("word/document.xml", target).is_err(), "{target}");
    }
}
#[test]
fn external_relationship_rejected() {
    let mut p = fixtures::parts("docx");
    let rel = String::from_utf8(p[1].1.clone())
        .unwrap()
        .replace("Target=", "TargetMode='External' Target=");
    p[1].1 = rel.into_bytes();
    assert!(inspect(&fixtures::stored(&p), &ResourceBudget::default()).is_err());
}
#[test]
fn relationship_cycles_and_depth() {
    let mut p = fixtures::parts("docx");
    p.push(("word/next.xml".into(), b"<next/>".to_vec()));
    p.push((
        "word/_rels/document.xml.rels".into(),
        fixtures::rels(&[("next", "urn:next", "next.xml")]),
    ));
    let mut b = ResourceBudget::default();
    b.limits.max_relationship_depth = 1;
    assert_eq!(
        inspect(&fixtures::stored(&p), &b).unwrap_err(),
        OfficeError::Limit
    );
    p.push((
        "word/_rels/next.xml.rels".into(),
        fixtures::rels(&[("back", "urn:next", "document.xml")]),
    ));
    assert_eq!(
        inspect(&fixtures::stored(&p), &ResourceBudget::default()).unwrap_err(),
        OfficeError::RelationshipCycle
    );
}
#[test]
fn relationship_count_and_duplicate_ids() {
    let mut b = ResourceBudget::default();
    b.limits.max_relationships = 1;
    let mut p = fixtures::parts("docx");
    p.push(("word/next.xml".into(), b"<next/>".to_vec()));
    p.push((
        "word/_rels/document.xml.rels".into(),
        fixtures::rels(&[("next", "urn:next", "next.xml")]),
    ));
    assert_eq!(
        inspect(&fixtures::stored(&p), &b).unwrap_err(),
        OfficeError::Limit
    );
    p[1].1 = fixtures::rels(&[
        ("r1", OFFICE_REL, "word/document.xml"),
        ("r1", "urn:other", "word/document.xml"),
    ]);
    assert!(inspect(&fixtures::stored(&p), &ResourceBudget::default()).is_err());
}
#[test]
fn encrypted_zip_and_legacy_container() {
    let mut bytes = fixtures::stored(&[("a".into(), vec![])]);
    let c = central(&bytes);
    bytes[6] |= 1;
    bytes[c + 8] |= 1;
    assert_eq!(
        open_result(&bytes, &ResourceBudget::default()),
        Err(OfficeError::Encrypted)
    );
    assert_eq!(
        open_result(
            &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1],
            &ResourceBudget::default()
        ),
        Err(OfficeError::LegacyOrEncrypted)
    );
}
#[test]
fn unsupported_compression() {
    let mut bytes = fixtures::stored(&[("a".into(), vec![])]);
    let c = central(&bytes);
    bytes[8] = 12;
    bytes[c + 10] = 12;
    assert_eq!(
        open_result(&bytes, &ResourceBudget::default()),
        Err(OfficeError::Unsupported)
    );
}
#[test]
fn macros_and_embedded_objects_rejected() {
    let mut p = fixtures::parts("docx");
    p.push(("word/vbaProject.bin".into(), vec![0]));
    assert!(inspect(&fixtures::stored(&p), &ResourceBudget::default()).is_err());
    let mut p = fixtures::parts("docx");
    p[0].1 = String::from_utf8(p[0].1.clone())
        .unwrap()
        .replace(
            "wordprocessingml.document.main+xml",
            "wordprocessingml.document.macroEnabled.main+xml",
        )
        .into_bytes();
    assert_eq!(
        inspect(&fixtures::stored(&p), &ResourceBudget::default()).unwrap_err(),
        OfficeError::Unsupported
    );
    let mut p = fixtures::parts("docx");
    p.push(("word/embeddings/a.bin".into(), b"MZ".to_vec()));
    assert_eq!(
        inspect(&fixtures::stored(&p), &ResourceBudget::default()).unwrap_err(),
        OfficeError::Unsupported
    );
}
#[test]
fn cancellation_and_deadline() {
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    c.cancel();
    let mut work = Work::new(&b, &c).unwrap();
    assert_eq!(
        Package::open(&fixtures::stored(&fixtures::parts("docx")), &mut work).err(),
        Some(OfficeError::Cancelled)
    );
    assert_eq!(
        xml::parse(b"<a/>", &mut work, |_| Ok(())),
        Err(OfficeError::Cancelled)
    );
    let c = Cancellation::default();
    let mut work = Work::new(&b, &c).unwrap();
    work.started = Instant::now() - b.limits.parsing_duration;
    assert_eq!(
        xml::parse(b"<a/>", &mut work, |_| Ok(())),
        Err(OfficeError::TimedOut)
    );
}
#[test]
fn invalid_office_budgets_rejected() {
    for field in 0..7 {
        let mut b = ResourceBudget::default();
        match field {
            0 => b.limits.max_archive_entry_bytes = 0,
            1 => b.limits.max_xml_depth = 0,
            2 => b.limits.max_xml_events = 0,
            3 => b.limits.max_xml_token_bytes = 0,
            4 => b.limits.max_xml_attributes = 0,
            5 => b.limits.max_relationships = 0,
            _ => b.limits.max_relationship_depth = 0,
        }
        assert!(b.validate().is_err());
    }
}

#[test]
fn data_descriptors_must_match_directory() {
    for signature in [false, true] {
        let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
        let c = central(&bytes);
        let fields = bytes[c + 16..c + 28].to_vec();
        let mut descriptor = if signature {
            b"PK\x07\x08".to_vec()
        } else {
            vec![]
        };
        descriptor.extend(fields);
        let shift = descriptor.len();
        bytes.splice(c..c, descriptor);
        let c = c + shift;
        bytes[6] = 8;
        bytes[c + 8] = 8;
        bytes[14..26].fill(0);
        let end = bytes.len() - 22;
        bytes[end + 16..end + 20].copy_from_slice(&(c as u32).to_le_bytes());
        let b = ResourceBudget::default();
        let cancel = Cancellation::default();
        let mut work = Work::new(&b, &cancel).unwrap();
        let mut p = Package::open(&bytes, &mut work).unwrap();
        assert_eq!(p.read("a.xml", &mut work).unwrap(), b"<x/>");
        bytes[c - 1] ^= 1;
        assert_eq!(open_result(&bytes, &b), Err(OfficeError::Zip));
    }
}
#[test]
fn zip64_split_disks_and_symlinks_are_unsupported() {
    let original = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
    let c = central(&original);
    let end = original.len() - 22;
    for (offset, value) in [(c + 20, u32::MAX), (c + 38, 0xa0000000)] {
        let mut bytes = original.clone();
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(
            open_result(&bytes, &ResourceBudget::default()),
            Err(OfficeError::Unsupported)
        );
    }
    let mut bytes = original;
    bytes[end + 4] = 1;
    assert_eq!(
        open_result(&bytes, &ResourceBudget::default()),
        Err(OfficeError::Unsupported)
    );
}
#[test]
fn implicit_directory_case_aliases_fail() {
    for (a, b) in [("A", "a/b"), ("A/b", "a/c")] {
        assert_eq!(
            open_result(
                &fixtures::stored(&[(a.into(), vec![]), (b.into(), vec![])]),
                &ResourceBudget::default()
            ),
            Err(OfficeError::Path)
        );
    }
}
#[test]
fn xml_token_boundary_bom_and_declarations() {
    let mut b = ResourceBudget::default();
    b.limits.max_xml_token_bytes = 64;
    xml_result(format!("<a>{}</a>", "t".repeat(64)).as_bytes(), &b).unwrap();
    xml_result(
        "\u{feff}<?xml version='1.0' encoding='utf-8'?><a/>".as_bytes(),
        &b,
    )
    .unwrap();
    for s in [
        "<?xml version='1.0' version='1.0'?><a/>",
        "<?xml version='1.0' unknown='x'?><a/>",
        "<?xml version='1.0' standalone='yes' encoding='utf-8'?><a/>",
        "<?xml version='1.0' standalone='maybe'?><a/>",
    ] {
        assert!(
            xml_result(s.as_bytes(), &ResourceBudget::default()).is_err(),
            "{s}"
        );
    }
}
#[test]
fn cancellation_between_xml_events_and_entry_reads() {
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    let mut work = Work::new(&b, &c).unwrap();
    assert_eq!(
        xml::parse(b"<a>synthetic</a>", &mut work, |_| {
            c.cancel();
            Ok(())
        }),
        Err(OfficeError::Cancelled)
    );
    let c = Cancellation::default();
    let mut work = Work::new(&b, &c).unwrap();
    let bytes = fixtures::stored(&[("a".into(), vec![0; 10])]);
    let mut p = Package::open(&bytes, &mut work).unwrap();
    c.cancel();
    assert_eq!(p.read("a", &mut work), Err(OfficeError::Cancelled));
}
#[test]
fn unreferenced_xml_and_binary_parts_are_checked() {
    for (name, data) in [
        ("unused.xml", b"<unclosed>".to_vec()),
        ("payload.exe", b"MZ".to_vec()),
    ] {
        let mut p = fixtures::parts("docx");
        p.push((name.into(), data));
        assert!(inspect(&fixtures::stored(&p), &ResourceBudget::default()).is_err());
    }
}
#[test]
fn relationships_require_existing_contained_targets() {
    for target in [
        "missing.xml",
        "../escape.xml",
        "/word/document.xml",
        "https://example.invalid/a.xml",
    ] {
        let mut p = fixtures::parts("docx");
        p[1].1 = fixtures::rels(&[("r1", OFFICE_REL, target)]);
        assert!(inspect(&fixtures::stored(&p), &ResourceBudget::default()).is_err());
    }
    assert_eq!(
        relationship_source("_rels/root.xml.rels").unwrap(),
        "root.xml"
    );
    assert_eq!(
        relationship_source("word/_rels/document.xml.rels").unwrap(),
        "word/document.xml"
    );
}
#[test]
fn upper_bounds_on_all_new_budgets_are_validated() {
    for field in 0..7 {
        let mut b = ResourceBudget::default();
        match field {
            0 => b.limits.max_archive_entry_bytes = 256 * 1024 * 1024 + 1,
            1 => b.limits.max_xml_depth = 257,
            2 => b.limits.max_xml_events = 10_000_001,
            3 => b.limits.max_xml_token_bytes = 1024 * 1024 + 1,
            4 => b.limits.max_xml_attributes = 1025,
            5 => b.limits.max_relationships = 100_001,
            _ => b.limits.max_relationship_depth = 257,
        }
        assert!(b.validate().is_err());
    }
}

#[test]
fn truncated_deflate_must_have_stream_end_even_when_crc_and_size_match() {
    let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
    // Non-final Stored Deflate block, deliberately missing the next/final block.
    let data = 35;
    bytes.splice(
        data..data + 4,
        [0u8, 4, 0, 0xfb, 0xff, b'<', b'x', b'/', b'>'],
    );
    let c = central(&bytes);
    let end = bytes.len() - 22;
    bytes[8] = 8;
    bytes[c + 10] = 8;
    bytes[18..22].copy_from_slice(&9u32.to_le_bytes());
    bytes[c + 20..c + 24].copy_from_slice(&9u32.to_le_bytes());
    bytes[end + 16..end + 20].copy_from_slice(&(c as u32).to_le_bytes());
    let b = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&b, &cancel).unwrap();
    let mut p = Package::open(&bytes, &mut work).unwrap();
    assert!(p.read("a.xml", &mut work).is_err());
}

#[test]
fn acceptance_archive_comment_cannot_select_a_different_archive() {
    let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
    let end = bytes.len() - 22;
    let mut comment = fixtures::stored(&[("a.xml".into(), b"<y/>".to_vec())]);
    // The nested EOCD does not end at EOF; only the original EOCD satisfies
    // preflight. A permissive library may still prefer this embedded archive.
    comment.push(0);
    bytes[end + 20..end + 22].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    bytes.extend(comment);
    let budget = ResourceBudget::default();
    let cancellation = Cancellation::default();
    let mut work = Work::new(&budget, &cancellation).unwrap();
    if let Ok(mut package) = Package::open(&bytes, &mut work) {
        assert_eq!(
            package.read("a.xml", &mut work).unwrap(),
            b"<x/>",
            "library selected comment archive bytes"
        );
    }
    assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
}

#[test]
fn acceptance_failed_read_cannot_restart_unaccounted_work() {
    for corrupt_crc in [false, true] {
        let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
        if corrupt_crc {
            bytes[35] ^= 1;
        } else {
            // A library can produce four bytes then reject its declared-size
            // cap before returning a byte count to the caller.
            let c = central(&bytes);
            bytes[22..26].copy_from_slice(&3u32.to_le_bytes());
            bytes[c + 24..c + 28].copy_from_slice(&3u32.to_le_bytes());
        }
        let b = ResourceBudget::default();
        let cancel = Cancellation::default();
        let mut work = Work::new(&b, &cancel).unwrap();
        let mut p = Package::open(&bytes, &mut work).unwrap();
        assert!(p.read("a.xml", &mut work).is_err());
        let charged = work.decompressed;
        assert!(work.check().is_err(), "failed work must not be reusable");
        assert!(p.read("a.xml", &mut work).is_err());
        assert_eq!(
            work.decompressed, charged,
            "retry must stop before decompression"
        );
    }
}

#[test]
fn acceptance_version_metadata_must_agree_and_remain_zip32() {
    for (local, directory) in [(20u16, 45u16), (45, 20), (45, 45)] {
        let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
        let c = central(&bytes);
        bytes[4..6].copy_from_slice(&local.to_le_bytes());
        bytes[c + 6..c + 8].copy_from_slice(&directory.to_le_bytes());
        assert!(
            open_result(&bytes, &ResourceBudget::default()).is_err(),
            "{local} {directory}"
        );
    }
}

#[test]
fn acceptance_xml_declaration_must_be_first() {
    for leading in [" ", "\n", "\r\n", "   "] {
        let text = format!("{leading}<?xml version='1.0'?><a/>");
        assert!(xml_result(text.as_bytes(), &ResourceBudget::default()).is_err());
    }
}

#[test]
fn acceptance_relationship_uri_decodes_safe_escapes_before_containment() {
    assert_eq!(
        resolve("word/document.xml", "%6eext.xml").unwrap(),
        "word/next.xml"
    );
    for target in [
        "%2e%2e/escape.xml",
        "..%2fescape.xml",
        "%252e%252e/x",
        "x%23frag",
        "x%3fquery",
        "x%5cy",
        "%00",
        "%ff",
        "%",
        "%GG",
        "https%3a//host/x",
    ] {
        assert!(resolve("word/document.xml", target).is_err(), "{target}");
    }
}

#[test]
fn acceptance_plain_archive_comments_and_offsets() {
    let original = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
    let end = original.len() - 22;
    let mut bytes = original.clone();
    bytes[end + 20..end + 22].copy_from_slice(&12u16.to_le_bytes());
    bytes.extend_from_slice(b"test comment");
    open_result(&bytes, &ResourceBudget::default()).unwrap();
    bytes.pop();
    assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
    for offset in [end + 16, central(&original) + 42] {
        let mut bytes = original.clone();
        bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
    }
    let mut bytes = original;
    bytes.push(0);
    assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
}

#[test]
fn acceptance_zip64_locator_in_directory_comment_is_rejected() {
    let mut bytes = fixtures::stored(&[("a.xml".into(), b"<x/>".to_vec())]);
    let c = central(&bytes);
    let end = bytes.len() - 22;
    let mut comment = [0u8; 20];
    comment[..4].copy_from_slice(b"PK\x06\x07");
    bytes.splice(end..end, comment);
    bytes[c + 32..c + 34].copy_from_slice(&20u16.to_le_bytes());
    let end = bytes.len() - 22;
    bytes[end + 12..end + 16].copy_from_slice(&((end - c) as u32).to_le_bytes());
    assert_eq!(
        open_result(&bytes, &ResourceBudget::default()),
        Err(OfficeError::Unsupported)
    );
}

#[test]
fn acceptance_overlap_with_valid_distinct_local_headers_is_rejected() {
    let nested = fixtures::stored(&[("b".into(), b"payload".to_vec())]);
    let nested = nested[..central(&nested)].to_vec();
    let mut bytes = fixtures::stored(&[("a".into(), nested), ("b".into(), b"payload".to_vec())]);
    let c = central(&bytes);
    // Both local names/CRC/size fields agree with their own central headers,
    // but b's local range is inside a's data rather than its own record.
    bytes[c + 47 + 42..c + 47 + 46].copy_from_slice(&31u32.to_le_bytes());
    assert_eq!(
        open_result(&bytes, &ResourceBudget::default()),
        Err(OfficeError::Zip)
    );
}

#[test]
fn acceptance_encryption_flags_and_extra_fields_fail_closed() {
    let original = fixtures::stored(&[("a".into(), vec![])]);
    let c = central(&original);
    for flags in [1u16, 0x40, 0x2000] {
        for only_local in [false, true] {
            let mut bytes = original.clone();
            let offset = if only_local { 6 } else { c + 8 };
            bytes[offset..offset + 2].copy_from_slice(&flags.to_le_bytes());
            assert!(open_result(&bytes, &ResourceBudget::default()).is_err());
        }
    }
    for tag in [0x0001u16, 0x0017, 0x7075, 0x9901] {
        let mut bytes = original.clone();
        let mut extra = tag.to_le_bytes().to_vec();
        extra.extend_from_slice(&0u16.to_le_bytes());
        bytes.splice(c + 47..c + 47, extra);
        bytes[c + 30..c + 32].copy_from_slice(&4u16.to_le_bytes());
        let end = bytes.len() - 22;
        bytes[end + 12..end + 16].copy_from_slice(&((end - c) as u32).to_le_bytes());
        assert_eq!(
            open_result(&bytes, &ResourceBudget::default()),
            Err(OfficeError::Unsupported)
        );
    }
}

#[test]
fn acceptance_xml_cumulative_attributes_and_markup_bytes() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_decoded_text_bytes = 1024;
    let cancellation = Cancellation::default();
    let mut work = Work::new(&budget, &cancellation).unwrap();
    let text = format!("<a x='{}'/>", "x".repeat(600));
    xml::parse(text.as_bytes(), &mut work, |_| Ok(())).unwrap();
    assert_eq!(
        xml::parse(text.as_bytes(), &mut work, |_| Ok(())),
        Err(OfficeError::Limit)
    );
    assert_eq!(work.check(), Err(OfficeError::Limit));
    // Raw XML comments consume archive bytes even though they contain no text
    // events. The aggregate decompression limit still applies to them.
    budget.limits.max_decompressed_bytes = 1024;
    let mut work = Work::new(&budget, &cancellation).unwrap();
    let cached = format!("<a><!--{}--></a>", "c".repeat(600));
    xml::parse(cached.as_bytes(), &mut work, |_| Ok(())).unwrap();
    assert_eq!(
        xml::parse(cached.as_bytes(), &mut work, |_| Ok(())),
        Err(OfficeError::Limit)
    );
    let mut parts = fixtures::parts("docx");
    parts[2].1 = format!(r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><!--{}--></document>"#,"c".repeat(900)).into_bytes();
    assert_eq!(
        inspect(&fixtures::stored(&parts), &budget).unwrap_err(),
        OfficeError::Limit
    );
}

#[test]
fn acceptance_namespaces_and_percent_targets_are_semantic() {
    let mut parts = fixtures::parts("docx");
    parts[1].1 = fixtures::rels(&[("r1", OFFICE_REL, "word/%64ocument.xml")]);
    assert_eq!(
        inspect(&fixtures::stored(&parts), &ResourceBudget::default())
            .unwrap()
            .main_part,
        "word/document.xml"
    );
    for index in 0..3 {
        let mut parts = fixtures::parts("docx");
        let xml = String::from_utf8(parts[index].1.clone()).unwrap();
        parts[index].1 = xml
            .replace("http://schemas.openxmlformats.org/", "urn:spoof/")
            .into_bytes();
        assert!(inspect(&fixtures::stored(&parts), &ResourceBudget::default()).is_err());
    }
    for xml in [
        "<x xmlns:a='urn:a' xmlns:b='urn:a' a:v='1' b:v='2'/>",
        "<p:include xmlns:p='http://www.w3.org/2001/XInclude'/>",
        "<x>&nbsp;</x>",
        "<x a='&nbsp;'/>",
    ] {
        assert!(xml_result(xml.as_bytes(), &ResourceBudget::default()).is_err());
    }
}

#[test]
fn acceptance_disconnected_cycles_and_memoized_long_paths_fail() {
    let mut parts = fixtures::parts("docx");
    for (name, target) in [("a", "b"), ("b", "a")] {
        parts.push((format!("{name}.xml"), b"<x/>".to_vec()));
        parts.push((
            format!("_rels/{name}.xml.rels"),
            fixtures::rels(&[("r1", "urn:next", &format!("{target}.xml"))]),
        ));
    }
    assert_eq!(
        inspect(&fixtures::stored(&parts), &ResourceBudget::default()).unwrap_err(),
        OfficeError::RelationshipCycle
    );
    let mut graph = BTreeMap::new();
    for (source, targets) in [
        ("", vec!["a", "z"]),
        ("a", vec!["shared"]),
        ("shared", vec!["leaf"]),
        ("z", vec!["b"]),
        ("b", vec!["shared"]),
    ] {
        graph.insert(
            source.into(),
            targets
                .into_iter()
                .map(|target| Relationship {
                    id: target.into(),
                    kind: "urn:next".into(),
                    target: target.into(),
                })
                .collect(),
        );
    }
    let mut budget = ResourceBudget::default();
    budget.limits.max_relationship_depth = 3;
    let cancellation = Cancellation::default();
    let work = Work::new(&budget, &cancellation).unwrap();
    let part_types = BTreeMap::new();
    let graph_context = GraphContext::new(&part_types, OfficeKind::Docx, &graph, 0, &work).unwrap();
    assert_eq!(
        graph_height(
            "",
            &graph,
            &graph_context,
            &mut BTreeSet::new(),
            &mut BTreeMap::new(),
            0,
            &work
        ),
        Err(OfficeError::Limit)
    );
}

#[test]
fn reciprocal_notes_exception_requires_pptx_exact_roles_and_types() {
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    for attack in 0..5 {
        let mut types = BTreeMap::from([
            (
                "s.xml".to_string(),
                std::sync::Arc::<str>::from(PPTX_SLIDE_TYPE),
            ),
            (
                "n.xml".to_string(),
                std::sync::Arc::<str>::from(PPTX_NOTES_SLIDE_TYPE),
            ),
        ]);
        if attack == 2 {
            types.insert("n.xml".into(), std::sync::Arc::from(PPTX_SLIDE_TYPE));
        }
        let edge = |kind: &str, target: &str| Relationship {
            id: "r".into(),
            kind: kind.into(),
            target: target.into(),
        };
        let graph = BTreeMap::from([
            (
                "s.xml".to_string(),
                vec![edge(
                    if attack == 3 {
                        PPTX_SLIDE_REL
                    } else {
                        PPTX_NOTES_SLIDE_REL
                    },
                    "n.xml",
                )],
            ),
            (
                "n.xml".to_string(),
                vec![edge(
                    if attack == 4 {
                        PPTX_NOTES_SLIDE_REL
                    } else {
                        PPTX_SLIDE_REL
                    },
                    "s.xml",
                )],
            ),
        ]);
        let work = Work::new(&b, &c).unwrap();
        let result = GraphContext::new(
            &types,
            if attack == 1 {
                OfficeKind::Docx
            } else {
                OfficeKind::Pptx
            },
            &graph,
            0,
            &work,
        )
        .and_then(|context| {
            graph_height(
                "s.xml",
                &graph,
                &context,
                &mut BTreeSet::new(),
                &mut BTreeMap::new(),
                0,
                &work,
            )
        });
        if attack == 0 {
            assert!(result.is_ok());
        } else {
            assert_eq!(result, Err(OfficeError::RelationshipCycle), "{attack}");
        }
    }
}

#[test]
fn acceptance_paired_components_retain_both_members_edges() {
    let types = BTreeMap::from([
        ("s1".into(), std::sync::Arc::<str>::from(PPTX_SLIDE_TYPE)),
        ("s2".into(), std::sync::Arc::<str>::from(PPTX_SLIDE_TYPE)),
        (
            "n1".into(),
            std::sync::Arc::<str>::from(PPTX_NOTES_SLIDE_TYPE),
        ),
        (
            "n2".into(),
            std::sync::Arc::<str>::from(PPTX_NOTES_SLIDE_TYPE),
        ),
    ]);
    let edge = |kind: &str, target: &str| Relationship {
        id: target.into(),
        kind: kind.into(),
        target: target.into(),
    };
    for attack in 0..5 {
        let mut graph = BTreeMap::from([
            ("s1".into(), vec![edge(PPTX_NOTES_SLIDE_REL, "n1")]),
            ("n1".into(), vec![edge(PPTX_SLIDE_REL, "s1")]),
            ("s2".into(), vec![edge(PPTX_NOTES_SLIDE_REL, "n2")]),
            ("n2".into(), vec![edge(PPTX_SLIDE_REL, "s2")]),
        ]);
        let extras: &[(&str, &str)] = match attack {
            0 => &[("n1", "s2")], // Valid acyclic edge between pairs.
            1 => &[("n1", "s2"), ("n2", "s1")],
            2 => &[("s1", "n2"), ("s2", "n1")],
            3 => &[("n1", "s1")], // Incorrectly typed parallel reverse edge.
            _ => &[("s1", "n1")], // Incorrectly typed parallel forward edge.
        };
        for (source, target) in extras {
            graph
                .get_mut(*source)
                .unwrap()
                .push(edge("urn:other", target));
        }
        let b = ResourceBudget::default();
        let c = Cancellation::default();
        let work = Work::new(&b, &c).unwrap();
        let context = GraphContext::new(&types, OfficeKind::Pptx, &graph, 0, &work).unwrap();
        // Notes sort first; reuse cached heights when visiting the slide alias.
        let mut heights = BTreeMap::new();
        let result = graph.keys().try_for_each(|source| {
            graph_height(
                source,
                &graph,
                &context,
                &mut BTreeSet::new(),
                &mut heights,
                0,
                &work,
            )
            .map(|_| ())
        });
        assert_eq!(
            result,
            if attack == 0 {
                Ok(())
            } else {
                Err(OfficeError::RelationshipCycle)
            },
            "{attack}"
        );
    }
}
