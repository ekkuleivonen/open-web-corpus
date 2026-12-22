use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use xmlparser::{ElementEnd, ExternalId, StrSpan, Token, Tokenizer};

use super::Dom;
use super::rows::rows;
use super::tree::{DOCUMENT, Data, Tree};
use crate::{Characters, ParseError, ParseLimits};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

#[cfg(test)]
pub(crate) fn xml(characters: &Characters) -> Option<Dom> {
    xml_with_limits(characters, &ParseLimits::UNLIMITED, None)
        .expect("parse without stop flag cannot be stopped")
        .ok()
}

pub(crate) fn xml_with_limits(
    characters: &Characters,
    limits: &ParseLimits,
    stop: Option<&AtomicBool>,
) -> Option<Result<Dom, ParseError>> {
    if characters.replaced {
        return Some(Err(ParseError::Malformed));
    }
    let text = match characters.text.contains('\r') {
        true => Cow::Owned(characters.text.replace("\r\n", "\n").replace('\r', "\n")),
        false => Cow::Borrowed(characters.text.as_str()),
    };
    let mut reader = Reader {
        text: text.as_ref(),
        tree: Tree::new(),
        open: Vec::new(),
        start: None,
        bindings: HashMap::new(),
        declared: Vec::new(),
        rooted: false,
        subset_from: None,
        limits: *limits,
        total_attributes: 0,
        dom_bytes: 0,
    };
    for (step, token) in Tokenizer::from(text.as_ref()).enumerate() {
        if step & 1023 == 0 && stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        let token = match token {
            Ok(token) => token,
            Err(_) => return Some(Err(ParseError::Malformed)),
        };
        if let Err(error) = reader.read(token) {
            return Some(Err(error));
        }
    }
    if !reader.rooted || !reader.open.is_empty() {
        return Some(Err(ParseError::Malformed));
    }
    Some(Ok(rows(reader.tree, characters.character_set)))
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
    text: &'a str,
    tree: Tree,
    open: Vec<Open<'a>>,
    start: Option<Start<'a>>,
    bindings: HashMap<&'a str, Vec<String>>,
    declared: Vec<&'a str>,
    rooted: bool,
    subset_from: Option<usize>,
    limits: ParseLimits,
    total_attributes: usize,
    dom_bytes: usize,
}

fn starts_with_a_colon(span: StrSpan) -> bool {
    span.as_str()
        .trim_start_matches(['<', '/'])
        .starts_with(':')
}

fn is_xml_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r')
}

fn is_a_legal_instruction(target: StrSpan, span: StrSpan) -> bool {
    let after_target = &span.as_str()[2 + target.as_str().len()..];
    !target.as_str().contains(':')
        && !target.as_str().eq_ignore_ascii_case("xml")
        && (after_target.starts_with("?>") || after_target.starts_with(is_xml_whitespace))
}

fn is_a_version_number(version: &str) -> bool {
    version.strip_prefix("1.").is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn is_an_encoding_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

fn is_a_public_identifier(identifier: &str) -> bool {
    identifier.chars().all(|character| {
        character.is_ascii_alphanumeric()
            || matches!(character, ' ' | '\r' | '\n')
            || "-'()+,./:=?;!*#@$_%".contains(character)
    })
}

fn is_a_legal_external_identifier(identifier: Option<ExternalId>) -> bool {
    let is_a_system_literal = |literal: StrSpan| literal.as_str().chars().all(is_xml_character);
    match identifier {
        None => true,
        Some(ExternalId::System(system)) => is_a_system_literal(system),
        Some(ExternalId::Public(public, system)) => {
            is_a_public_identifier(public.as_str()) && is_a_system_literal(system)
        }
    }
}

impl<'a> Reader<'a> {
    fn read(&mut self, token: Token<'a>) -> Result<(), ParseError> {
        if let Some(subset_from) = self.subset_from.take() {
            let Token::DtdEnd { span } = token else {
                return Err(ParseError::Malformed);
            };
            return self.text[subset_from..span.start()]
                .trim_matches(is_xml_whitespace)
                .is_empty()
                .then_some(())
                .ok_or(ParseError::Malformed);
        }
        match token {
            Token::Declaration {
                version, encoding, ..
            } => (is_a_version_number(version.as_str())
                && encoding.is_none_or(|encoding| is_an_encoding_name(encoding.as_str())))
            .then_some(())
            .ok_or(ParseError::Malformed),
            Token::DtdStart {
                name,
                external_id,
                span,
            } => {
                self.subset_from = Some(span.end());
                self.doctype(name, external_id)
            }
            Token::EmptyDtd {
                name, external_id, ..
            } => self.doctype(name, external_id),
            Token::EntityDeclaration { .. } | Token::DtdEnd { .. } => Err(ParseError::Malformed),
            Token::ProcessingInstruction {
                target,
                content,
                span,
            } => {
                if !is_a_legal_instruction(target, span) {
                    return Err(ParseError::Malformed);
                }
                let data = content.map_or("", |content| content.as_str());
                self.charge_bytes(target.as_str().len().saturating_add(data.len()))?;
                self.append(Data::ProcessingInstruction {
                    target: target.as_str().to_owned(),
                    data: data.to_owned(),
                })
            }
            Token::Comment { text, .. } => {
                self.charge_bytes(text.as_str().len())?;
                self.append(Data::Comment(text.as_str().to_owned()))
            }
            Token::Cdata { text, .. } => {
                self.charge_bytes(text.as_str().len())?;
                self.append(Data::Cdata(text.as_str().to_owned()))
            }
            Token::Text { text } => self.text(text.as_str()),
            Token::ElementStart {
                prefix,
                local,
                span,
            } => {
                if self.rooted && self.open.is_empty() || starts_with_a_colon(span) {
                    return Err(ParseError::Malformed);
                }
                self.start = Some(Start {
                    prefix: prefix.as_str(),
                    local: local.as_str(),
                    attributes: Vec::new(),
                });
                Ok(())
            }
            Token::Attribute {
                prefix,
                local,
                value,
                span,
            } => {
                if starts_with_a_colon(span) {
                    return Err(ParseError::Malformed);
                }
                if !references_are_legal(value.as_str()) {
                    return Err(ParseError::Malformed);
                }
                let start = self.start.as_mut().ok_or(ParseError::Malformed)?;
                if start.attributes.len() >= self.limits.element_attributes
                    || self.total_attributes.saturating_add(start.attributes.len())
                        >= self.limits.total_attributes
                {
                    return Err(ParseError::LimitExceeded);
                }
                start
                    .attributes
                    .push((prefix.as_str(), local.as_str(), value.as_str()));
                Ok(())
            }
            Token::ElementEnd { end, span } => match end {
                ElementEnd::Open => self.element(),
                ElementEnd::Empty => {
                    self.element()?;
                    self.close()
                }
                ElementEnd::Close(prefix, local) => {
                    let top = self.open.last().ok_or(ParseError::Malformed)?;
                    if starts_with_a_colon(span)
                        || top.prefix != prefix.as_str()
                        || top.local != local.as_str()
                    {
                        return Err(ParseError::Malformed);
                    }
                    self.close()
                }
            },
        }
    }

    fn parent(&self) -> usize {
        self.open.last().map_or(DOCUMENT, |open| open.node)
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<(), ParseError> {
        let next = self.dom_bytes.saturating_add(bytes);
        if next > self.limits.dom_bytes {
            return Err(ParseError::LimitExceeded);
        }
        self.dom_bytes = next;
        Ok(())
    }

    fn append(&mut self, data: Data) -> Result<(), ParseError> {
        if self.tree.nodes.len() >= self.limits.dom_nodes
            || self.open.len() >= self.limits.dom_depth
        {
            return Err(ParseError::LimitExceeded);
        }
        let node = self.tree.create(data);
        let parent = self.parent();
        self.tree.append(parent, node);
        Ok(())
    }

    fn doctype(
        &mut self,
        name: StrSpan,
        external_id: Option<ExternalId>,
    ) -> Result<(), ParseError> {
        if !is_a_legal_external_identifier(external_id) {
            return Err(ParseError::Malformed);
        }
        self.charge_bytes(name.as_str().len())?;
        self.append(Data::Doctype(name.as_str().to_owned()))
    }

    fn text(&mut self, raw: &str) -> Result<(), ParseError> {
        if self.open.is_empty() {
            return raw
                .trim_matches(is_xml_whitespace)
                .is_empty()
                .then_some(())
                .ok_or(ParseError::Malformed);
        }
        if !references_are_legal(raw) {
            return Err(ParseError::Malformed);
        }
        let parent = self.parent();
        let last = self.tree.nodes[parent].last_child;
        if let Some(existing) = self.tree.text_mut(last) {
            let before = existing.len();
            resolve(raw, false, existing);
            let added = existing.len() - before;
            return self.charge_bytes(added);
        }
        let mut text = String::new();
        resolve(raw, false, &mut text);
        self.charge_bytes(text.len())?;
        self.append(Data::Text(text))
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

    fn element(&mut self) -> Result<(), ParseError> {
        let start = self.start.take().ok_or(ParseError::Malformed)?;
        let declared_before = self.declared.len();
        let mut written = HashSet::new();
        let mut attributes = Vec::with_capacity(start.attributes.len());
        for (prefix, local, raw) in start.attributes {
            if !written.insert((prefix, local)) {
                return Err(ParseError::Malformed);
            }
            let mut value = String::new();
            resolve(raw, true, &mut value);
            match (prefix, local) {
                ("xmlns", _) => self.declare(local, &value).ok_or(ParseError::Malformed)?,
                ("", "xmlns") => self.declare("", &value).ok_or(ParseError::Malformed)?,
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
                let ns = self
                    .namespace(prefix)
                    .flatten()
                    .ok_or(ParseError::Malformed)?;
                if !expanded.insert((ns, *local)) {
                    return Err(ParseError::Malformed);
                }
            }
        }
        let namespace = self
            .namespace(start.prefix)
            .ok_or(ParseError::Malformed)?
            .map(str::to_owned);
        self.charge_bytes(
            start
                .local
                .len()
                .saturating_add(namespace.as_deref().map_or(0, str::len)),
        )?;
        let mut built = Vec::with_capacity(attributes.len());
        for (prefix, local, value) in attributes {
            let name = if prefix.is_empty() {
                local.to_owned()
            } else {
                format!("{prefix}:{local}")
            };
            self.charge_bytes(name.len().saturating_add(value.len()))?;
            built.push((name, value));
        }
        self.total_attributes += built.len();
        self.append(Data::Element {
            name: start.local.to_owned(),
            namespace,
            attributes: built,
            contents: None,
        })?;
        self.rooted = true;
        self.open.push(Open {
            node: self.tree.nodes.len() - 1,
            prefix: start.prefix,
            local: start.local,
            declared_before,
        });
        Ok(())
    }

    fn close(&mut self) -> Result<(), ParseError> {
        let open = self.open.pop().ok_or(ParseError::Malformed)?;
        for prefix in self.declared.drain(open.declared_before..) {
            self.bindings
                .get_mut(prefix)
                .ok_or(ParseError::Malformed)?
                .pop();
        }
        Ok(())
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

fn references(raw: &str) -> impl Iterator<Item = (&str, Option<Option<char>>)> {
    let mut rest = Some(raw);
    std::iter::from_fn(move || {
        let current = rest?;
        let Some(at) = current.find('&') else {
            rest = None;
            return Some((current, None));
        };
        let after = &current[at + 1..];
        let Some(end) = after.find(';') else {
            rest = None;
            return Some((&current[..at], Some(None)));
        };
        rest = Some(&after[end + 1..]);
        Some((&current[..at], Some(reference(&after[..end]))))
    })
}

fn references_are_legal(raw: &str) -> bool {
    references(raw).all(|(_, referenced)| referenced.is_none_or(|character| character.is_some()))
}

fn resolve(raw: &str, attribute: bool, text: &mut String) {
    for (literal, referenced) in references(raw) {
        if attribute {
            text.extend(literal.chars().map(|character| match character {
                '\t' | '\n' => ' ',
                other => other,
            }));
        } else {
            text.push_str(literal);
        }
        text.extend(referenced.flatten());
    }
}
