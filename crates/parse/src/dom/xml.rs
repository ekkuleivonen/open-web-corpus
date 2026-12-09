use ::xml::reader::{EventReader, ParserConfig, XmlEvent};
use ::xml::{Encoding, name::OwnedName};
use xmlparser::{ElementEnd, Token, Tokenizer};

use super::Dom;
use super::rows::rows;
use super::tree::{DOCUMENT, Data, Tree};
use crate::{Characters, Limits};

const XML_WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];

pub fn xml(characters: &Characters, limits: &Limits) -> Option<Dom> {
    if characters.replaced {
        return None;
    }
    let text = characters.text.as_str();
    let mut tokens = Tokenizer::from(text);
    declares_no_entity(&mut tokens)?;
    let config = ParserConfig::new()
        .ignore_comments(false)
        .whitespace_to_characters(true)
        .cdata_to_characters(false)
        .coalesce_characters(true)
        .allow_multiple_root_elements(false)
        .override_encoding(Some(Encoding::Utf8))
        .ignore_invalid_encoding_declarations(true);
    let mut reader = EventReader::new_with_config(text.as_bytes(), config);
    let mut tree = Tree::new();
    let mut open = vec![DOCUMENT];
    let mut held_bytes = 0;
    loop {
        let parent = *open.last()?;
        let node = match reader.next().ok()? {
            XmlEvent::EndDocument => break,
            XmlEvent::StartDocument { .. } => continue,
            XmlEvent::EndElement { .. } => {
                open.pop();
                continue;
            }
            XmlEvent::Characters(text) | XmlEvent::Whitespace(text) => {
                held_bytes += text.len();
                let last = tree.nodes[parent].last_child;
                match tree.text_mut(last) {
                    Some(existing) => {
                        existing.push_str(&text);
                        last?
                    }
                    None => append(&mut tree, parent, Data::Text(text)),
                }
            }
            XmlEvent::Doctype { .. } => {
                let name = reader.doctype_ids()?.name().to_owned();
                append(&mut tree, parent, Data::Doctype(name))
            }
            XmlEvent::CData(text) => {
                held_bytes += text.len();
                append(&mut tree, parent, Data::Cdata(text))
            }
            XmlEvent::Comment(text) => {
                held_bytes += text.len();
                append(&mut tree, parent, Data::Comment(text))
            }
            XmlEvent::ProcessingInstruction { name, data } => {
                let data = data
                    .as_deref()
                    .unwrap_or_default()
                    .trim_start_matches(XML_WHITESPACE)
                    .to_owned();
                held_bytes += data.len();
                append(
                    &mut tree,
                    parent,
                    Data::ProcessingInstruction { target: name, data },
                )
            }
            XmlEvent::StartElement {
                name,
                attributes,
                namespace,
            } => {
                let mut written: Vec<(String, String)> = attributes
                    .iter()
                    .map(|attribute| (prefixed(&attribute.name), attribute.value.clone()))
                    .collect();
                for prefix in declared_prefixes(&mut tokens, open.len() == 1)? {
                    let value = namespace.get(prefix.as_str())?.to_owned();
                    let name = if prefix.is_empty() {
                        "xmlns".to_owned()
                    } else {
                        format!("xmlns:{prefix}")
                    };
                    written.push((name, value));
                }
                held_bytes += written
                    .iter()
                    .map(|(name, value)| name.len() + value.len())
                    .sum::<usize>();
                let element = append(
                    &mut tree,
                    parent,
                    Data::Element {
                        name: name.local_name,
                        namespace: name.namespace.filter(|namespace| !namespace.is_empty()),
                        attributes: written,
                        contents: None,
                    },
                );
                open.push(element);
                if open.len() - 1 > limits.depth {
                    return None;
                }
                element
            }
        };
        if node >= limits.rows || held_bytes > limits.text_bytes {
            return None;
        }
    }
    rows(&tree, limits)
}

fn append(tree: &mut Tree, parent: usize, data: Data) -> usize {
    let node = tree.create(data);
    tree.append(parent, node);
    node
}

fn prefixed(name: &OwnedName) -> String {
    match &name.prefix {
        Some(prefix) => format!("{prefix}:{}", name.local_name),
        None => name.local_name.clone(),
    }
}

fn declares_no_entity(tokens: &mut Tokenizer) -> Option<()> {
    loop {
        match tokens.next()?.ok()? {
            Token::EntityDeclaration { .. } => return None,
            Token::ElementStart { .. } => return Some(()),
            _ => {}
        }
    }
}

fn declared_prefixes(tokens: &mut Tokenizer, mut started: bool) -> Option<Vec<String>> {
    let mut prefixes = Vec::new();
    loop {
        match tokens.next()?.ok()? {
            Token::ElementStart { .. } if !started => started = true,
            Token::ElementStart { .. } => return None,
            Token::Attribute { prefix, local, .. } if started => {
                if prefix.as_str() == "xmlns" {
                    prefixes.push(local.to_string());
                } else if prefix.is_empty() && local.as_str() == "xmlns" {
                    prefixes.push(String::new());
                }
            }
            Token::ElementEnd {
                end: ElementEnd::Open | ElementEnd::Empty,
                ..
            } if started => return Some(prefixes),
            _ => {}
        }
    }
}
