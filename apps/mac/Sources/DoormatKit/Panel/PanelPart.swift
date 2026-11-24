import Foundation

/// What a key or a button asks the panel to do. `KeyRouter` (in the app)
/// maps keys to these; `PanelModel` sends each to the part on screen.
public enum PanelCommand: Equatable, Sendable {
    // The list's keys (see `CatchUpModel.Command`).
    case next, previous, open, putAway, erase, rescue, takeBack, escape, copyCode
    /// Tab: the board and the mat swap.
    case tab
    /// `/`: into the search field.
    case search
    /// `w`: a new email.
    case write
    /// R
    case reply
    /// P
    case pin
    /// U
    case unsubscribe
    /// M: an opened letter that is not on the mat goes back on it.
    case backOnMat
    /// ⌘Enter while writing.
    case send
    /// The Files switch beside the search field.
    case toggleFiles
    /// ⌘S: save the selected file (Files results).
    case save
    /// ⌘O: open the letter a file came with (Files results).
    case openMessage
    /// The board's "Junk again" button (it has no key).
    case junkAgain
}

/// One button of the action bar.
public struct PanelAction: Equatable, Sendable, Identifiable {
    public let title: String
    /// The key shown after the title ("⌫", "P"), as the prototype writes
    /// it; nil for a button that has none ("Junk again").
    public let key: String?
    public let command: PanelCommand
    /// The primary action, drawn prominent.
    public let prominent: Bool
    public var id: String { title }

    public init(_ title: String, key: String? = nil, command: PanelCommand, prominent: Bool = false) {
        self.title = title
        self.key = key
        self.command = command
        self.prominent = prominent
    }
}

/// The action bar's contents: buttons and a note line under them.
public struct ActionSet: Equatable, Sendable {
    public var actions: [PanelAction]
    public var note: String?

    public init(_ actions: [PanelAction], note: String? = nil) {
        self.actions = actions
        self.note = note
    }

    public static let none = ActionSet([])
}

/// The caption over a part: its title and what Esc does there.
public struct PanelCaption: Equatable, Sendable {
    public var title: String
    /// "hide", "back", "clear", "cancel".
    public var escape: String

    public init(_ title: String, escape: String) {
        self.title = title
        self.escape = escape
    }
}

/// A letter a part has open on its own (a pin opened from the board, a
/// search result that is not on the mat): the panel shows it in the list's
/// place, the way it shows the letter a notification opened.
public struct OpenLetter: Equatable, Sendable {
    public var row: MailRow
    public var letter: CatchUpModel.LetterState?

    public init(row: MailRow, letter: CatchUpModel.LetterState?) {
        self.row = row
        self.letter = letter
    }
}

/// What every part of the panel besides the list offers the router.
@MainActor
public protocol PanelPart: AnyObject {
    /// A command while this part (or a letter it opened) is on screen.
    /// False when it had nothing to do; for Esc, the router then goes back
    /// a step (or hides the panel).
    func handle(_ command: PanelCommand) -> Bool
    /// The action bar while this part is on screen.
    var actions: ActionSet { get }
    /// The caption while this part is on screen; nil keeps the router's.
    var caption: PanelCaption? { get }
    /// A letter this part has open on its own, if any.
    var openLetter: OpenLetter? { get }
}

/// "until 16 Dec": an until date as the window writes it. Until dates are
/// midnight UTC of the day they name, so they are formatted in UTC.
public enum UntilLabel {
    public static func string(for date: Date) -> String {
        let f = DateFormatter()
        f.timeZone = TimeZone(identifier: "UTC")
        f.locale = Locale(identifier: "en_GB")
        f.setLocalizedDateFormatFromTemplate("dMMM")
        return f.string(from: date)
    }
}

/// The list's action bar, as the prototype has it.
public enum ListActions {
    /// For the selected row of the list, or (`single`) the letter a
    /// notification opened.
    public static func set(for row: MailRow?, single: Bool) -> ActionSet {
        guard let row else { return .none }
        let pin = row.until.map { "Pin until \(UntilLabel.string(for: $0))" } ?? "Pin"
        if row.place == .junk {
            var actions = [PanelAction("Seen", key: "⌫", command: .putAway, prominent: true),
                           PanelAction("Not junk", key: "I", command: .rescue)]
            if row.canUnsubscribe { actions.append(PanelAction("Unsubscribe", key: "U", command: .unsubscribe)) }
            if !single { actions.append(PanelAction("Open", key: "Enter", command: .open)) }
            var note = "Seen junk leaves the list and is removed by itself within about 30 days."
            if !row.canUnsubscribe { note += " No trustworthy unsubscribe for this sender." }
            return ActionSet(actions, note: note)
        }
        if single {
            var actions: [PanelAction] = []
            if row.code != nil {
                actions.append(PanelAction("Copy code and put away", key: "C", command: .copyCode, prominent: true))
                actions.append(PanelAction("Put away", key: "⌫", command: .putAway))
            } else {
                actions.append(PanelAction("Put away", key: "⌫", command: .putAway, prominent: true))
            }
            actions += [PanelAction("Reply", key: "R", command: .reply), PanelAction(pin, key: "P", command: .pin),
                        PanelAction("Erase", key: "⇧⌫", command: .erase)]
            return ActionSet(actions)
        }
        var actions = [PanelAction("Put away", key: "⌫", command: .putAway, prominent: true),
                       PanelAction("Open", key: "Enter", command: .open),
                       PanelAction("Reply", key: "R", command: .reply),
                       PanelAction(pin, key: "P", command: .pin)]
        if row.code != nil { actions.append(PanelAction("Copy code", key: "C", command: .copyCode)) }
        actions.append(PanelAction("Erase", key: "⇧⌫", command: .erase))
        return ActionSet(actions)
    }
}
