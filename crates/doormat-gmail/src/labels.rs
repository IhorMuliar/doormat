//! Gmail labels as Doormat's mailboxes and roles, and what each
//! [`Action`] does to a message's labels.
//!
//! Gmail has labels, not folders, and no archive: an archived message is
//! one in none of `INBOX`, `SPAM` and `TRASH` (it is still in All Mail).
//! The contract promises an archive mailbox, so the backend presents one
//! synthetic mailbox, [`ARCHIVE`], and computes its membership.
//!
//! Mailboxes: `INBOX` is the inbox, `SPAM` junk, `TRASH` trash, `SENT`
//! sent, `DRAFT` drafts, [`ARCHIVE`] the archive, every user label a
//! [`Role::Other`] mailbox. The other system labels are not places:
//! `UNREAD` and `STARRED` are the seen and flagged markers (inverted for
//! `UNREAD`), and `IMPORTANT`, `CHAT` and the `CATEGORY_*` tabs are not
//! shown at all.
//!
//! Actions change only the labels that say where a message is, so the
//! owner's own labels, and `SENT`, survive every move (the JMAP rule,
//! "membership becomes exactly the target", would erase them):
//!
//! | Action | Calls | Labels after |
//! |---|---|---|
//! | Dismiss | `modify` −`INBOX` −`SPAM` −`TRASH` | none of the three: archived |
//! | Trash | `trash` | `TRASH` added by Gmail's own trash |
//! | Restore | `untrash`, then `modify` +`INBOX` −`SPAM` −`TRASH` | `INBOX` |
//! | Junk | `untrash`, then `modify` +`SPAM` −`INBOX` −`TRASH` | `SPAM` |
//! | SetSeen | `modify` ∓`UNREAD` | |
//! | SetFlagged | `modify` ±`STARRED` | |
//!
//! Every call is idempotent, so sending an action twice leaves the same
//! labels. Out of Trash goes through `untrash` where the message may be in
//! Trash and is meant to be visible again (Restore, and Junk, which undoes
//! an erase of a junk message); Dismiss, the action taken many times a day,
//! is one `modify` that also drops `TRASH`, which the labels guide lists as
//! a label clients may set and clear.

use std::collections::BTreeSet;

use doormat_model::{Action, Mailbox, Role};

use crate::wire::Label;

pub(crate) const INBOX: &str = "INBOX";
pub(crate) const SPAM: &str = "SPAM";
pub(crate) const TRASH: &str = "TRASH";
pub(crate) const SENT: &str = "SENT";
pub(crate) const DRAFT: &str = "DRAFT";
pub(crate) const UNREAD: &str = "UNREAD";
pub(crate) const STARRED: &str = "STARRED";

/// The id of the synthetic archive mailbox. No Gmail label has it: system
/// label ids are Gmail's fixed names, and user label ids are `Label_<n>`.
pub const ARCHIVE: &str = "DOORMAT_ARCHIVE";

/// The role of the mailbox a label id stands for, or `None` when the label
/// is not a place (a marker, a category tab, `IMPORTANT`, `CHAT`).
pub(crate) fn role(label: &str) -> Option<Role> {
    Some(match label {
        INBOX => Role::Inbox,
        SPAM => Role::Junk,
        TRASH => Role::Trash,
        SENT => Role::Sent,
        DRAFT => Role::Drafts,
        ARCHIVE => Role::Archive,
        UNREAD | STARRED | "IMPORTANT" | "CHAT" => return None,
        l if l.starts_with("CATEGORY_") => return None,
        _ => Role::Other,
    })
}

/// The account's mailboxes: the five system places and the archive, always
/// (the store needs a mailbox for every role an action can move to), and
/// every user label, named by its full name (`Parent/Child`).
pub(crate) fn mailboxes(labels: &[Label]) -> Vec<Mailbox> {
    let fixed = [
        (INBOX, "Inbox", Role::Inbox),
        (ARCHIVE, "Archive", Role::Archive),
        (SPAM, "Spam", Role::Junk),
        (TRASH, "Trash", Role::Trash),
        (SENT, "Sent", Role::Sent),
        (DRAFT, "Drafts", Role::Drafts),
    ];
    let mut out: Vec<Mailbox> = fixed
        .iter()
        .map(|(id, name, role)| Mailbox {
            remote_id: (*id).to_owned(),
            name: (*name).to_owned(),
            role: *role,
        })
        .collect();
    for l in labels {
        let user = l.kind.as_deref() != Some("system");
        if user && role(&l.id) == Some(Role::Other) && !out.iter().any(|m| m.remote_id == l.id) {
            out.push(Mailbox {
                remote_id: l.id.clone(),
                name: l.name.clone(),
                role: Role::Other,
            });
        }
    }
    out
}

/// True when a message with these labels counts as archived.
pub(crate) fn archived<S: AsRef<str>>(labels: &[S]) -> bool {
    !labels.iter().any(|l| matches!(l.as_ref(), INBOX | SPAM | TRASH))
}

/// The mailboxes a message with these labels is in, sorted: its place
/// labels and user labels, plus [`ARCHIVE`] when it is archived.
pub(crate) fn mailbox_ids<S: AsRef<str>>(labels: &[S]) -> Vec<String> {
    let mut ids: BTreeSet<String> = labels
        .iter()
        .map(AsRef::as_ref)
        .filter(|l| role(l).is_some())
        .map(str::to_owned)
        .collect();
    if archived(labels) {
        ids.insert(ARCHIVE.to_owned());
    }
    ids.into_iter().collect()
}

/// Seen is `UNREAD` inverted.
pub(crate) fn seen<S: AsRef<str>>(labels: &[S]) -> bool {
    !labels.iter().any(|l| l.as_ref() == UNREAD)
}

/// Flagged is `STARRED`.
pub(crate) fn flagged<S: AsRef<str>>(labels: &[S]) -> bool {
    labels.iter().any(|l| l.as_ref() == STARRED)
}

/// The calls one action takes, in order: `trash`, or `untrash` first when
/// set, then one `modify` when it adds or removes anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub trash: bool,
    pub untrash: bool,
    pub add: Vec<&'static str>,
    pub remove: Vec<&'static str>,
}

/// What `action` does on Gmail (see the module docs for why).
pub(crate) fn plan(action: &Action) -> Plan {
    let modify = |add: &[&'static str], remove: &[&'static str]| Plan {
        add: add.to_vec(),
        remove: remove.to_vec(),
        ..Plan::default()
    };
    match action {
        Action::Dismiss => modify(&[], &[INBOX, SPAM, TRASH]),
        Action::Trash => Plan {
            trash: true,
            ..Plan::default()
        },
        Action::Restore => Plan {
            untrash: true,
            ..modify(&[INBOX], &[SPAM, TRASH])
        },
        Action::Junk => Plan {
            untrash: true,
            ..modify(&[SPAM], &[INBOX, TRASH])
        },
        Action::SetSeen(true) => modify(&[], &[UNREAD]),
        Action::SetSeen(false) => modify(&[UNREAD], &[]),
        Action::SetFlagged(true) => modify(&[STARRED], &[]),
        Action::SetFlagged(false) => modify(&[], &[STARRED]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The store's rule: a message is where its most significant mailbox
    /// says (Trash, Junk, Inbox, Drafts, Sent, Archive, Other).
    fn location(labels: &[&str]) -> Role {
        let rank = |r: Role| match r {
            Role::Trash => 0,
            Role::Junk => 1,
            Role::Inbox => 2,
            Role::Drafts => 3,
            Role::Sent => 4,
            Role::Archive => 5,
            Role::Other => 6,
        };
        mailbox_ids(labels)
            .iter()
            .filter_map(|id| role(id))
            .min_by_key(|r| rank(*r))
            .unwrap_or(Role::Other)
    }

    /// Gmail's side of a plan, as the API documents each call: `trash`
    /// adds TRASH, `untrash` removes it, `modify` adds then removes.
    fn run(labels: &[&str], action: &Action) -> Vec<String> {
        let p = plan(action);
        let mut set: BTreeSet<String> = labels.iter().map(|s| s.to_string()).collect();
        if p.trash {
            set.insert(TRASH.into());
        }
        if p.untrash {
            set.remove(TRASH);
        }
        for a in &p.add {
            set.insert((*a).into());
        }
        for r in &p.remove {
            set.remove(*r);
        }
        set.into_iter().collect()
    }

    #[test]
    fn labels_to_mailboxes() {
        assert_eq!(mailbox_ids(&["INBOX", "UNREAD", "CATEGORY_UPDATES", "IMPORTANT"]), vec!["INBOX"]);
        assert_eq!(mailbox_ids(&["Label_7", "STARRED"]), vec![ARCHIVE, "Label_7"]);
        assert_eq!(mailbox_ids(&["SENT"]), vec![ARCHIVE, "SENT"]);
        assert_eq!(mailbox_ids(&["SPAM", "UNREAD"]), vec!["SPAM"]);
        assert_eq!(mailbox_ids(&["TRASH", "INBOX", "Label_1"]), vec!["INBOX", "Label_1", "TRASH"]);
        assert_eq!(mailbox_ids::<&str>(&[]), vec![ARCHIVE]);
        assert!(seen(&["INBOX"]) && !seen(&["INBOX", "UNREAD"]));
        assert!(flagged(&["STARRED"]) && !flagged(&["INBOX"]));
        assert_eq!(location(&["SENT"]), Role::Sent);
        assert_eq!(location(&["Label_7"]), Role::Archive);
        assert_eq!(location(&["TRASH", "INBOX"]), Role::Trash);
        assert_eq!(location(&["DRAFT"]), Role::Drafts);
    }

    #[test]
    fn mailboxes_list_the_places_and_user_labels() {
        let label = |id: &str, name: &str, kind: &str| Label {
            id: id.into(),
            name: name.into(),
            kind: Some(kind.into()),
        };
        let list = mailboxes(&[
            label("INBOX", "INBOX", "system"),
            label("UNREAD", "UNREAD", "system"),
            label("CATEGORY_SOCIAL", "CATEGORY_SOCIAL", "system"),
            label("Label_1", "Receipts", "user"),
            label("Label_2", "Receipts/2026", "user"),
        ]);
        let roles: Vec<(&str, &str, Role)> =
            list.iter().map(|m| (m.remote_id.as_str(), m.name.as_str(), m.role)).collect();
        assert_eq!(
            roles,
            vec![
                ("INBOX", "Inbox", Role::Inbox),
                (ARCHIVE, "Archive", Role::Archive),
                ("SPAM", "Spam", Role::Junk),
                ("TRASH", "Trash", Role::Trash),
                ("SENT", "Sent", Role::Sent),
                ("DRAFT", "Drafts", Role::Drafts),
                ("Label_1", "Receipts", Role::Other),
                ("Label_2", "Receipts/2026", Role::Other),
            ]
        );
        // Every role the contract names, each exactly once.
        for r in [Role::Inbox, Role::Archive, Role::Junk, Role::Trash, Role::Sent, Role::Drafts] {
            assert_eq!(list.iter().filter(|m| m.role == r).count(), 1, "{r:?}");
        }
    }

    #[test]
    fn every_move_lands_where_it_says_and_keeps_user_labels() {
        let starts: [&[&str]; 6] = [
            &["INBOX", "UNREAD", "Label_1"],
            &["Label_1", "SENT"],
            &["SPAM", "Label_1"],
            &["TRASH", "Label_1"],
            &["TRASH", "INBOX", "Label_1"],
            &["INBOX", "SPAM", "TRASH", "Label_1", "STARRED"],
        ];
        for start in starts {
            for (action, want) in [
                (Action::Dismiss, Role::Archive),
                (Action::Trash, Role::Trash),
                (Action::Restore, Role::Inbox),
                (Action::Junk, Role::Junk),
            ] {
                let after = run(start, &action);
                let refs: Vec<&str> = after.iter().map(String::as_str).collect();
                let got = location(&refs);
                // A sent message put away shows as Sent, which is also not
                // the inbox: the archive's own membership says it is put away.
                if action == Action::Dismiss {
                    assert!(archived(&refs), "{start:?} {action:?} {after:?}");
                } else {
                    assert_eq!(got, want, "{start:?} {action:?} {after:?}");
                }
                assert!(after.iter().any(|l| l == "Label_1"), "user label lost: {start:?} {action:?}");
                for marker in ["UNREAD", "STARRED", "SENT"] {
                    assert_eq!(start.contains(&marker), refs.contains(&marker), "{marker}: {start:?} {action:?}");
                }
                // Idempotent: the same action again changes nothing.
                assert_eq!(run(&refs, &action), after, "{start:?} {action:?}");
            }
        }
    }

    #[test]
    fn markers() {
        assert_eq!(run(&["INBOX", "UNREAD"], &Action::SetSeen(true)), vec!["INBOX"]);
        assert_eq!(run(&["INBOX"], &Action::SetSeen(false)), vec!["INBOX", "UNREAD"]);
        assert_eq!(run(&["INBOX"], &Action::SetFlagged(true)), vec!["INBOX", "STARRED"]);
        assert_eq!(run(&["STARRED"], &Action::SetFlagged(false)), Vec::<String>::new());
        assert!(!plan(&Action::SetSeen(true)).untrash && !plan(&Action::Dismiss).untrash);
        assert!(plan(&Action::Restore).untrash && plan(&Action::Junk).untrash && plan(&Action::Trash).trash);
    }
}
