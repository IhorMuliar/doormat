//! What the Gmail backend puts inside the opaque [`doormat_model::Cursor`]:
//! compact JSON with a version, so a later format reads as expired (a full
//! relisting) instead of failing.

use doormat_model::Cursor;
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// Where one account's change feed stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Position {
    pub v: u32,
    /// The address `users.getProfile` gave when the feed started. A cursor
    /// from another mailbox means nothing here.
    pub account: String,
    /// Where the history replay stands. During the listing it started at
    /// the history id read *before* the first page, and it is replayed a
    /// page at a time alongside the listing, so nothing that changes while
    /// the listing runs is missed and the start never ages out.
    pub history: HistoryPos,
    #[serde(flatten)]
    pub phase: Phase,
}

/// A point in `users.history.list`: records after `start`, from the page
/// `token` names (the first page when `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HistoryPos {
    pub start: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "lowercase")]
pub(crate) enum Phase {
    /// Paging through `users.messages.list`. `token` is the next page's;
    /// `back` the tokens of the pages read so far, oldest first, the last
    /// one the page read most recently (`""` for the first page), for
    /// stepping back after a deletion. `deleted` counts the deletions the
    /// history has reported since that page in calls that stopped at their
    /// cap before the listing could go on, so the step back before the next
    /// page still covers them.
    List {
        token: String,
        #[serde(default)]
        back: Vec<String>,
        #[serde(default, skip_serializing_if = "is_zero")]
        deleted: usize,
    },
    /// Following `users.history.list` only.
    History,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Position {
    pub(crate) fn encode(&self) -> Cursor {
        // Plain strings and integers always serialize.
        Cursor(serde_json::to_string(self).unwrap_or_default())
    }

    /// `None` when the cursor is not one this version wrote, or names no
    /// account or no history id.
    pub(crate) fn decode(cursor: &Cursor) -> Option<Self> {
        serde_json::from_str::<Self>(&cursor.0)
            .ok()
            .filter(|p| p.v == VERSION && !p.account.is_empty() && !p.history.start.is_empty())
            .filter(|p| match &p.phase {
                Phase::List { token, .. } => !token.is_empty(),
                Phase::History => true,
            })
    }

    pub(crate) fn new(account: &str, history: HistoryPos, phase: Phase) -> Self {
        Position {
            v: VERSION,
            account: account.to_owned(),
            history,
            phase,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_foreign_cursors() {
        let list = Position::new(
            "me@gmail.com",
            HistoryPos { start: "100".into(), token: None },
            Phase::List {
                token: "t2".into(),
                back: vec![String::new()],
                deleted: 0,
            },
        );
        assert_eq!(Position::decode(&list.encode()), Some(list.clone()));
        assert!(!list.encode().0.contains("deleted"));
        let pending = Position {
            phase: Phase::List {
                token: "t2".into(),
                back: vec![String::new()],
                deleted: 9,
            },
            ..list
        };
        assert_eq!(Position::decode(&pending.encode()), Some(pending));
        let history = Position::new(
            "me@gmail.com",
            HistoryPos { start: "120".into(), token: Some("h2".into()) },
            Phase::History,
        );
        assert_eq!(
            history.encode().0,
            r#"{"v":1,"account":"me@gmail.com","history":{"start":"120","token":"h2"},"phase":"history"}"#
        );
        assert_eq!(Position::decode(&history.encode()), Some(history));
        for s in [
            "",
            "{}",
            r#"{"v":1,"account":"b","state":"s","phase":"changes"}"#,
            r#"{"v":2,"account":"a","history":{"start":"1"},"phase":"history"}"#,
            r#"{"v":1,"account":"","history":{"start":"1"},"phase":"history"}"#,
            r#"{"v":1,"account":"a","history":{"start":""},"phase":"history"}"#,
            r#"{"v":1,"account":"a","history":{"start":"1"},"phase":"list","token":""}"#,
        ] {
            assert_eq!(Position::decode(&Cursor(s.into())), None, "{s}");
        }
    }
}
