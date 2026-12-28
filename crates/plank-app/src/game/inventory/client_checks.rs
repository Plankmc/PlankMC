//! The checks of a client's stack that need the command parsers
//! ([`plank_items::strict::ClientChecks`]).

use plank_brigadier::StringReader;
use plank_items::ComponentType;
use plank_items::codec::{Codec, Error, Result};
use plank_items::components::ComponentValue;
use plank_items::ops::NbtOps;
use plank_items::registry::{HolderSet, Items};
use plank_items::strict::ClientChecks;
use plank_nbt::Tag;

use crate::game::commands::arguments::coordinates::parse_block_pos;
use crate::game::commands::arguments::item::{ItemSubPredicate, is_int_range, item_sub_predicate};
use crate::game::commands::arguments::nbt_path::NbtPath;
use crate::game::commands::arguments::selector::EntitySelectorParser;

/// The checks of the official server, with the parsers of the commands.
#[derive(Debug)]
pub(in crate::game) struct OfficialChecks;

/// `CompilableString`: `parse` must succeed and use the whole text.
fn compiles<T, E>(text: &str, parse: impl FnOnce(&mut StringReader) -> Result<T, E>) -> bool {
    let mut reader = StringReader::new(text);
    parse(&mut reader).is_ok() && !reader.can_read()
}

impl ClientChecks for OfficialChecks {
    fn selector(&self, text: &str) -> bool {
        compiles(text, |reader| {
            EntitySelectorParser::new(reader, true).parse()
        })
    }

    fn nbt_path(&self, text: &str) -> bool {
        compiles(text, NbtPath::parse)
    }

    fn block_pos(&self, text: &str) -> bool {
        compiles(text, parse_block_pos)
    }

    fn link(&self, text: &str) -> bool {
        is_web_link(text)
    }

    fn item_predicate(&self, predicate: &Tag) -> Result<()> {
        let Tag::Compound(predicate) = predicate else {
            return Err(Error::invalid("not an item predicate"));
        };
        if let Some(items) = predicate.get("items") {
            HolderSet::<Items>::decode(&NbtOps, items)?;
        }
        if predicate
            .get("count")
            .is_some_and(|count| !is_int_range(count))
        {
            return Err(Error::invalid("count: not a range"));
        }
        // `DataComponentExactPredicate.CODEC`: values by component type, no removals.
        match predicate.get("components") {
            None => {}
            Some(Tag::Compound(components)) => {
                for (name, value) in components.iter() {
                    let ty = ComponentType::from_name_in_version(name)
                        .filter(|ty| !ty.is_transient())
                        .ok_or_else(|| Error::invalid(format!("unknown component {name}")))?;
                    ComponentValue::decode(ty, &NbtOps, value)?;
                }
            }
            Some(_) => return Err(Error::invalid("components: not a map")),
        }
        match predicate.get("predicates") {
            None => {}
            Some(Tag::Compound(predicates)) => {
                for (name, value) in predicates.iter() {
                    match item_sub_predicate(name, value) {
                        ItemSubPredicate::Readable => {}
                        ItemSubPredicate::Unreadable => {
                            return Err(Error::invalid(format!("bad predicate {name}")));
                        }
                        ItemSubPredicate::NotModelled => {
                            return Err(Error::unsupported(format!("predicate {name}")));
                        }
                    }
                }
            }
            Some(_) => return Err(Error::invalid("predicates: not a map")),
        }
        Ok(())
    }
}

/// `Util.parseAndValidateUntrustedUri`: a text `java.net.URI` reads, with the scheme `http` or
/// `https`. Where that class falls back to rarer forms this is the stricter of the two.
fn is_web_link(text: &str) -> bool {
    /// Letters, digits and marks, escapes (`%` with two hex digits) and other printable
    /// characters, plus `more`.
    fn only(text: &str, more: &str) -> bool {
        let mut rest = text.chars();
        while let Some(c) = rest.next() {
            let fine = match c {
                '%' => {
                    rest.next().is_some_and(|c| c.is_ascii_hexdigit())
                        && rest.next().is_some_and(|c| c.is_ascii_hexdigit())
                }
                c if c.is_ascii() => {
                    c.is_ascii_alphanumeric() || "-_.!~*'()".contains(c) || more.contains(c)
                }
                c => !c.is_control() && !c.is_whitespace(),
            };
            if !fine {
                return false;
            }
        }
        true
    }
    const QUERY: &str = ";/?:@&=+$,[]";
    let Some((scheme, rest)) = text.split_once(':') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    if !only(fragment, QUERY) || rest.is_empty() {
        return false;
    }
    if !rest.starts_with('/') {
        // An opaque URI (`http:text`).
        return only(rest, QUERY);
    }
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = match rest.strip_prefix("//") {
        Some(rest) => {
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            if authority.is_empty() && path.is_empty() || !only(authority, "$,;:@&=+") {
                return false;
            }
            path
        }
        None => rest,
    };
    only(path, ":@&=+$,;/") && only(query, QUERY)
}
