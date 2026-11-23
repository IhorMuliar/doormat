//! One-time codes: the sign-in or confirmation code a machine-sent email
//! exists to deliver.
//!
//! The owner's commonest use of mail at the computer is "read the code, type
//! it, delete the email", so the core finds the code once at sync and the
//! window offers it on the notification itself.

/// The one-time code in a message, if it has exactly one worth offering.
///
/// `subject` is the message's subject; `text` is the readable text this
/// crate produced for the body. The result is the code as it should be
/// pasted: no spaces or separators the sender added for readability.
///
/// Returns `None` when the message has no code or when two candidates are
/// equally plausible: a wrong code on a "copy" button is worse than none.
pub fn find_code(subject: &str, text: &str) -> Option<String> {
    let _ = (subject, text);
    None
}
