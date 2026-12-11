//! SOAP envelopes for the mPAY24 ETP interface v1.5 and a small XML reader.
//!
//! The reader refuses document type declarations and resolves only the five
//! predefined entities and character references, so no entity is ever
//! expanded from the document itself. quick-xml never fetches external
//! entities.

use quick_xml::Reader;
use quick_xml::escape::{escape, resolve_predefined_entity};
use quick_xml::events::Event;

/// Deepest element nesting the parser accepts, so the recursive readers and
/// `Drop` of a hostile document can't overflow the stack. Real ETP answers
/// nest fewer than ten levels.
const MAX_DEPTH: usize = 64;

/// Target namespace of the ETP WSDL.
const ETP_NAMESPACE: &str = "https://www.mpay24.com/soap/etp/1.5/ETP.wsdl";

/// A SOAP 1.1 envelope around `<etp:{operation}>`. `children` must already
/// be escaped XML, as [`element`] builds it.
pub(crate) fn envelope(operation: &str, children: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:etp="{ns}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            "<SOAP-ENV:Body><etp:{op}>{children}</etp:{op}></SOAP-ENV:Body></SOAP-ENV:Envelope>"
        ),
        ns = ETP_NAMESPACE,
        op = operation,
        children = children,
    )
}

/// `<name>value</name>` with `value` escaped.
pub(crate) fn element(name: &str, value: &str) -> String {
    format!("<{name}>{}</{name}>", escape(value))
}

/// A parsed element: local name, concatenated text and child elements.
#[derive(Debug, Default)]
pub(crate) struct Element {
    pub(crate) name: String,
    pub(crate) text: String,
    pub(crate) children: Vec<Element>,
}

impl Element {
    /// The first direct child named `name`.
    pub(crate) fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    /// The trimmed text of the first direct child named `name`.
    pub(crate) fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name).map(|child| child.text.trim())
    }

    /// Every direct child named `name`.
    pub(crate) fn children_named<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }

    /// The first element named `name` at any depth, depth first.
    pub(crate) fn find(&self, name: &str) -> Option<&Element> {
        self.children.iter().find_map(|child| {
            (child.name == name)
                .then_some(child)
                .or_else(|| child.find(name))
        })
    }

    /// Like [`Element::find`], taking the element out of the tree.
    pub(crate) fn into_find(self, name: &str) -> Option<Element> {
        self.children.into_iter().find_map(|child| {
            if child.name == name {
                Some(child)
            } else {
                child.into_find(name)
            }
        })
    }
}

/// Parses `xml` into a tree under a nameless root. Returns `None` for
/// anything that is not well-formed UTF-8 XML, has a DOCTYPE, uses an
/// entity other than the predefined five or nests deeper than 64 elements.
pub(crate) fn parse(xml: &[u8]) -> Option<Element> {
    let xml = std::str::from_utf8(xml).ok()?;
    let mut reader = Reader::from_str(xml);
    let mut stack = vec![Element::default()];
    loop {
        match reader.read_event().ok()? {
            Event::Start(start) => {
                // The nameless root is not an element.
                if stack.len() > MAX_DEPTH {
                    return None;
                }
                stack.push(Element {
                    name: start.local_name().as_ref().to_owned(),
                    ..Element::default()
                });
            }
            Event::Empty(start) => stack.last_mut()?.children.push(Element {
                name: start.local_name().as_ref().to_owned(),
                ..Element::default()
            }),
            Event::End(_) => {
                let done = stack.pop()?;
                stack.last_mut()?.children.push(done);
            }
            Event::Text(text) => stack.last_mut()?.text.push_str(&text.xml10_content()),
            Event::CData(data) => stack.last_mut()?.text.push_str(&data.xml10_content()),
            Event::GeneralRef(reference) => {
                let text = &mut stack.last_mut()?.text;
                match reference.resolve_char_ref().ok()? {
                    Some(character) => text.push(character),
                    None => text.push_str(resolve_predefined_entity(&reference.xml10_content())?),
                }
            }
            Event::DocType(_) => return None,
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) => {}
            Event::Eof => break,
        }
    }
    // Exactly the root is left once every element closed.
    let root = stack.pop()?;
    (stack.is_empty() && !root.children.is_empty()).then_some(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_escaped() {
        assert_eq!(
            element("tid", r#"<a href="x">&'"#),
            "<tid>&lt;a href=&quot;x&quot;&gt;&amp;&apos;</tid>"
        );
    }

    #[test]
    fn parses_text_references_and_cdata() {
        let root = parse(b"<a><b>x &amp; &#65;<![CDATA[<c>]]></b><e/></a>").unwrap();
        let a = root.child("a").unwrap();
        assert_eq!(a.child_text("b"), Some("x & A<c>"));
        assert!(a.child("e").is_some());
    }

    #[test]
    fn refuses_nesting_deeper_than_the_cap() {
        let nested = |depth: usize| format!("{}x{}", "<a>".repeat(depth), "</a>".repeat(depth));
        assert!(parse(nested(MAX_DEPTH).as_bytes()).is_some());
        assert!(parse(nested(MAX_DEPTH + 1).as_bytes()).is_none());
        assert!(parse(nested(10_000).as_bytes()).is_none());
    }

    #[test]
    fn refuses_doctype_unknown_entities_and_broken_xml() {
        let bomb = br#"<?xml version="1.0"?><!DOCTYPE a [<!ENTITY x "boom">]><a>&x;</a>"#;
        assert!(parse(bomb).is_none());
        assert!(parse(b"<a>&x;</a>").is_none());
        assert!(parse(b"<a><b></a>").is_none());
        assert!(parse(b"<a>").is_none());
        assert!(parse(b"plain text").is_none());
        assert!(parse(&[0xff, 0xfe]).is_none());
    }
}
