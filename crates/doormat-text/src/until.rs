//! The date a kept message is good until: what puts a pin on the board's
//! "Until a date" list and takes it down by itself the day after.

/// Seconds in a day.
pub const DAY: i64 = 86_400;

/// The last day a message is worth keeping at hand for, when it names
/// one: the departure of a ticket (the last flight of a trip), a hotel's
/// check-out, the end of a policy, a due date, a "valid until". Returned as
/// that civil date at 00:00 UTC (`days since the epoch * DAY`); the window
/// shows it as a date ("until 16 Dec", formatted in UTC) and the board takes
/// the pin down once that day is over.
///
/// Conservative, precision first: `None` unless the text says what the
/// date is for (flight, check-in/check-out, departure, valid until, due,
/// expires...), and only a date on or after the day `received_at` falls
/// on. A date with no year is the next such date on or after
/// `received_at`. Every language the converter's tests cover counts
/// (English, Ukrainian, Russian at least).
pub fn find_until(subject: &str, text: &str, received_at: i64) -> Option<i64> {
    // CONTRACT STUB (text)
    let _ = (subject, text, received_at);
    None
}
