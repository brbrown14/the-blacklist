//! A small streaming XML reader for dump files: it walks a document and
//! hands each record element (a direct child of the root with a given name)
//! to a callback as an in-memory tree. Only one record is in memory at a
//! time.

use std::io::BufRead;

use bb_core::{Error, Result};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};

/// One element with its attributes, text and children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmlNode {
    /// Element name.
    pub name: String,
    /// Attributes in document order.
    pub attrs: Vec<(String, String)>,
    /// Concatenated text directly inside the element.
    pub text: String,
    /// Child elements.
    pub children: Vec<XmlNode>,
}

impl XmlNode {
    /// First child called `name`.
    #[must_use]
    pub fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Children called `name`.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlNode> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Trimmed text of the first child called `name`, when not empty.
    #[must_use]
    pub fn text_of(&self, name: &str) -> Option<&str> {
        self.child(name)
            .map(|c| c.text.trim())
            .filter(|t| !t.is_empty())
    }

    /// An attribute.
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn xml_err(e: impl std::fmt::Display) -> Error {
    Error::invalid(format!("xml: {e}"))
}

// quick-xml 0.42: names and content are `str`; character and entity
// references in text arrive as their own `Event::GeneralRef`.
fn start_node(e: &quick_xml::events::BytesStart<'_>) -> Result<XmlNode> {
    let name = e.name().as_ref().to_owned();
    let mut attrs = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(xml_err)?;
        let key = attr.key.as_ref().to_owned();
        let value = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(xml_err)?
            .into_owned();
        attrs.push((key, value));
    }
    Ok(XmlNode {
        name,
        attrs,
        text: String::new(),
        children: Vec::new(),
    })
}

/// Streams the records called `record` (direct children of the root
/// element). The callback returns `false` to stop early. Returns the number
/// of records handed over.
pub fn read_records<R: BufRead>(
    input: R,
    record: &str,
    mut on_record: impl FnMut(XmlNode) -> Result<bool>,
) -> Result<u64> {
    let mut reader = Reader::from_reader(input);
    let mut buf = Vec::new();
    // Stack of open elements below the root; empty while outside a record.
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut depth: usize = 0;
    let mut count: u64 = 0;
    loop {
        let event = reader.read_event_into(&mut buf).map_err(xml_err)?;
        match event {
            Event::Start(e) => {
                depth += 1;
                if !stack.is_empty() || (depth == 2 && e.name().as_ref() == record) {
                    stack.push(start_node(&e)?);
                }
            }
            Event::Empty(e) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(start_node(&e)?);
                } else if depth == 1 && e.name().as_ref() == record {
                    count += 1;
                    if !on_record(start_node(&e)?)? {
                        break;
                    }
                }
            }
            Event::Text(t) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&t.xml10_content());
                }
            }
            Event::GeneralRef(r) => {
                if let Some(node) = stack.last_mut() {
                    if let Some(c) = r.resolve_char_ref().map_err(xml_err)? {
                        node.text.push(c);
                    } else if let Some(text) = resolve_predefined_entity(&r) {
                        node.text.push_str(text);
                    } else {
                        return Err(xml_err(format!("unknown entity &{};", &*r)));
                    }
                }
            }
            Event::CData(c) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&c.into_inner());
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if let Some(done) = stack.pop() {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(done);
                    } else {
                        count += 1;
                        if !on_record(done)? {
                            break;
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_records() {
        let xml = r#"<artists><artist><id>1</id><name>A &amp; B</name><aliases><name id="7">X</name></aliases></artist><artist><id>2</id><name>C</name></artist></artists>"#;
        let mut seen = Vec::new();
        let n = read_records(xml.as_bytes(), "artist", |node| {
            seen.push(node);
            Ok(true)
        })
        .unwrap();
        assert_eq!(n, 2);
        assert_eq!(seen[0].text_of("name"), Some("A & B"));
        let alias = seen[0]
            .child("aliases")
            .and_then(|a| a.child("name"))
            .unwrap();
        assert_eq!(alias.attr("id"), Some("7"));
        assert_eq!(alias.text, "X");
        assert_eq!(seen[1].text_of("id"), Some("2"));
    }

    #[test]
    fn resolves_references_cdata_and_attribute_escapes() {
        let xml = r#"<r><x a="1 &lt; 2">A&#233;&#x21;<![CDATA[<b> & c]]>&quot;</x></r>"#;
        let mut out = Vec::new();
        read_records(xml.as_bytes(), "x", |n| {
            out.push(n);
            Ok(true)
        })
        .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "A\u{e9}!<b> & c\"");
        assert_eq!(out[0].attrs, vec![("a".to_owned(), "1 < 2".to_owned())]);
        let unknown = read_records("<r><x>&nope;</x></r>".as_bytes(), "x", |_| Ok(true));
        assert!(unknown.is_err());
    }

    #[test]
    fn stops_early() {
        let xml = "<r><x>1</x><x>2</x><x>3</x></r>";
        let n = read_records(xml.as_bytes(), "x", |_| Ok(false)).unwrap();
        assert_eq!(n, 1);
    }
}
