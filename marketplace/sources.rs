use super::{agent, search_commons, Continuation, Credit, Entry, Page, AGENT, MAX_FILE};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{fmt::Write as _, io::Read};

const SKETCHFAB_API: &str = "https://api.sketchfab.com/v3/search";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Source {
    #[default]
    Commons,
    Sketchfab,
    Website(usize),
}

const WEBSITES: &[(&str, &str, &str)] = &[
    (
        "MakerWorld · Bambu Lab",
        "https://makerworld.com/en/3d-models",
        "https://makerworld.com/en/search/models?keyword={}",
    ),
    (
        "Printables · Prusa",
        "https://www.printables.com/model",
        "https://www.printables.com/search/models?q={}",
    ),
    (
        "Thingiverse",
        "https://www.thingiverse.com/",
        "https://www.thingiverse.com/search?q={}&type=things",
    ),
    (
        "Thangs",
        "https://thangs.com/",
        "https://thangs.com/search/{}?scope=thangs",
    ),
    (
        "Cults3D",
        "https://cults3d.com/en",
        "https://cults3d.com/en/search?q={}",
    ),
    (
        "MyMiniFactory",
        "https://www.myminifactory.com/",
        "https://www.myminifactory.com/search/?query={}",
    ),
    (
        "Yeggi",
        "https://www.yeggi.com/",
        "https://www.yeggi.com/q/{}/",
    ),
    (
        "CGTrader",
        "https://www.cgtrader.com/3d-print-models",
        "https://www.cgtrader.com/3d-print-models/{}",
    ),
    (
        "Pinshape",
        "https://pinshape.com/items",
        "https://pinshape.com/items?search={}",
    ),
];

impl Source {
    pub(super) fn is_website(self) -> bool {
        matches!(self, Self::Website(_))
    }

    pub(super) fn websites() -> impl Iterator<Item = Self> {
        (0..WEBSITES.len()).map(Self::Website)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Commons => "Wikimedia Commons",
            Self::Sketchfab => "Sketchfab",
            Self::Website(index) => WEBSITES[index].0,
        }
    }

    pub(super) fn web_search(self, query: &str) -> Option<String> {
        let Self::Website(index) = self else {
            return None;
        };
        let (_, home, search) = WEBSITES[index];
        Some(if query.is_empty() {
            home.into()
        } else {
            search.replace("{}", &url_component(query))
        })
    }

    pub(super) fn sorts(self) -> &'static [Choice] {
        match self {
            Self::Commons => {
                const {
                    &[
                        Choice::new("relevance", "По соответствию"),
                        Choice::new("create_timestamp_desc", "Сначала новые"),
                        Choice::new("create_timestamp_asc", "Сначала старые"),
                        Choice::new("incoming_links_desc", "По числу входящих ссылок"),
                        Choice::new("title_natural_asc", "По названию"),
                    ]
                }
            }
            Self::Sketchfab => {
                const {
                    &[
                        Choice::new("", "По соответствию"),
                        Choice::new("-likeCount", "По лайкам"),
                        Choice::new("-viewCount", "По просмотрам"),
                        Choice::new("-publishedAt", "Сначала новые"),
                    ]
                }
            }
            Self::Website(_) => &[],
        }
    }

    pub(super) fn categories(self) -> &'static [Choice] {
        match self {
            Self::Commons => {
                const {
                    &[
                        Choice::new("architecture", "Архитектура"),
                        Choice::new("sculpture", "Скульптуры"),
                        Choice::new("animal", "Животные"),
                        Choice::new("vehicle", "Транспорт"),
                        Choice::new("engineering", "Инженерия"),
                        Choice::new("fossil", "Ископаемые"),
                        Choice::new("plant", "Растения"),
                    ]
                }
            }
            Self::Sketchfab => {
                const {
                    &[
                        Choice::new("animals-pets", "Животные"),
                        Choice::new("architecture", "Архитектура"),
                        Choice::new("art-abstract", "Искусство"),
                        Choice::new("cars-vehicles", "Транспорт"),
                        Choice::new("characters-creatures", "Персонажи"),
                        Choice::new("cultural-heritage-history", "История"),
                        Choice::new("electronics-gadgets", "Электроника"),
                        Choice::new("fashion-style", "Мода"),
                        Choice::new("food-drink", "Еда и напитки"),
                        Choice::new("furniture-home", "Дом и мебель"),
                        Choice::new("nature-plants", "Природа и растения"),
                        Choice::new("people", "Люди"),
                        Choice::new("places-travel", "Места"),
                        Choice::new("science-technology", "Наука и техника"),
                        Choice::new("sports-fitness", "Спорт"),
                    ]
                }
            }
            Self::Website(_) => &[],
        }
    }
}

fn url_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Choice {
    pub key: &'static str,
    pub label: &'static str,
}

impl Choice {
    pub(super) const fn new(key: &'static str, label: &'static str) -> Self {
        Self { key, label }
    }
}

pub(super) const LICENSES: &[Choice] = &[
    Choice::new("public", "CC0 / общественное достояние"),
    Choice::new("by", "CC BY"),
    Choice::new("by-sa", "CC BY-SA"),
    Choice::new("by-nc", "CC BY-NC"),
    Choice::new("by-nd", "CC BY-ND"),
    Choice::new("by-nc-sa", "CC BY-NC-SA"),
    Choice::new("by-nc-nd", "CC BY-NC-ND"),
];

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(super) struct Filters {
    pub category: Choice,
    pub license: Choice,
    pub exact: bool,
    pub thumbnail: bool,
    pub downloadable: bool,
    pub limit: u64,
    pub max_faces: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Search {
    pub source: Source,
    pub text: String,
    pub sort: Choice,
    pub filters: Filters,
}

impl Search {
    pub(super) fn keywords(&self) -> String {
        if self.filters.exact && !self.text.is_empty() {
            format!("intitle:\"{}\"", self.text.replace(['"', '\\'], " "))
        } else {
            self.text.clone()
        }
    }

    pub(super) fn commons_terms(&self) -> String {
        let mut terms = format!(
            "{} {} filetype:3d",
            self.keywords(),
            self.filters.category.key
        );
        let requested = self.filters.limit * 1024 * 1024;
        let limit = if self.filters.downloadable && requested == 0 {
            MAX_FILE
        } else {
            requested
        };
        if limit > 0 {
            let _ = write!(terms, " filesize:<{}", limit / 1024);
        }
        terms
    }

    pub(super) fn page(&self, next: Option<Continuation>) -> Result<Page> {
        let mut page = match self.source {
            Source::Commons => search_commons(self, next)?,
            Source::Sketchfab => self.sketchfab(next)?,
            Source::Website(_) => unreachable!("browser sources do not have an in-app feed"),
        };
        page.entries.retain(|entry| {
            (!self.filters.thumbnail || entry.thumbnail.is_some())
                && (!self.filters.downloadable || entry.downloadable)
                && (self.filters.limit == 0 || entry.bytes <= self.filters.limit * 1024 * 1024)
                && (self.filters.max_faces == 0
                    || entry
                        .faces
                        .is_some_and(|faces| faces <= self.filters.max_faces))
                && (self.filters.license.key.is_empty()
                    || self.filters.license.key == license_group(&entry.credit.license))
        });
        Ok(page)
    }

    fn sketchfab(&self, next: Option<Continuation>) -> Result<Page> {
        let agent = agent(18);
        let mut request = agent
            .get(SKETCHFAB_API)
            .header("User-Agent", AGENT)
            .query_pairs([("type", "models"), ("count", "24")]);
        // Sketchfab matches arbitrary text. Exact matching is done against the title.
        if !self.text.is_empty() {
            request = request.query("q", &self.text);
        }
        if !self.sort.key.is_empty() {
            request = request.query("sort_by", self.sort.key);
        }
        if !self.filters.category.key.is_empty() {
            request = request.query("categories", self.filters.category.key);
        }
        if self.filters.downloadable {
            request = request.query("downloadable", "true");
        }
        if let Some(Continuation::Sketchfab(cursor)) = next {
            request = request.query("cursor", cursor);
        }
        let mut response = request
            .call()
            .context("Не удалось получить выдачу Sketchfab")?;
        let value = serde_json::from_reader(response.body_mut().as_reader().take(2 * 1024 * 1024))
            .context("Sketchfab вернул некорректный ответ")?;
        let mut page = parse_sketchfab(&value)?;
        if self.filters.exact && !self.text.is_empty() {
            let phrase = self.text.to_lowercase();
            page.entries
                .retain(|entry| entry.name.to_lowercase().contains(&phrase));
        }
        Ok(page)
    }
}

fn license_group(label: &str) -> &str {
    let label = label.trim().to_ascii_lowercase();
    if ["cc0", "cc zero", "public domain", "pd"]
        .iter()
        .any(|s| label.starts_with(s))
    {
        "public"
    } else if label.starts_with("cc by-nc-nd") || label.contains("noncommercial-noderivatives") {
        "by-nc-nd"
    } else if label.starts_with("cc by-nc-sa") || label.contains("noncommercial-sharealike") {
        "by-nc-sa"
    } else if label.starts_with("cc by-nc") || label.contains("noncommercial") {
        "by-nc"
    } else if label.starts_with("cc by-nd") || label.contains("noderivatives") {
        "by-nd"
    } else if label.starts_with("cc by-sa") || label.contains("sharealike") {
        "by-sa"
    } else if label.starts_with("cc by") || label.starts_with("cc attribution") {
        "by"
    } else {
        ""
    }
}

fn parse_sketchfab(value: &Value) -> Result<Page> {
    let rows = value["results"]
        .as_array()
        .context("Sketchfab не вернул список моделей")?;
    let entries = rows
        .iter()
        .filter_map(|row| {
            let uid = row["uid"].as_str()?;
            if uid.len() != 32
                || !uid.bytes().all(|b| b.is_ascii_hexdigit())
                || row["isAgeRestricted"].as_bool().unwrap_or(false)
            {
                return None;
            }
            let display = |value: &Value| {
                value
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect::<String>()
            };
            let thumbnail = row["thumbnails"]["images"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|image| Some((image["width"].as_u64()?, image["url"].as_str()?)))
                .filter(|(width, url)| {
                    *width <= 1024 && url.starts_with("https://media.sketchfab.com/models/")
                })
                .min_by_key(|(width, _)| width.abs_diff(256))
                .map(|(_, url)| url.to_owned());
            Some(Entry {
                id: u64::from_str_radix(&uid[..16], 16).ok()?,
                name: display(&row["name"]),
                file: String::new(),
                thumbnail,
                bytes: 0,
                revision: uid.into(),
                credit: Credit {
                    source: format!("https://sketchfab.com/models/{uid}"),
                    author: display(&row["user"]["displayName"]),
                    license: display(&row["license"]["label"]),
                },
                faces: row["faceCount"].as_u64(),
                downloadable: row["isDownloadable"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    let next = value["next"]
        .as_str()
        .and_then(|url| url.strip_prefix("https://api.sketchfab.com/v3/search?"))
        .and_then(|query| query.split('&').find_map(|p| p.strip_prefix("cursor=")))
        .and_then(decode_cursor)
        .map(Continuation::Sketchfab);
    Ok(Page { entries, next })
}

fn decode_cursor(encoded: &str) -> Option<String> {
    if encoded.is_empty() || encoded.len() > 512 {
        return None;
    }
    let mut cursor = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)? as u8;
            let lo = char::from(bytes.next()?).to_digit(16)? as u8;
            cursor.push(hi * 16 + lo);
        } else {
            cursor.push(byte);
        }
    }
    String::from_utf8(cursor).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_links_encode_query_as_data() {
        let makerworld = Source::websites().next().unwrap();
        let url = makerworld.web_search("ваза & q=/").unwrap();
        assert!(url.ends_with("%D0%B2%D0%B0%D0%B7%D0%B0%20%26%20q%3D%2F"));
        assert_eq!(Source::Sketchfab.web_search("ваза"), None);
    }

    #[test]
    fn sketchfab_continuation_cannot_change_host_and_keeps_encoded_cursor() {
        let response = |url| json!({"results":[],"next":url});
        let trusted = parse_sketchfab(&response(
            "https://api.sketchfab.com/v3/search?cursor=abc%3D%3D&type=models",
        ))
        .unwrap();
        assert_eq!(trusted.next, Some(Continuation::Sketchfab("abc==".into())));
        let untrusted = parse_sketchfab(&response(
            "https://api.sketchfab.com.other.test/v3/search?cursor=123",
        ))
        .unwrap();
        assert_eq!(untrusted.next, None);
    }

    #[test]
    fn similar_creative_commons_licenses_stay_distinct() {
        assert_eq!(license_group("CC BY 4.0"), "by");
        assert_eq!(license_group("CC BY-SA 4.0"), "by-sa");
        assert_eq!(
            license_group("CC Attribution-NonCommercial-ShareAlike"),
            "by-nc-sa"
        );
        assert_eq!(license_group("Standard Digital File License"), "");
    }

    #[test]
    #[ignore = "uses the public Sketchfab API"]
    fn sketchfab_filters_and_paginates_with_live_thumbnails() -> Result<()> {
        let search = Search {
            source: Source::Sketchfab,
            text: String::new(),
            sort: Source::Sketchfab.sorts()[1],
            filters: Filters {
                category: Choice::new("cars-vehicles", ""),
                downloadable: true,
                ..Filters::default()
            },
        };
        let first = search.page(None)?;
        let cursor = first.next.clone().context("Нет второй страницы")?;
        let second = search.page(Some(cursor.clone()))?;
        assert_ne!(second.next.as_ref(), Some(&cursor));
        assert!(!second.entries.is_empty());
        assert!(second
            .entries
            .iter()
            .all(|row| row.downloadable
                && first.entries.iter().all(|previous| previous.id != row.id)));
        let url = first
            .entries
            .iter()
            .find_map(|row| row.thumbnail.as_deref())
            .context("Нет миниатюры в выдаче")?;
        assert!(super::super::thumbnail(url, &agent(15)).is_some());
        Ok(())
    }
}
