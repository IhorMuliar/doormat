//! Where the change feed stands: one delta link per folder, and the folder
//! still being paged through first.
//!
//! Graph's delta is per folder (`/me/mailFolders/{id}/messages/delta`). The
//! first call on a folder lists what it holds, and the last page hands back a
//! `@odata.deltaLink` that is the folder's place from then on; a call to that
//! link replays everything that changed since, including `@removed` entries
//! for messages deleted or moved out.
//!
//! A link Graph has forgotten answers `410 Gone` or `syncStateNotFound`; the
//! cursor is then [`doormat_model::BackendError::CursorExpired`] and the
//! whole account is listed again.

use doormat_model::{BackendError, Cursor};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct State {
    /// Folder ids in the order they are walked.
    #[serde(default)]
    pub order: Vec<String>,
    /// The delta link of a folder caught up with.
    #[serde(default)]
    pub links: std::collections::BTreeMap<String, String>,
    /// The `@odata.nextLink` of a folder whose listing or delta is unfinished.
    #[serde(default)]
    pub next: std::collections::BTreeMap<String, String>,
    /// Folders still being listed the first time, by plain messages paging.
    /// Graph's delta stops enumerating a big folder after about fifty
    /// messages and hands back its delta link, so the first listing cannot
    /// rely on it.
    #[serde(default)]
    pub listing: std::collections::BTreeSet<String>,
    /// True once every folder has a link (the listing is over).
    #[serde(default)]
    pub seeded: bool,
}

impl State {
    /// A fresh walk over these folders.
    pub fn seed(order: Vec<String>) -> Self {
        State {
            listing: order.iter().cloned().collect(),
            order,
            ..State::default()
        }
    }

    /// The address to read next for `folder`, when it has one.
    pub fn address<'a>(&'a self, folder: &'a str) -> Option<&'a str> {
        self.next.get(folder).or_else(|| self.links.get(folder)).map(String::as_str)
    }

    /// Records a page's `@odata.nextLink` or `@odata.deltaLink`.
    pub fn advance(&mut self, folder: &str, next: Option<&str>, link: Option<&str>) -> Result<(), BackendError> {
        match (next, link) {
            (_, Some(link)) if !link.is_empty() => {
                self.links.insert(folder.to_owned(), link.to_owned());
                self.next.remove(folder);
            }
            (Some(next), _) if !next.is_empty() => {
                self.next.insert(folder.to_owned(), next.to_owned());
            }
            _ => {
                return Err(BackendError::Protocol(format!("folder {folder}: a delta page named neither a next nor a delta link")));
            }
        }
        self.seeded = self.listing.is_empty() && self.order.iter().all(|f| self.links.contains_key(f));
        Ok(())
    }

    pub fn to_cursor(&self) -> Cursor {
        Cursor(serde_json::to_string(self).unwrap_or_default())
    }

    pub fn parse(cursor: &Cursor) -> Result<Self, BackendError> {
        serde_json::from_str(&cursor.0).map_err(|e| BackendError::Protocol(format!("bad change cursor: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_leads_to_the_next_one_and_the_click_before_it_is_over() {
        let mut s = State::seed(vec!["f1".into(), "f2".into()]);
        s.listing.clear();
        s.advance("f1", Some("https://g/next1"), None).unwrap();
        assert_eq!(s.address("f1"), Some("https://g/next1"));
        assert!(!s.seeded);
        s.advance("f1", None, Some("https://g/delta1")).unwrap();
        assert_eq!(s.address("f1"), Some("https://g/delta1"));
        s.advance("f2", None, Some("https://g/delta2")).unwrap();
        assert!(s.seeded);
        let round = State::parse(&s.to_cursor()).unwrap();
        assert_eq!(round, s);
    }

    #[test]
    fn seeding_is_not_over_while_a_folder_still_listed() {
        let mut s = State::seed(vec!["f1".into()]);
        assert!(!s.seeded);
        s.listing.remove("f1");
        s.advance("f1", None, Some("https://g/delta1")).unwrap();
        assert!(s.seeded);
    }

    #[test]
    fn a_page_with_neither_link_is_a_protocol_error() {
        let mut s = State::seed(vec!["f1".into()]);
        assert!(matches!(s.advance("f1", None, None), Err(BackendError::Protocol(_))));
    }
}
