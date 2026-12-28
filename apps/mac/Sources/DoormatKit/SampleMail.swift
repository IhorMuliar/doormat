import Foundation

/// Invented mail for `FakeMailCore`, modelled on the prototype's sample (every
/// sender, address and number is made up; domains end in `.example`).
public enum Sample: Sendable {
    /// About ten letters on the mat and five unseen junk, like a morning batch.
    case standard
    /// `count` generic letters on the mat, for measuring with hundreds of rows.
    case bulk(Int)
    /// `standard` (same ids, 1...14), its junk with reasons and unsubscribe
    /// links, and then (15 and up) pins, put-away mail with files and an
    /// erased letter, for the board, search, files and writing.
    case desk

    /// One invented letter, before it has an id and a time.
    struct Template: Sendable {
        static let accountsInOrder = Sample.accounts
        var account: String
        var to: String
        var name: String
        var email: String
        var subject: String
        var text: String
        var place: Place = .inbox
        var seen = false
        /// Link labels in `text` and where they point.
        var links: [(label: String, url: String)] = []
        var files: [MailFile] = []
        var needsOriginal = false
        /// The one-time code the core would find in `text`, ready to paste.
        var code: String?
        var flagged = false
        /// Days after `now` the message is good until (the core's until date).
        var untilDays: Int?
        var junkWhy: String?
        var canUnsubscribe = false
        var reasons: [String] = []
        var reasonSource: String?
        var cc: [String] = []
        var replyTo: [String] = []

        func message(id: Int64, receivedAt: Date, now: Date = Date()) -> FakeMailCore.Message {
            let preview = text.split(separator: "\n", omittingEmptySubsequences: true).first.map(String.init) ?? ""
            let row = MailRow(
                id: id, ids: [id], account: account, senderName: name, senderEmail: email,
                subject: subject, preview: preview, receivedAt: receivedAt, seen: seen,
                flagged: flagged, hasAttachment: !files.isEmpty, place: place, code: code,
                until: untilDays.map { Sample.day(now, plus: $0) }, junkWhy: junkWhy, canUnsubscribe: canUnsubscribe,
                accountID: Int64((Self.accountsInOrder.firstIndex(of: account) ?? 0) + 1), fileName: files.first?.name)
            let mailLinks = links.compactMap { link -> MailLink? in
                guard let range = text.range(of: link.label) else { return nil }
                let start = text.utf8.distance(from: text.startIndex, to: range.lowerBound)
                let end = text.utf8.distance(from: text.startIndex, to: range.upperBound)
                return MailLink(start: start, end: end, url: link.url)
            }
            // Each file gets an id of its own, as the store gives it.
            let numbered = files.enumerated().map { i, f in
                MailFile(name: f.name, mimeType: f.mimeType, size: f.size, id: id * 100 + Int64(i) + 1)
            }
            return FakeMailCore.Message(
                row: row, to: [to], deliveredTo: to, text: text, links: mailLinks,
                files: numbered, needsOriginal: needsOriginal, cc: cc, replyTo: replyTo, reasons: reasons,
                reasonSource: reasonSource)
        }
    }

    /// The owner's accounts.
    static let accounts = [work, personal, own, university]

    /// The date `days` after `now`'s, at 00:00 UTC, as the core stores an
    /// until date.
    static func day(_ now: Date, plus days: Int) -> Date {
        let start = (now.timeIntervalSince1970 / 86_400).rounded(.down) * 86_400
        return Date(timeIntervalSince1970: start + Double(days) * 86_400)
    }

    static let domain = "mydomain.example"
    static let work = "me@work.example"
    static let personal = "me@gmail.example"
    static let own = "me@mydomain.example"
    static let university = "me@university.example"

    func messages(now: Date) -> [FakeMailCore.Message] {
        switch self {
        case .standard:
            // Minutes before `now`, newest first, as in the prototype's morning.
            let mat: [(Int, Template)] = [
                (19, Template(account: Self.work, to: Self.work, name: "GitHub", email: "noreply@github.example",
                              subject: "Your verification code",
                              text: "Your GitHub verification code is 482913.\n\nIt expires in 10 minutes. If you did not request it, ignore this email.",
                              code: "482913")),
                (30, Template(account: Self.work, to: Self.work, name: "Oksana Hrytsenko", email: "oksana@example.org",
                              subject: "Re: Load test window on Thursday",
                              text: "Thursday 14:00 works. I will keep the generator box up until you confirm the run finished.")),
                (48, Template(account: Self.work, to: Self.work, name: "Marko Bilyk", email: "marko@example.org",
                              subject: "Re: Load test window on Thursday",
                              text: "Fine by me. Can we cap it at 2,000 requests per second this time? Last run tripped the rate limiter on staging.")),
                (66, Template(account: Self.own, to: "facebook@\(Self.domain)", name: "Meta Ads Support", email: "case@support.meta.example",
                              subject: "About your ad account review",
                              text: "Hello,\n\nWe reviewed your ad account and need one more detail: the website the ads point to.\nReply to this email with the address and we will finish the review.")),
                (86, Template(account: Self.personal, to: Self.personal, name: "Lufthansa", email: "booking@lufthansa.example",
                              subject: "Your e-ticket: Kyiv-Warsaw-Lisbon, 12 Dec",
                              text: "Booking reference: LH7K2Q\n\n12 Dec  WAW 07:35 -> LIS 11:05  LH 1172\nSeat 14C. One cabin bag.\n\nOnline check-in opens 23 hours before departure. Your e-ticket is attached.\n\nManage booking",
                              links: [("Manage booking", "https://booking.lufthansa.example/manage/LH7K2Q")],
                              files: [MailFile(name: "e-ticket-LH7K2Q.pdf", mimeType: "application/pdf", size: 184_320)])),
                (108, Template(account: Self.own, to: "hetzner@\(Self.domain)", name: "Hetzner", email: "billing@hetzner.example",
                               subject: "Invoice R0048213 for November",
                               text: "Your invoice for November is attached.\n\nTotal: EUR 8.21\nPaid by: card ending 4410\n\nView invoice online",
                               links: [("View invoice online", "https://accounts.hetzner.example/invoice/R0048213")],
                               files: [MailFile(name: "R0048213.pdf", mimeType: "application/pdf", size: 41_984)])),
                (135, Template(account: Self.personal, to: Self.personal, name: "Monobank", email: "no-reply@bank.example",
                               subject: "Login code",
                               text: "Code to confirm sign-in: 7710\n\nNever share this code with anyone.", code: "7710")),
                (164, Template(account: Self.work, to: Self.work, name: "App Store Connect", email: "no_reply@apple.example",
                               subject: "Build 1.8.2 (214) has completed processing",
                               text: "The build 1.8.2 (214) for iOS has completed processing and is ready for testing.", seen: true)),
                (60 * 26, Template(account: Self.personal, to: Self.personal, name: "Nova Poshta", email: "info@delivery.example",
                                   subject: "Parcel 2045 0019 3381 is at branch 14",
                                   text: "Your parcel from Pen Store is waiting at branch 14 until 29 Nov.\nShow this number at the desk: 2045 0019 3381\n\nTrack parcel",
                                   links: [("Track parcel", "https://tracking.delivery.example/204500193381")])),
            ]
            let junk: [(Int, Template)] = [
                (36, Template(account: Self.personal, to: Self.personal, name: "Rozetka", email: "promo@shop.example",
                              subject: "Black Friday: up to 60% off laptops",
                              text: "Black Friday starts now. Up to 60% off laptops, phones and more.",
                              place: .junk, needsOriginal: true)),
                (54, Template(account: Self.own, to: "admin@\(Self.domain)", name: "Mail Admin", email: "admin@mailbox-quota.example",
                              subject: "Your mailbox is 98% full, verify now",
                              text: "Your mailbox is almost full. Click to verify your account within 24 hours or it will be suspended.\n\nVerify now",
                              place: .junk, links: [("Verify now", "https://mailbox-quota.example/verify")])),
                (91, Template(account: Self.university, to: Self.university, name: "Iryna Kovalenko", email: "iryna@accounting.example",
                              subject: "Signed act for October attached",
                              text: "Hello, the signed act for October is attached. Please confirm you received it.",
                              place: .junk, files: [MailFile(name: "act-october.pdf", mimeType: "application/pdf", size: 96_256)])),
                (60 * 25, Template(account: Self.personal, to: Self.personal, name: "Crypto Signals VIP", email: "vip@signals.example",
                                   subject: "+340% this week, join the closed group",
                                   text: "Join the closed group. Only 12 places left.", place: .junk)),
                (60 * 27, Template(account: Self.work, to: Self.work, name: "DevTools Weekly", email: "news@devtools.example",
                                   subject: "Issue 212: what changed in SQLite 3.52",
                                   text: "This week: SQLite 3.52, a faster FTS5 merge, and three tools worth a look.", place: .junk)),
            ]
            return (mat + junk).enumerated().map { i, entry in
                entry.1.message(id: Int64(i + 1), receivedAt: now.addingTimeInterval(-Double(entry.0) * 60), now: now)
            }
        case .desk:
            var messages = Sample.standard.messages(now: now)
            // The junk (ids 10...14), as the core reads its headers.
            let why: [Int64: (String, [String], String, Bool)] = [
                10: ("Gmail", ["Gmail does not say why", "SPF pass", "DKIM pass (shop.example)", "DMARC pass"], "Gmail: SPF pass", true),
                11: ("Stalwart", ["PHISHING_SUBJECT (3.50)", "RBL_SPAMHAUS_CSS (2.00)", "DMARC_POLICY_REJECT (2.00)", "score 8.50"],
                     "Stalwart: PHISHING_SUBJECT (3.50)", false),
                12: ("Microsoft", ["Category: BULK", "Verdict: spam (SFV:SPM)", "SPF pass, DKIM none"], "Microsoft: Category: BULK", false),
                13: ("Gmail", ["Gmail does not say why", "SPF fail", "DKIM none", "DMARC fail"], "Gmail: SPF fail", false),
                14: ("Gmail", ["Gmail does not say why", "SPF pass", "DKIM pass (devtools.example)", "DMARC pass"], "Gmail: SPF pass", true),
            ]
            for i in messages.indices {
                guard let (source, reasons, line, unsub) = why[messages[i].row.id] else { continue }
                messages[i].reasonSource = source
                messages[i].reasons = reasons
                messages[i].row.junkWhy = line
                messages[i].row.canUnsubscribe = unsub
            }
            let extra: [(Int, Template)] = [
                (60 * 24 * 6, Template(account: Self.own, to: "booking@\(Self.domain)", name: "Booking.com", email: "noreply@booking.example",
                                       subject: "Confirmation: Lisbon, 12-16 Dec",
                                       text: "Casa do Bairro, Lisbon\nCheck-in 12 Dec from 15:00, check-out 16 Dec until 11:00\nConfirmation number 4471.203.118",
                                       place: .archive, files: [MailFile(name: "confirmation.pdf", mimeType: "application/pdf", size: 52_224)],
                                       flagged: true, untilDays: 22)),
                (60 * 24 * 6 + 5, Template(account: Self.personal, to: Self.personal, name: "Insurer", email: "policy@insurer.example",
                                           subject: "Travel policy TR-88120",
                                           text: "Your travel policy TR-88120 is active 11-17 Dec. Emergency line: +00 000 000 000.",
                                           place: .archive, files: [MailFile(name: "policy-TR-88120.pdf", mimeType: "application/pdf", size: 71_680)],
                                           flagged: true, untilDays: 23)),
                (60 * 24 * 2, Template(account: Self.work, to: Self.work, name: "Marko Bilyk", email: "marko@example.org",
                                       subject: "Review: releaser delete checker, round 6",
                                       text: "Round 6 is up. The default-deny table is in the description. No rush, but before Friday if you can.",
                                       place: .archive, flagged: true)),
                (60 * 24 * 2 + 9, Template(account: Self.personal, to: Self.personal, name: "Tax office", email: "notice@tax.example",
                                           subject: "Quarterly declaration due 9 Dec",
                                           text: "Your quarterly declaration is due by 9 December. File it in the online cabinet.",
                                           place: .archive, flagged: true)),
                (60 * 24 * 7, Template(account: Self.own, to: "penstore@\(Self.domain)", name: "Pen Store", email: "orders@penstore.example",
                                       subject: "Order 58213 has shipped: Lamy Safari fountain pen",
                                       text: "Good news: your order 58213 is on its way.\n1 x Lamy Safari fountain pen, charcoal, fine nib\nCarrier: Nova Poshta, parcel 2045 0019 3381",
                                       place: .archive, seen: true, replyTo: ["support@penstore.example"])),
                (60 * 24 * 9, Template(account: Self.own, to: "penstore@\(Self.domain)", name: "Pen Store", email: "orders@penstore.example",
                                       subject: "Order 58213 confirmed",
                                       text: "Thanks for your order 58213.\n1 x Lamy Safari fountain pen, charcoal, fine nib\nTotal: UAH 1,450",
                                       place: .archive, seen: true, files: [MailFile(name: "receipt-58213.pdf", mimeType: "application/pdf", size: 30_720)])),
                (60 * 24 * 10, Template(account: Self.own, to: "cloudflare@\(Self.domain)", name: "Cloudflare", email: "noreply@cloudflare.example",
                                        subject: "Confirm your email address",
                                        text: "Enter this code to confirm your email address: X7Q-29K",
                                        place: .archive, seen: true, code: "X7Q29K")),
                (60 * 24 * 23, Template(account: Self.own, to: "hetzner@\(Self.domain)", name: "Hetzner", email: "billing@hetzner.example",
                                        subject: "Invoice R0047102 for October",
                                        text: "Your invoice for October is attached.\n\nTotal: EUR 8.21",
                                        place: .archive, seen: true, files: [MailFile(name: "R0047102.pdf", mimeType: "application/pdf", size: 40_960)])),
                (60 * 24 * 15, Template(account: Self.personal, to: Self.personal, name: "Pen Store", email: "orders@penstore.example",
                                        subject: "Old newsletter from Pen Store",
                                        text: "Pens on sale this week.", place: .trash, seen: true)),
            ]
            for (minutes, template) in extra {
                messages.append(template.message(id: Int64(messages.count + 1),
                                                 receivedAt: now.addingTimeInterval(-Double(minutes) * 60), now: now))
            }
            return messages
        case .bulk(let count):
            let senders = ["Pen Store", "Hetzner", "Nova Poshta", "Rozetka", "GitHub", "Lufthansa", "Monobank", "Booking.com"]
            return (0..<max(0, count)).map { i in
                let name = senders[i % senders.count]
                let t = Template(
                    account: i.isMultiple(of: 2) ? Self.personal : Self.own,
                    to: Self.personal, name: name,
                    email: "orders@\(name.lowercased().replacingOccurrences(of: " ", with: "")).example",
                    subject: "Order \(58_000 + i) has shipped",
                    text: "Good news: your order \(58_000 + i) is on its way.\nCarrier: Nova Poshta, parcel 2045 0019 \(3000 + i)")
                return t.message(id: Int64(i + 1), receivedAt: now.addingTimeInterval(-Double(i) * 600), now: now)
            }
        }
    }

    /// What arrives later, one after another (the prototype's "New mail arrives").
    static let incoming: [Template] = [
        Template(account: work, to: work, name: "DigitalOcean", email: "support@do.example",
                 subject: "Your sign-in code",
                 text: "Use 905 114 to finish signing in. The code is valid for 5 minutes.", code: "905114"),
        Template(account: own, to: "instagram@\(domain)", name: "Instagram", email: "security@mail.instagram.example",
                 subject: "Is this your new phone number?",
                 text: "Someone added a phone number to your account.\nIf this was not you, reply to this email and we will lock the account."),
        Template(account: personal, to: personal, name: "Lufthansa", email: "booking@lufthansa.example",
                 subject: "Gate change: LH 1172 now departs from B14",
                 text: "Your flight LH 1172 on 12 Dec now departs from gate B14. Departure time is unchanged."),
    ]
}
