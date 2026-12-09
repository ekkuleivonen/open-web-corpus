use std::collections::{HashMap, HashSet};

use xmlparser::{ElementEnd, StrSpan, Token, Tokenizer};

use super::Dom;
use super::rows::rows;
use super::tree::{DOCUMENT, Data, Tree};
use crate::{Characters, Limits};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

pub fn xml(characters: &Characters, limits: &Limits) -> Option<Dom> {
    if characters.replaced {
        return None;
    }
    let text = characters.text.replace("\r\n", "\n").replace('\r', "\n");
    let mut reader = Reader {
        limits: *limits,
        tree: Tree::new(),
        open: Vec::new(),
        start: None,
        bindings: HashMap::new(),
        declared: Vec::new(),
        held_bytes: 0,
        rooted: false,
        in_document_type: false,
    };
    for token in Tokenizer::from(text.as_str()) {
        reader.read(token.ok()?)?;
    }
    if !reader.rooted || !reader.open.is_empty() {
        return None;
    }
    rows(&reader.tree, limits)
}

struct Open<'a> {
    node: usize,
    prefix: &'a str,
    local: &'a str,
    declared_before: usize,
}

struct Start<'a> {
    prefix: &'a str,
    local: &'a str,
    attributes: Vec<(&'a str, &'a str, &'a str)>,
}

struct Reader<'a> {
    limits: Limits,
    tree: Tree,
    open: Vec<Open<'a>>,
    start: Option<Start<'a>>,
    bindings: HashMap<&'a str, Vec<String>>,
    declared: Vec<&'a str>,
    held_bytes: usize,
    rooted: bool,
    in_document_type: bool,
}

fn starts_with_a_colon(span: StrSpan) -> bool {
    span.as_str().trim_start_matches('<').starts_with(':')
}

impl<'a> Reader<'a> {
    fn read(&mut self, token: Token<'a>) -> Option<()> {
        if self.in_document_type {
            return match token {
                Token::EntityDeclaration { .. } => None,
                Token::DtdEnd { .. } => {
                    self.in_document_type = false;
                    Some(())
                }
                _ => Some(()),
            };
        }
        match token {
            Token::Declaration { .. } => Some(()),
            Token::DtdStart { name, .. } => {
                self.in_document_type = true;
                self.append(Data::Doctype(name.as_str().to_owned()), name.len())
            }
            Token::EmptyDtd { name, .. } => {
                self.append(Data::Doctype(name.as_str().to_owned()), name.len())
            }
            Token::EntityDeclaration { .. } | Token::DtdEnd { .. } => None,
            Token::ProcessingInstruction {
                target, content, ..
            } => {
                let target = target.as_str();
                if target.contains(':') || target.eq_ignore_ascii_case("xml") {
                    return None;
                }
                let data = content.map_or("", |content| content.as_str());
                self.append(
                    Data::ProcessingInstruction {
                        target: target.to_owned(),
                        data: data.to_owned(),
                    },
                    target.len() + data.len(),
                )
            }
            Token::Comment { text, .. } => {
                self.append(Data::Comment(text.as_str().to_owned()), text.len())
            }
            Token::Cdata { text, .. } => {
                self.append(Data::Cdata(text.as_str().to_owned()), text.len())
            }
            Token::Text { text } => self.text(text.as_str()),
            Token::ElementStart {
                prefix,
                local,
                span,
            } => {
                if self.rooted && self.open.is_empty() || starts_with_a_colon(span) {
                    return None;
                }
                self.start = Some(Start {
                    prefix: prefix.as_str(),
                    local: local.as_str(),
                    attributes: Vec::new(),
                });
                Some(())
            }
            Token::Attribute {
                prefix,
                local,
                value,
                span,
            } => {
                if starts_with_a_colon(span) {
                    return None;
                }
                self.start.as_mut()?.attributes.push((
                    prefix.as_str(),
                    local.as_str(),
                    value.as_str(),
                ));
                Some(())
            }
            Token::ElementEnd { end, .. } => match end {
                ElementEnd::Open => self.element(),
                ElementEnd::Empty => {
                    self.element()?;
                    self.close()
                }
                ElementEnd::Close(prefix, local) => {
                    let top = self.open.last()?;
                    if top.prefix != prefix.as_str() || top.local != local.as_str() {
                        return None;
                    }
                    self.close()
                }
            },
        }
    }

    fn hold(&mut self, bytes: usize) -> Option<()> {
        self.held_bytes += bytes;
        (self.held_bytes <= self.limits.text_bytes).then_some(())
    }

    fn parent(&self) -> usize {
        self.open.last().map_or(DOCUMENT, |open| open.node)
    }

    fn append(&mut self, data: Data, bytes: usize) -> Option<()> {
        self.hold(bytes)?;
        let node = self.tree.create(data);
        if node >= self.limits.rows {
            return None;
        }
        let parent = self.parent();
        self.tree.append(parent, node);
        Some(())
    }

    fn text(&mut self, raw: &str) -> Option<()> {
        if self.open.is_empty() {
            return raw.trim_matches([' ', '\t', '\n']).is_empty().then_some(());
        }
        let text = resolved(raw, false)?;
        let parent = self.parent();
        let last = self.tree.nodes[parent].last_child;
        if self.tree.text_mut(last).is_some() {
            self.hold(text.len())?;
            self.tree.text_mut(last)?.push_str(&text);
            return Some(());
        }
        let length = text.len();
        self.append(Data::Text(text), length)
    }

    fn declare(&mut self, prefix: &'a str, namespace: &str) -> Option<()> {
        let allowed = match prefix {
            "xmlns" => false,
            "xml" => namespace == XML_NAMESPACE,
            "" => namespace != XML_NAMESPACE && namespace != XMLNS_NAMESPACE,
            _ => {
                !namespace.is_empty() && namespace != XML_NAMESPACE && namespace != XMLNS_NAMESPACE
            }
        };
        if !allowed {
            return None;
        }
        self.bindings
            .entry(prefix)
            .or_default()
            .push(namespace.to_owned());
        self.declared.push(prefix);
        Some(())
    }

    fn namespace(&self, prefix: &str) -> Option<Option<&str>> {
        let bound = self
            .bindings
            .get(prefix)
            .and_then(|namespaces| namespaces.last())
            .map(String::as_str);
        match prefix {
            "xml" => Some(Some(XML_NAMESPACE)),
            "xmlns" => None,
            "" => Some(bound.filter(|namespace| !namespace.is_empty())),
            _ => bound.map(Some),
        }
    }

    fn element(&mut self) -> Option<()> {
        let start = self.start.take()?;
        let declared_before = self.declared.len();
        let mut written = HashSet::new();
        let mut attributes = Vec::with_capacity(start.attributes.len());
        for (prefix, local, raw) in start.attributes {
            if !written.insert((prefix, local)) {
                return None;
            }
            let value = resolved(raw, true)?;
            match (prefix, local) {
                ("xmlns", _) => self.declare(local, &value)?,
                ("", "xmlns") => self.declare("", &value)?,
                _ => {}
            }
            attributes.push((prefix, local, value));
        }
        {
            let mut expanded = HashSet::new();
            for (prefix, local, _) in &attributes {
                if prefix.is_empty() || *prefix == "xmlns" {
                    continue;
                }
                if !expanded.insert((self.namespace(prefix)??, *local)) {
                    return None;
                }
            }
        }
        let namespace = self.namespace(start.prefix)?.map(str::to_owned);
        let attributes: Vec<(String, String)> = attributes
            .into_iter()
            .map(|(prefix, local, value)| {
                let name = if prefix.is_empty() {
                    local.to_owned()
                } else {
                    format!("{prefix}:{local}")
                };
                (name, value)
            })
            .collect();
        let bytes = start.local.len()
            + namespace.as_ref().map_or(0, String::len)
            + attributes
                .iter()
                .map(|(name, value)| name.len() + value.len())
                .sum::<usize>();
        self.append(
            Data::Element {
                name: start.local.to_owned(),
                namespace,
                attributes,
                contents: None,
            },
            bytes,
        )?;
        self.rooted = true;
        self.open.push(Open {
            node: self.tree.nodes.len() - 1,
            prefix: start.prefix,
            local: start.local,
            declared_before,
        });
        (self.open.len() <= self.limits.depth).then_some(())
    }

    fn close(&mut self) -> Option<()> {
        let open = self.open.pop()?;
        for prefix in self.declared.drain(open.declared_before..) {
            self.bindings.get_mut(prefix)?.pop();
        }
        Some(())
    }
}

fn is_xml_character(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

fn reference(name: &str) -> Option<char> {
    let number = |digits: &str, radix: u32| {
        if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
            return None;
        }
        char::from_u32(u32::from_str_radix(digits, radix).ok()?).filter(|&c| is_xml_character(c))
    };
    match name {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "apos" => Some('\''),
        "quot" => Some('"'),
        _ => match name.strip_prefix("#x") {
            Some(hexadecimal) => number(hexadecimal, 16),
            None => number(name.strip_prefix('#')?, 10),
        },
    }
}

fn resolved(raw: &str, attribute: bool) -> Option<String> {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        literal(&mut text, &rest[..at], attribute);
        let after = &rest[at + 1..];
        let end = after.find(';')?;
        text.push(reference(&after[..end])?);
        rest = &after[end + 1..];
    }
    literal(&mut text, rest, attribute);
    Some(text)
}

fn literal(text: &mut String, piece: &str, attribute: bool) {
    if attribute {
        text.extend(piece.chars().map(|character| match character {
            '\t' | '\n' => ' ',
            other => other,
        }));
    } else {
        text.push_str(piece);
    }
}
