//! Graph's mail folders, and what each of Doormat's actions does to the
//! mailbox.
//!
//! Graph names a mailbox's built-in folders by `wellKnownName`, which is the
//! same string in every mailbox language (`inbox`, `archive`, `junkemail`,
//! `deleteditems`, `sentitems`, `drafts`), so no role depends on a translated
//! display name. `archive` is the One-Click Archive folder, not the archive
//! mailbox behind retention.
//!
//! A move is `POST /me/messages/{id}/move` with a destination; it is safe to
//! repeat, and repeating it after the message already arrived is a no-op the
//! server accepts. `permanentDelete` is the true erase (to Purges, which the
//! user cannot reach).

use doormat_model::{BackendError, BackendResult, Role};

use crate::client::{Api, Failure};

/// What a message is in, by role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roles {
    pub inbox: bool,
    pub archive: bool,
    pub junk: bool,
    pub trash: bool,
    pub sent: bool,
    pub drafts: bool,
}

impl Roles {
    /// The role a folder's `wellKnownName` gives it.
    pub fn role_for(well_known: Option<&str>) -> Role {
        match well_known {
            Some("inbox") => Role::Inbox,
            Some("archive") => Role::Archive,
            Some("junkemail") => Role::Junk,
            Some("deleteditems") => Role::Trash,
            Some("sentitems") => Role::Sent,
            Some("drafts") => Role::Drafts,
            _ => Role::Other,
        }
    }

    /// False for a folder with a role of its own ([`Role::Other`]).
    pub fn is_named(role: Role) -> bool {
        role != Role::Other
    }
}

/// A move, as Graph wants it: where the message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// The role of the destination folder.
    pub role: Role,
}

/// What one action becomes. `move` goes before the rest: a move is the whole
/// of the four placement actions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub move_to: Option<Role>,
    /// `true` erases for good, `deleteditems` instead of a move.
    pub erase: bool,
    /// Report as junk (and move it) rather than a plain move.
    pub report_junk: bool,
    /// Set `isRead` to this, when `Some`.
    pub seen: Option<bool>,
    /// Set the follow-up flag, when `Some`.
    pub flagged: Option<bool>,
}

/// How Doormat's action maps.
pub fn plan(action: &doormat_model::Action) -> Plan {
    use doormat_model::Action;
    match action {
        // Out of the way, kept forever.
        Action::Dismiss => Plan {
            move_to: Some(Role::Archive),
            ..Plan::default()
        },
        // The provider purges Trash on its own schedule.
        Action::Trash => Plan {
            move_to: Some(Role::Trash),
            ..Plan::default()
        },
        // Back where it is read.
        Action::Restore => Plan {
            move_to: Some(Role::Inbox),
            ..Plan::default()
        },
        // Into Junk, and Outlook's own junk report runs with the move so the
        // filter learns from it.
        Action::Junk => Plan {
            move_to: Some(Role::Junk),
            report_junk: true,
            ..Plan::default()
        },
        Action::SetSeen(v) => Plan {
            seen: Some(*v),
            ..Plan::default()
        },
        Action::SetFlagged(v) => Plan {
            flagged: Some(*v),
            ..Plan::default()
        },
    }
}

/// The folder ids by role, read once per operation. The archive is created
/// when the mailbox has none: [`Backend::mailboxes`](doormat_model::Backend)
/// promises one exists.
#[derive(Debug, Default)]
pub struct Folders {
    pub inbox: Option<String>,
    pub archive: Option<String>,
    pub junk: Option<String>,
    pub trash: Option<String>,
    pub sent: Option<String>,
    pub drafts: Option<String>,
}

impl Folders {
    /// The id a role sends to.
    pub fn id(&self, role: Role) -> BackendResult<&str> {
        let found: Option<&str> = match role {
            Role::Inbox => self.inbox.as_deref(),
            Role::Archive => self.archive.as_deref(),
            Role::Junk => self.junk.as_deref(),
            Role::Trash => self.trash.as_deref(),
            Role::Sent => self.sent.as_deref(),
            Role::Drafts => self.drafts.as_deref(),
            Role::Other => None,
        };
        found
            .ok_or_else(|| BackendError::Refused(format!("the mailbox has no {} folder", name(role))))
    }
}

fn name(role: Role) -> &'static str {
    match role {
        Role::Inbox => "inbox",
        Role::Archive => "archive",
        Role::Junk => "junk",
        Role::Trash => "trash",
        Role::Sent => "sent",
        Role::Drafts => "drafts",
        Role::Other => "other",
    }
}

impl Api {
    /// The six folders Doormat needs, each by Graph's well-known name in the
    /// path (`me/mailFolders/inbox`), which is the same word in every
    /// mailbox language. A mailbox without one answers 404 and the role
    /// stays empty.
    pub async fn folders(&self) -> BackendResult<Folders> {
        let mut out = Folders::default();
        for (name, slot) in [
            ("inbox", &mut out.inbox),
            ("archive", &mut out.archive),
            ("junkemail", &mut out.junk),
            ("deleteditems", &mut out.trash),
            ("sentitems", &mut out.sent),
            ("drafts", &mut out.drafts),
        ] {
            let path = format!("me/mailFolders/{name}?$select=id");
            match self.get(&path).await {
                Ok(f) => *slot = f.get("id").and_then(|i| i.as_str()).map(str::to_owned),
                Err(Failure::NotFound(_)) => {}
                Err(f) => return Err(f.backend()),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_come_from_the_well_known_names_in_any_language() {
        assert_eq!(Roles::role_for(Some("inbox")), Role::Inbox);
        assert_eq!(Roles::role_for(Some("archive")), Role::Archive);
        assert_eq!(Roles::role_for(Some("deleteditems")), Role::Trash);
        assert_eq!(Roles::role_for(Some("junkemail")), Role::Junk);
        assert_eq!(Roles::role_for(Some("sentitems")), Role::Sent);
        assert_eq!(Roles::role_for(Some("drafts")), Role::Drafts);
        assert_eq!(Roles::role_for(None), Role::Other);
        // A localized copy of the archive folder has no well-known name.
        assert_eq!(Roles::role_for(Some("Архив")), Role::Other);
    }

    #[test]
    fn actions_become_one_move_and_the_markers() {
        use doormat_model::Action;
        assert_eq!(plan(&Action::Dismiss).move_to, Some(Role::Archive));
        assert_eq!(plan(&Action::Trash).move_to, Some(Role::Trash));
        assert_eq!(plan(&Action::Restore).move_to, Some(Role::Inbox));
        let junk = plan(&Action::Junk);
        assert_eq!(junk.move_to, Some(Role::Junk));
        assert!(junk.report_junk);
        assert_eq!(plan(&Action::SetSeen(true)).seen, Some(true));
        assert_eq!(plan(&Action::SetFlagged(false)).flagged, Some(false));
    }

    #[test]
    fn a_missing_folder_is_refused_for_that_action_only() {
        let f = Folders::default();
        assert!(matches!(f.id(Role::Archive), Err(BackendError::Refused(_))));
    }
}
