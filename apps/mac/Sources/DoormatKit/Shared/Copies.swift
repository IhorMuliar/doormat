import Foundation

/// One of the owner's accounts forwards to another and both keep the mail,
/// so every such mail comes twice. The copies are one row, which stands for
/// all of them (`ids`): what is done to it is done to each.
extension MailRow {
    /// What copies of one mail share here. They are the same mail to the
    /// last link and file (`copyKey`, worked out by the core) and in the same
    /// place: one put away and one on the mat are two rows, as they are two
    /// states. Nil for junk, which never stands in for anything.
    var copyGroup: String? {
        guard let copyKey, place != .junk else { return nil }
        return "\(copyKey) \(place) \(flagged)"
    }

    /// `rows` (newest first) with copies made one row each: the oldest, which
    /// is the original, so a reply goes from the address the mail was sent
    /// to. Read in one account is read.
    static func mergingCopies(_ rows: [MailRow]) -> [MailRow] {
        var out: [MailRow] = []
        var at: [String: (index: Int, accounts: Set<Int64>)] = [:]
        for row in rows.reversed() {
            guard let group = row.copyGroup else {
                out.append(row)
                continue
            }
            if let (i, accounts) = at[group], !accounts.contains(row.accountID) {
                out[i].ids += row.ids
                out[i].seen = out[i].seen || row.seen
                at[group]?.accounts.insert(row.accountID)
            } else {
                if at[group] == nil { at[group] = (out.count, [row.accountID]) }
                out.append(row)
            }
        }
        return out.reversed()
    }
}

extension CatchUp {
    /// The mat with copies as one row each, counted as they are shown.
    func mergingCopies() -> CatchUp {
        let merged = MailRow.mergingCopies(rows)
        var counts = self.counts
        counts.inbox = max(0, counts.inbox - (rows.count - merged.count))
        return CatchUp(rows: merged, counts: counts)
    }
}
