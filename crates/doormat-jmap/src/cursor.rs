//! What this backend puts inside the opaque [`doormat_model::Cursor`].
//!
//! A cursor is compact JSON with a version number, so a later release can
//! change the format and treat an unreadable cursor as expired (a full
//! relisting) instead of failing.

use doormat_model::{Cursor, RemoteId, Timestamp};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// Where the change feed of one account stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Position {
    /// Cursor format version; anything else reads as expired.
    pub v: u32,
    /// The JMAP account the states belong to. States of another account (or
    /// of a server that was rebuilt under a new account id) mean nothing.
    pub account: String,
    /// The `Email` state. During the initial listing this is the state
    /// recorded *before* the first page was read, so `Email/changes` from it
    /// covers everything that happened while the listing ran.
    pub state: String,
    #[serde(flatten)]
    pub phase: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "lowercase")]
pub(crate) enum Phase {
    /// Paging through `Email/query` newest first; `after` is the last message
    /// returned so far.
    List { after: Anchor },
    /// Following `Email/changes` from `state`.
    Changes,
}

/// The last message of the previous page: the query resumes right after it.
/// Its `receivedAt` is the fallback position when the message itself has
/// been destroyed and can no longer serve as a JMAP anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Anchor {
    pub id: RemoteId,
    pub at: Timestamp,
}

impl Position {
    pub(crate) fn changes(account: &str, state: String) -> Self {
        Self {
            v: VERSION,
            account: account.to_owned(),
            state,
            phase: Phase::Changes,
        }
    }

    pub(crate) fn listing(account: &str, state: String, after: Anchor) -> Self {
        Self {
            v: VERSION,
            account: account.to_owned(),
            state,
            phase: Phase::List { after },
        }
    }

    pub(crate) fn encode(&self) -> Cursor {
        // Serializing plain strings and integers cannot fail.
        Cursor(serde_json::to_string(self).unwrap_or_default())
    }

    /// `None` when the cursor was not written by this version of this
    /// backend, or carries an empty state or anchor (which no server state
    /// or message id can be).
    pub(crate) fn decode(cursor: &Cursor) -> Option<Self> {
        serde_json::from_str::<Self>(&cursor.0)
            .ok()
            .filter(|p| p.v == VERSION && !p.state.is_empty() && !p.account.is_empty())
            .filter(|p| match &p.phase {
                Phase::List { after } => !after.id.is_empty(),
                Phase::Changes => true,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let list = Position::listing(
            "b",
            "sai".into(),
            Anchor {
                id: "eaaaaab".into(),
                at: 42,
            },
        );
        assert_eq!(Position::decode(&list.encode()), Some(list));
        let changes = Position::changes("b", "saq".into());
        assert_eq!(
            changes.encode().0,
            r#"{"v":1,"account":"b","state":"saq","phase":"changes"}"#
        );
        assert_eq!(Position::decode(&changes.encode()), Some(changes));
    }

    #[test]
    fn rejects_foreign_cursors() {
        for s in [
            "",
            "saq",
            "{}",
            r#"{"v":2,"account":"b","state":"s","phase":"changes"}"#,
            r#"{"v":1,"account":"b","state":"","phase":"changes"}"#,
            r#"{"v":1,"account":"","state":"s","phase":"changes"}"#,
            r#"{"v":1,"account":"b","state":"s","phase":"list","after":{"id":"","at":0}}"#,
        ] {
            assert_eq!(Position::decode(&Cursor(s.into())), None, "{s}");
        }
    }
}
