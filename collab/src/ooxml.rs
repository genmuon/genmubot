//! Shared OOXML (`roxmltree`, `.rels`, and package target path) helpers used by `collab::sheet`
//! and `genmubot_server::bridge_extras`.
use std::collections::HashMap;

pub const MAX_XML_NODES: u32 = 8_000_000;

const DEFAULT_OOXML_PREFIXES: &[&str] = &[
    "w", "p", "a", "r", "mc", "v", "o", "wp", "pic", "c", "dgm", "m", "w14", "w15", "p14", "a14",
    "ns0", "ns1", "ns2",
];

/// Parses an XML document with DTDs disabled and a bounded node cap.
pub fn parse_xml(text: &str) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
}

fn strip_xml_prolog(mut s: &str) -> &str {
    s = s.trim_start_matches('\u{feff}');
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix("<?") {
            if let Some(end) = rest.find("?>") {
                s = &rest[end + 2..];
                continue;
            }
        } else if let Some(rest) = trimmed.strip_prefix("<!--") {
            if let Some(end) = rest.find("-->") {
                s = &rest[end + 3..];
                continue;
            }
        } else if let Some(rest) = trimmed.strip_prefix("<!DOCTYPE") {
            if let Some(end) = rest.find('>') {
                s = &rest[end + 1..];
                continue;
            }
        }
        return trimmed;
    }
}

fn valid_xml_prefix(prefix: &str) -> bool {
    !prefix.is_empty()
        && prefix != "xml"
        && prefix != "xmlns"
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Parses an OOXML part zero-copy when namespaces are declared, falling back to a synthetic
/// namespace wrapper when fragments omit standard `xmlns:*` declarations.
pub fn with_xml_lenient<R>(text: &str, f: impl FnOnce(roxmltree::Node<'_, '_>) -> R) -> Option<R> {
    match parse_xml(text) {
        Ok(doc) => Some(f(doc.root_element())),
        Err(roxmltree::Error::UnknownNamespace(first_prefix, _)) => {
            let body = strip_xml_prolog(text);
            let mut prefixes: Vec<String> = DEFAULT_OOXML_PREFIXES
                .iter()
                .map(|&p| p.to_owned())
                .collect();
            if valid_xml_prefix(&first_prefix) && !prefixes.iter().any(|p| p == &first_prefix) {
                prefixes.push(first_prefix);
            }
            for _ in 0..8 {
                let mut wrapped = String::with_capacity(body.len() + prefixes.len() * 28 + 32);
                wrapped.push_str("<ooxml_root");
                for p in &prefixes {
                    wrapped.push_str(" xmlns:");
                    wrapped.push_str(p);
                    wrapped.push_str("=\"urn:ooxml:");
                    wrapped.push_str(p);
                    wrapped.push('"');
                }
                wrapped.push('>');
                wrapped.push_str(body);
                wrapped.push_str("</ooxml_root>");
                match parse_xml(&wrapped) {
                    Ok(doc) => return Some(f(doc.root_element())),
                    Err(roxmltree::Error::UnknownNamespace(next, _))
                        if valid_xml_prefix(&next) && !prefixes.iter().any(|p| p == &next) =>
                    {
                        prefixes.push(next);
                    }
                    Err(_) => return None,
                }
            }
            None
        }
        Err(_) => None,
    }
}

/// Returns an attribute value matched by local name regardless of namespace.
pub fn attr<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// Returns a namespaced relationship ID attribute (`r:id`, `ns0:id`, etc.), ignoring unprefixed
/// numeric `id="..."` attributes such as `<p:sldId id="256" r:id="rId2"/>`.
pub fn rel_id<'a>(node: roxmltree::Node<'a, '_>) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.namespace().is_some() && a.name().eq_ignore_ascii_case("id"))
        .map(|a| a.value())
}

fn push_clean_segments<'a>(parts: &mut Vec<&'a str>, path: &'a str) {
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
}

/// Resolves an OOXML relationship `Target` against `base_dir` (e.g. `"xl"` or `"ppt/slides"`).
pub fn resolve_target(base_dir: &str, target: &str) -> String {
    let normalized = target.trim().replace('\\', "/");
    if let Some(abs) = normalized.strip_prefix('/') {
        let mut parts = Vec::new();
        push_clean_segments(&mut parts, abs);
        return parts.join("/");
    }
    let mut trimmed = normalized.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    if !base_dir.is_empty()
        && trimmed
            .strip_prefix(base_dir)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        let mut parts = Vec::new();
        push_clean_segments(&mut parts, trimmed);
        return parts.join("/");
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    push_clean_segments(&mut parts, trimmed);
    parts.join("/")
}

/// Parses an OOXML `.rels` XML payload into `Id -> resolved_target` entries relative to `base_dir`.
/// An address outside the file, such as a web link's, is no part of it and is left out.
pub fn parse_rels(xml: &str, base_dir: &str) -> HashMap<String, String> {
    with_xml_lenient(xml, |root| {
        root.descendants()
            .filter(|n| n.tag_name().name() == "Relationship")
            .filter(|n| n.attribute("TargetMode") != Some("External"))
            .filter_map(|n| {
                let id = n
                    .attributes()
                    .find(|a| a.name().eq_ignore_ascii_case("Id"))?
                    .value();
                let target = n
                    .attributes()
                    .find(|a| a.name().eq_ignore_ascii_case("Target"))?
                    .value();
                Some((id.to_owned(), resolve_target(base_dir, target)))
            })
            .collect()
    })
    .unwrap_or_default()
}
