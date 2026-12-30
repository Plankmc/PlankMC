//! Writable and written book contents.

use crate::codec::{Codec, Error, MapReader, MapWriter, Result, check_int, check_list_size};
use crate::components::text::Text;
use crate::ops::{JsonOps, Ops};
use crate::wire::{MAX_STRING, Reader, Wire, Writer};

/// A value with an optional chat-filtered variant (vanilla `Filterable`): `{raw, filtered?}` on
/// disk, also read from a bare value; on the wire the value then an optional filtered value.
#[derive(Debug, Clone, PartialEq)]
pub struct Filterable<T> {
    /// The unfiltered value.
    pub raw: T,
    /// The filtered value, when filtering changed it.
    pub filtered: Option<T>,
}

impl<T> Filterable<T> {
    /// A value without a filtered variant.
    pub const fn pass_through(raw: T) -> Self {
        Self {
            raw,
            filtered: None,
        }
    }

    fn values(&self) -> impl Iterator<Item = &T> {
        std::iter::once(&self.raw).chain(self.filtered.as_ref())
    }
}

impl<T: Codec> Codec for Filterable<T> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.req("raw", &self.raw)?;
        w.opt("filtered", &self.filtered)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let full = MapReader::new(ops, value).and_then(|r| {
            Ok(Self {
                raw: r.req("raw")?,
                filtered: r.opt("filtered")?,
            })
        });
        match full {
            Ok(full) => Ok(full),
            Err(_) => T::decode(ops, value).map(Self::pass_through),
        }
    }
}

fn check_chars(text: &str, max: usize) -> Result<()> {
    let len = text.encode_utf16().count();
    if len > max {
        return Err(Error::invalid(format!(
            "String \"{text}\" is too long: {len} > {max}"
        )));
    }
    Ok(())
}

fn write_string(value: &Filterable<String>, max: usize, w: &mut Writer<'_>) -> Result<()> {
    w.string(&value.raw, max)?;
    w.bool(value.filtered.is_some());
    if let Some(filtered) = &value.filtered {
        w.string(filtered, max)?;
    }
    Ok(())
}

fn read_string(max: usize, r: &mut Reader<'_>) -> Result<Filterable<String>> {
    let raw = r.string(max)?;
    let filtered = if r.bool()? {
        Some(r.string(max)?)
    } else {
        None
    };
    Ok(Filterable { raw, filtered })
}

// =============================================================================================
// Writable books
// =============================================================================================

/// Maximum characters of a writable book page.
pub const MAX_PAGE_CHARS: usize = 1024;
/// Maximum pages of a writable book.
pub const MAX_PAGES: usize = 100;

/// `writable_book_content`: the pages of a book and quill.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WritableBookContent {
    /// The pages (at most 100, each at most 1024 characters).
    pub pages: Vec<Filterable<String>>,
}

impl WritableBookContent {
    fn check(&self) -> Result<()> {
        check_list_size(self.pages.len(), 0, MAX_PAGES).map_err(|e| e.at("pages"))?;
        for page in &self.pages {
            for text in page.values() {
                check_chars(text, MAX_PAGE_CHARS).map_err(|e| e.at("pages"))?;
            }
        }
        Ok(())
    }
}

impl Codec for WritableBookContent {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.check()?;
        let mut w = MapWriter::new(ops);
        w.def("pages", &self.pages, &Vec::new())?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let book = Self {
            pages: r.def("pages", Vec::new())?,
        };
        book.check()?;
        Ok(book)
    }
}

impl Wire for WritableBookContent {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        check_list_size(self.pages.len(), 0, MAX_PAGES)?;
        w.length(self.pages.len())?;
        for page in &self.pages {
            write_string(page, MAX_PAGE_CHARS, w)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.length()?;
        if n > MAX_PAGES {
            return Err(Error::invalid(format!(
                "{n} elements exceed the limit of {MAX_PAGES}"
            )));
        }
        crate::caps::elements(n)?;
        let pages = (0..n)
            .map(|_| read_string(MAX_PAGE_CHARS, r))
            .collect::<Result<_>>()?;
        Ok(Self { pages })
    }
}

// =============================================================================================
// Written books
// =============================================================================================

/// Maximum characters of a written book title.
pub const MAX_TITLE_CHARS: usize = 32;
/// Maximum length of a page's JSON form (vanilla `flatRestrictedCodec(32767)`).
pub const MAX_PAGE_JSON: usize = 32767;

/// `written_book_content`: a signed book.
#[derive(Debug, Clone, PartialEq)]
pub struct WrittenBookContent {
    /// The title (at most 32 characters).
    pub title: Filterable<String>,
    /// The author.
    pub author: String,
    /// Copy generation (0 original .. 3 tattered).
    pub generation: i32,
    /// The pages.
    pub pages: Vec<Filterable<Text>>,
    /// Whether selectors and scores in the pages were resolved.
    pub resolved: bool,
}

impl WrittenBookContent {
    fn check(&self) -> Result<()> {
        for title in self.title.values() {
            check_chars(title, MAX_TITLE_CHARS).map_err(|e| e.at("title"))?;
        }
        check_int(self.generation, 0, 3).map_err(|e| e.at("generation"))
    }

    /// Vanilla's page size check: a page whose JSON form is longer than 32767 characters is
    /// refused when decoding. (Plank measures `serde_json`'s compact output, which escapes
    /// fewer characters than Gson; see the module notes.)
    fn check_page(page: &Text) -> Result<()> {
        let Ok(json) = page.encode(&JsonOps) else {
            return Ok(());
        };
        let len = serde_json::to_string(&json).map_or(0, |s| s.encode_utf16().count());
        if len > MAX_PAGE_JSON {
            return Err(Error::invalid(format!(
                "Component was too large: greater than max size {MAX_PAGE_JSON}"
            )));
        }
        Ok(())
    }
}

impl Codec for WrittenBookContent {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.check()?;
        let mut w = MapWriter::new(ops);
        w.req("title", &self.title)?;
        w.req("author", &self.author)?;
        w.def("generation", &self.generation, &0)?;
        w.def("pages", &self.pages, &Vec::new())?;
        w.def("resolved", &self.resolved, &false)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let pages: Vec<Filterable<Text>> = r.def("pages", Vec::new())?;
        for page in &pages {
            for text in page.values() {
                Self::check_page(text).map_err(|e| e.at("pages"))?;
            }
        }
        let book = Self {
            title: r.req("title")?,
            author: r.req("author")?,
            generation: r.def("generation", 0)?,
            pages,
            resolved: r.def("resolved", false)?,
        };
        book.check()?;
        Ok(book)
    }
}

impl Wire for WrittenBookContent {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        check_int(self.generation, 0, 3)?;
        write_string(&self.title, MAX_TITLE_CHARS, w)?;
        w.string(&self.author, MAX_STRING)?;
        w.var_int(self.generation);
        w.length(self.pages.len())?;
        for page in &self.pages {
            page.raw.write(w)?;
            w.bool(page.filtered.is_some());
            if let Some(filtered) = &page.filtered {
                filtered.write(w)?;
            }
        }
        w.bool(self.resolved);
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let title = read_string(MAX_TITLE_CHARS, r)?;
        let author = r.string(MAX_STRING)?;
        let generation = r.var_int()?;
        // The record constructor refuses other generations.
        check_int(generation, 0, 3).map_err(|e| e.at("generation"))?;
        let n = r.length()?;
        crate::caps::at_most(n, crate::caps::MAX_WRITTEN_PAGES, "written book pages")?;
        crate::caps::elements(n)?;
        let mut pages = Vec::with_capacity(n.min(r.remaining().len()).min(1024));
        for _ in 0..n {
            let raw = Text::read(r)?;
            let filtered = if r.bool()? {
                Some(Text::read(r)?)
            } else {
                None
            };
            pages.push(Filterable { raw, filtered });
        }
        Ok(Self {
            title,
            author,
            generation,
            pages,
            resolved: r.bool()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::deep::tests::round_trip;
    use serde_json::json;

    #[test]
    fn books_round_trip() {
        round_trip::<WritableBookContent>(&json!({}));
        round_trip::<WritableBookContent>(
            &json!({"pages": [{"raw": "a"}, {"raw": "b", "filtered": "c"}]}),
        );
        // A bare page is accepted and written in full form.
        let bare = WritableBookContent::decode(&JsonOps, &json!({"pages": ["a"]})).unwrap();
        assert_eq!(
            bare.encode(&JsonOps).ok(),
            Some(json!({"pages": [{"raw": "a"}]}))
        );
        assert!(
            WritableBookContent::decode(&JsonOps, &json!({"pages": ["x".repeat(1025)]})).is_err()
        );
        let written = round_trip::<WrittenBookContent>(&json!({
            "title": {"raw": "T"}, "author": "A", "generation": 2,
            "pages": [{"raw": {"text": "p", "bold": true}}, {"raw": "q"}], "resolved": true
        }));
        assert_eq!(written.pages.len(), 2);
        assert!(
            WrittenBookContent::decode(
                &JsonOps,
                &json!({"title": "T", "author": "A", "generation": 4})
            )
            .is_err()
        );
        assert!(
            WrittenBookContent::decode(&JsonOps, &json!({"title": "x".repeat(33), "author": "A"}))
                .is_err()
        );
    }
}
