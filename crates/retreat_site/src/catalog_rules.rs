//! The catalog's search, sort and tag filter (WEBSITE_SPEC.md section 4), pure. The catalog page and
//! `site.catalog.filter` read the same query string (`q`, `sort`, `tag`), so a form submit and a command
//! show the same page. Filtering happens here, in Rust, over the published games (a short list).

use crate::commands::CommandError;
use crate::game_rules::{ERROR_INVALID_CATALOG_FILTER, is_valid_tag};

/// Longest search text accepted.
pub const SEARCH_MAX_CHARS: usize = 64;

/// The catalog's sort orders. `Newest` is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogSort {
    /// Most recently registered first.
    #[default]
    Newest,
    /// By title, A to Z (case-insensitive).
    Title,
}

impl CatalogSort {
    pub const ALL: [CatalogSort; 2] = [CatalogSort::Newest, CatalogSort::Title];

    /// The value in the query string (`sort=`).
    pub fn as_str(self) -> &'static str {
        match self {
            CatalogSort::Newest => "newest",
            CatalogSort::Title => "title",
        }
    }

    /// The label of the sort control.
    pub fn label(self) -> &'static str {
        match self {
            CatalogSort::Newest => "Newest",
            CatalogSort::Title => "Title A-Z",
        }
    }

    pub fn parse(text: &str) -> Option<CatalogSort> {
        CatalogSort::ALL
            .into_iter()
            .find(|sort| sort.as_str() == text)
    }
}

/// What the catalog shows: an optional search text, a sort order and an optional tag.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CatalogFilter {
    /// Trimmed; empty means no search.
    pub search: String,
    pub sort: CatalogSort,
    pub tag: Option<String>,
}

impl CatalogFilter {
    /// The query string of this filter (no leading `?`), empty for the default filter. Parameters in the
    /// order `q`, `sort`, `tag`; defaults are left out.
    pub fn to_query_string(&self) -> String {
        let mut parts = Vec::new();
        if !self.search.is_empty() {
            parts.push(format!("q={}", percent_encode(&self.search)));
        }
        if self.sort != CatalogSort::default() {
            parts.push(format!("sort={}", self.sort.as_str()));
        }
        if let Some(tag) = &self.tag {
            parts.push(format!("tag={tag}"));
        }
        parts.join("&")
    }
}

fn invalid_filter(what: String) -> CommandError {
    CommandError {
        code: ERROR_INVALID_CATALOG_FILTER,
        message: format!(
            "{what}; a catalog filter is a query string like `q=arena&sort=title&tag=shooter` (sort: newest or title)"
        ),
    }
}

/// Parses a catalog query string (`q=...&sort=...&tag=...`, `+` or `%20` for spaces). Unknown parameters,
/// a repeated parameter, an unknown sort, a malformed tag or a search over `SEARCH_MAX_CHARS` are refused.
/// Empty values mean "not set".
pub fn parse_catalog_filter(query: &str) -> Result<CatalogFilter, CommandError> {
    let mut filter = CatalogFilter::default();
    let mut seen: Vec<String> = Vec::new();
    for pair in query
        .trim_start_matches('?')
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        let (name, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(raw_value)
            .ok_or_else(|| invalid_filter(format!("`{pair}` is not valid percent-encoding")))?;
        if seen.iter().any(|known| known == name) {
            return Err(invalid_filter(format!("`{name}` is given twice")));
        }
        seen.push(name.to_string());
        match name {
            "q" => {
                let search = value.trim().to_string();
                if search.chars().count() > SEARCH_MAX_CHARS {
                    return Err(invalid_filter(format!(
                        "the search text is longer than {SEARCH_MAX_CHARS} characters"
                    )));
                }
                filter.search = search;
            }
            "sort" if value.is_empty() => {}
            "sort" => {
                filter.sort = CatalogSort::parse(&value)
                    .ok_or_else(|| invalid_filter(format!("sort `{value}` is unknown")))?;
            }
            "tag" if value.is_empty() => {}
            "tag" => {
                if !is_valid_tag(&value) {
                    return Err(invalid_filter(format!("tag `{value}` is not a tag")));
                }
                filter.tag = Some(value);
            }
            other => {
                return Err(invalid_filter(format!(
                    "`{other}` is not a catalog parameter"
                )));
            }
        }
    }
    Ok(filter)
}

/// One published game as the catalog lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub slug: String,
    pub title: String,
    pub description: String,
    /// Sorted.
    pub tags: Vec<String>,
    /// The first screenshot (url, alt text), shown as the card's picture.
    pub thumbnail: Option<(String, String)>,
    /// Registration time (Unix seconds), for `Newest`.
    pub created_unix: i64,
}

/// The entries `filter` shows, in its order. Search is case-insensitive over title, description and tags.
/// Ties (same title, same time) are broken by slug so the order is always the same.
pub fn apply_catalog_filter(entries: &[CatalogEntry], filter: &CatalogFilter) -> Vec<CatalogEntry> {
    let search = filter.search.to_lowercase();
    let mut shown: Vec<CatalogEntry> = entries
        .iter()
        .filter(|entry| match &filter.tag {
            Some(tag) => entry.tags.contains(tag),
            None => true,
        })
        .filter(|entry| {
            search.is_empty()
                || entry.title.to_lowercase().contains(&search)
                || entry.description.to_lowercase().contains(&search)
                || entry.tags.iter().any(|tag| tag.contains(&search))
        })
        .cloned()
        .collect();
    match filter.sort {
        CatalogSort::Newest => shown.sort_by(|a, b| {
            b.created_unix
                .cmp(&a.created_unix)
                .then_with(|| a.slug.cmp(&b.slug))
        }),
        CatalogSort::Title => shown.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.slug.cmp(&b.slug))
        }),
    }
    shown
}

/// Every tag of the entries, sorted, once each: the catalog's tag list (derived, never kept by hand).
pub fn all_tags(entries: &[CatalogEntry]) -> Vec<String> {
    let mut tags: Vec<String> = entries
        .iter()
        .flat_map(|entry| entry.tags.clone())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// Decodes `application/x-www-form-urlencoded` text: `+` is a space, `%XX` a byte. `None` when a `%` is
/// not followed by two hex digits or the bytes are not UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => {
                let hex = text.get(index + 1..index + 3)?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                index += 2;
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

/// Encodes text for a query string value: letters, digits and `-_.~` stay, a space becomes `+`, every
/// other byte becomes `%XX`.
pub fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push('+'),
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slug: &str, title: &str, tags: &[&str], created_unix: i64) -> CatalogEntry {
        CatalogEntry {
            slug: slug.into(),
            title: title.into(),
            description: format!("About {title}."),
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            thumbnail: None,
            created_unix,
        }
    }

    fn entries() -> Vec<CatalogEntry> {
        vec![
            entry("arena", "Arena", &["shooter", "multiplayer"], 30),
            entry("crawler", "Dungeon Crawler", &["rpg"], 10),
            entry("bees", "bees", &["puzzle"], 20),
        ]
    }

    fn slugs(list: &[CatalogEntry]) -> Vec<&str> {
        list.iter().map(|entry| entry.slug.as_str()).collect()
    }

    #[test]
    fn default_is_newest_first_and_title_sort_ignores_case() {
        let newest = apply_catalog_filter(&entries(), &CatalogFilter::default());
        assert_eq!(slugs(&newest), ["arena", "bees", "crawler"]);
        let by_title = CatalogFilter {
            sort: CatalogSort::Title,
            ..CatalogFilter::default()
        };
        assert_eq!(
            slugs(&apply_catalog_filter(&entries(), &by_title)),
            ["arena", "bees", "crawler"]
        );
        let mut same_time = entries();
        for entry in &mut same_time {
            entry.created_unix = 0;
        }
        assert_eq!(
            slugs(&apply_catalog_filter(&same_time, &CatalogFilter::default())),
            ["arena", "bees", "crawler"],
            "ties break by slug"
        );
    }

    #[test]
    fn search_and_tag_narrow_the_list() {
        let search = parse_catalog_filter("q=DUNGEON").unwrap();
        assert_eq!(
            slugs(&apply_catalog_filter(&entries(), &search)),
            ["crawler"]
        );
        let by_tag_text = parse_catalog_filter("q=multi").unwrap();
        assert_eq!(
            slugs(&apply_catalog_filter(&entries(), &by_tag_text)),
            ["arena"]
        );
        let tag = parse_catalog_filter("tag=rpg").unwrap();
        assert_eq!(slugs(&apply_catalog_filter(&entries(), &tag)), ["crawler"]);
        let nothing = parse_catalog_filter("q=arena&tag=rpg").unwrap();
        assert!(apply_catalog_filter(&entries(), &nothing).is_empty());
        assert_eq!(
            all_tags(&entries()),
            ["multiplayer", "puzzle", "rpg", "shooter"]
        );
    }

    #[test]
    fn query_strings_parse_and_round_trip() {
        let filter = parse_catalog_filter("?q=dungeon+crawler%21&sort=title&tag=rpg").unwrap();
        assert_eq!(filter.search, "dungeon crawler!");
        assert_eq!(filter.sort, CatalogSort::Title);
        assert_eq!(filter.tag.as_deref(), Some("rpg"));
        assert_eq!(
            filter.to_query_string(),
            "q=dungeon+crawler%21&sort=title&tag=rpg"
        );
        assert_eq!(
            parse_catalog_filter(&filter.to_query_string()).unwrap(),
            filter
        );
        assert_eq!(parse_catalog_filter("").unwrap(), CatalogFilter::default());
        assert_eq!(
            parse_catalog_filter("q=&sort=&tag=").unwrap(),
            CatalogFilter::default()
        );
        assert_eq!(CatalogFilter::default().to_query_string(), "");
    }

    #[test]
    fn bad_filters_are_refused_with_what_to_do() {
        for bad in [
            "sort=price",
            "tag=Bad Tag",
            "colour=red",
            "q=a&q=b",
            "q=%zz",
            &format!("q={}", "a".repeat(65)),
        ] {
            let error = parse_catalog_filter(bad).unwrap_err();
            assert_eq!(error.code, ERROR_INVALID_CATALOG_FILTER, "{bad}");
            assert!(error.message.contains("q=arena"), "{}", error.message);
        }
    }
}
