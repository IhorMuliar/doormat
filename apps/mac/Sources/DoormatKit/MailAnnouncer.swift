import Foundation
import Observation

/// Turns the core's arrivals into banners and keeps every banner on screen
/// true to its message.
///
/// The owner handles every email at its notification when at the computer
/// (spec, "How mail actually reaches the owner"), so this is the app's main
/// surface. The rules, each tested against `InMemoryBannerCenter`:
///
/// - **One banner per message**: the sender, the subject, the first line of
///   the preview; a one-time code leads the body (`BannerRules.letter`).
///   One button: "Copy <code> and put away" for a code, else "Put away".
/// - **A batch**: one arrivals call with more than
///   `BannerRules.batchThreshold` messages not announced yet gets one
///   summary banner, which opens the list, instead of a banner each.
/// - **Announced at least once, shown exactly once.** The core delivers an
///   arrival again on later passes until it is acknowledged, and it is
///   acknowledged only once the system accepted its banner or the summary
///   it went into; so a crash, a quit, a refused banner or notifications
///   being off lose nothing, and mail is announced when permission comes,
///   while it is still eligible. Mail already in a banner or summary in this
///   run is never posted again nor counted toward the batch.
/// - **Always announced**, also while the panel is open on the list, as in
///   the prototype (`notify()` shows the banner whatever the view; clicking
///   it then selects and opens the row in the list).
/// - **Withdrawn** as soon as its message is no longer waiting (put away,
///   erased, junked, read, or gone, here or on another device): after every
///   local action and every reload the model answers which messages still
///   wait (`CatchUpModel.waiting`), and a batch goes when none of its
///   messages wait. So no banner is left whose button would act on a message
///   in another state than it shows.
/// - **Buttons run in the background**: the core puts the message away
///   only if it is still in the inbox at that instant, and the model then
///   follows as for ⌫ (so Z takes it back); a click on the banner opens the
///   letter (`onOpenLetter`) or, for a batch, the list (`onOpenList`).
/// - **Each response acts once**: a second delivery of the same response, a
///   second press, or a response to a banner already withdrawn does
///   nothing. Every notification carries the store's identity; responses
///   and leftover banners of another store are ignored, and the leftovers
///   withdrawn at launch.
///
/// Permission is asked at first launch; while notifications are off,
/// `permission.silent` is true and the panel's caption says so.
@MainActor
@Observable
public final class MailAnnouncer {
    /// The system's setting as last read; the caption shows it when silent.
    public private(set) var permission: NotificationPermission = .notDetermined

    /// A letter banner was clicked: show that letter.
    @ObservationIgnored public var onOpenLetter: (@MainActor (Int64) -> Void)?
    /// The summary banner was clicked: show the list.
    @ObservationIgnored public var onOpenList: (@MainActor () -> Void)?
    /// Measuring: one line per arrivals call, from the core's callback to the
    /// last request handed to the centre.
    @ObservationIgnored public var onMeasure: (@MainActor (String) -> Void)?

    /// What a banner on screen stands for.
    private enum Tracked: Equatable {
        /// A message, and the category it was posted with (its button).
        case letter(Int64, category: String)
        case batch([Int64])

        var messages: [Int64] {
            switch self {
            case .letter(let id, _): [id]
            case .batch(let ids): ids
            }
        }
    }

    private let model: CatchUpModel
    private let center: any BannerCenter
    private let clock: @Sendable () -> TimeInterval
    @ObservationIgnored private var tracked: [String: Tracked] = [:]
    @ObservationIgnored private var registered: Set<String> = []
    /// Messages put in a banner or summary in this run (posted or waiting
    /// for the system's answer): never posted again.
    @ObservationIgnored private var announced = RecentSet<Int64>(capacity: 4096)
    /// Banners whose response was acted on, and banners withdrawn: a later
    /// response to either does nothing.
    @ObservationIgnored private var finished = RecentSet<String>(capacity: 1024)
    /// This store's identity, put into every notification.
    @ObservationIgnored private var store: String?
    /// Work on the centre runs in order, start first.
    @ObservationIgnored private var queue: Task<Void, Never>?
    /// The first registration of the categories is done.
    @ObservationIgnored private var started = false

    public init(model: CatchUpModel, center: any BannerCenter,
                clock: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.model = model
        self.center = center
        self.clock = clock
    }

    /// Reads the store's identity, asks for permission if it was never
    /// asked, withdraws banners another store left behind and takes over
    /// this store's (so they are withdrawn when their mail is handled),
    /// registers the categories, and only then listens for responses, so a
    /// click that launched the app finds its banner known. Arrivals that
    /// come meanwhile wait for it.
    public func start() {
        model.onArrivals = { [weak self] rows, heard in self?.arrived(rows, heardAt: heard) }
        model.onMailChanged = { [weak self] in self?.recheck() }
        enqueue { [self] in
            let model = self.model
            store = await withCheckedContinuation { done in model.storeID { done.resume(returning: $0) } }
            var setting = await center.permission()
            if setting == .notDetermined { setting = await center.requestPermission() }
            permission = setting
            var foreign: [String] = []
            for (id, categoryID, storeID) in await center.delivered() {
                guard storeID == store else {
                    foreign.append(id)
                    continue
                }
                if let message = BannerRules.messageID(ofLetter: id) {
                    tracked[id] = .letter(message, category: categoryID)
                    registered.insert(categoryID)
                    announced.insert(message)
                } else if let ids = BannerRules.messageIDs(ofBatch: id) {
                    tracked[id] = .batch(ids)
                    for message in ids { announced.insert(message) }
                }
            }
            if !foreign.isEmpty { center.remove(foreign) }
            registered.formUnion([BannerRules.letterCategory, BannerRules.batchCategory])
            await center.setCategories(BannerRules.categories(for: registered))
            started = true
            center.onResponse = { [weak self] response in self?.handle(response) }
            recheck()
        }
    }

    /// Reads the setting again (the owner may have changed it in System
    /// Settings); the panel calls it each time it is shown.
    public func refreshPermission() {
        enqueue { [self] in await adopt(await center.permission()) }
    }

    /// Takes a newly read setting. The system keeps an app's categories only
    /// once it may notify (checked on macOS 26.7: before that it accepts
    /// them and reads back none), so they are registered again whenever
    /// notifications become allowed, or the next banners would lack buttons;
    /// and a pass is asked for, so mail that waited for permission is
    /// delivered again and announced at once.
    private func adopt(_ setting: NotificationPermission) async {
        guard permission != setting else { return }
        let wasAllowed = permission == .allowed
        permission = setting
        if setting == .allowed, !wasAllowed, started {
            await center.setCategories(BannerRules.categories(for: registered))
            model.checkNow()
        }
    }

    /// How many banners are being kept true to their mail.
    public var bannersTracked: Int { tracked.count }

    // MARK: Arrivals

    func arrived(_ rows: [MailRow], heardAt: TimeInterval) {
        enqueue { [self] in await announce(rows, heardAt: heardAt) }
    }

    private func announce(_ rows: [MailRow], heardAt: TimeInterval) async {
        let fresh = rows.filter { $0.place == .inbox && !$0.seen && !announced.contains($0.id) }
        onMeasure?("measure arrivals rows=\(rows.count) fresh=\(fresh.count) permission=\(permission)")
        guard !fresh.isEmpty, let store else { return }
        if permission != .allowed {
            // Turned on in System Settings since? Otherwise nothing is
            // posted or acknowledged: the core delivers it again later.
            await adopt(await center.permission())
            guard permission == .allowed else { return }
        }
        var banners: [Banner]
        if fresh.count > BannerRules.batchThreshold {
            banners = [BannerRules.batch(fresh)]
            tracked[banners[0].id] = .batch(fresh.map(\.id))
        } else {
            // Oldest first, so the newest ends on top.
            banners = fresh.reversed().map(BannerRules.letter)
            for banner in banners {
                if let id = BannerRules.messageID(ofLetter: banner.id) { tracked[banner.id] = .letter(id, category: banner.categoryID) }
            }
        }
        for i in banners.indices { banners[i].storeID = store }
        for row in fresh { announced.insert(row.id) }
        let needed = Set(banners.map(\.categoryID))
        if !needed.isSubset(of: registered) {
            // Keep only the categories of banners still on screen, plus the new.
            registered = needed.union(liveCategories()).union([BannerRules.letterCategory, BannerRules.batchCategory])
            await center.setCategories(BannerRules.categories(for: registered))
        }
        for banner in banners {
            let messages = (tracked[banner.id] ?? .batch([])).messages
            center.add(banner) { [weak self] refusal in
                guard let self else { return }
                guard let refusal else {
                    // Accepted: the core may stop delivering these.
                    return self.model.acknowledgeArrivals(messages)
                }
                // Refused: not acknowledged, so delivered and tried again later.
                self.tracked[banner.id] = nil
                for id in messages { self.announced.remove(id) }
                self.refreshPermission()
                self.onMeasure?("measure banner-refused reason=\(refusal)")
            }
        }
        onMeasure?(String(format: "measure arrival-to-request rows=%d banners=%d ms=%.3f",
                          fresh.count, banners.count, (clock() - heardAt) * 1000))
        // Read or put away while the categories were being registered?
        recheck()
    }

    /// The categories of the letter banners still on screen: their buttons
    /// must keep working, so a new registration keeps them.
    private func liveCategories() -> Set<String> {
        Set(tracked.values.compactMap { if case .letter(_, let category) = $0 { category } else { nil } })
    }

    // MARK: Withdrawal

    /// Withdraws every banner whose message no longer waits for the owner.
    public func recheck() {
        guard !tracked.isEmpty else { return }
        model.waiting(tracked.values.flatMap(\.messages)) { [weak self] answer in
            guard let self else { return }
            let gone = self.tracked.filter { $0.value.messages.allSatisfy { answer[$0] == false } }.keys.sorted()
            guard !gone.isEmpty else { return }
            for id in gone {
                self.tracked[id] = nil
                self.finished.insert(id)
            }
            self.center.remove(gone)
        }
    }

    // MARK: Responses

    /// Acts on a response once. Another store's, a repeat, or one to a
    /// banner already withdrawn does nothing (another store's banner is
    /// taken down).
    private func handle(_ response: BannerResponse) {
        let id = response.bannerID
        guard response.storeID == store else { return center.remove([id]) }
        guard !finished.contains(id) else { return }
        finished.insert(id)
        let item = tracked.removeValue(forKey: id)
        if response.kind != .dismiss { center.remove([id]) }
        switch response.kind {
        case .dismiss:
            return
        case .open:
            if let message = BannerRules.messageID(ofLetter: id) {
                onOpenLetter?(message)
            } else if item != nil || BannerRules.messageIDs(ofBatch: id) != nil {
                onOpenList?()
            }
        case .action(let action):
            guard let meaning = BannerRules.meaning(ofAction: action), meaning.putAway,
                  let message = BannerRules.messageID(ofLetter: id) else { return }
            model.putAwayFromNotification(message, copying: meaning.copying != nil)
        }
    }

    // MARK: Helpers

    private func enqueue(_ work: @escaping @MainActor () async -> Void) {
        let previous = queue
        pending += 1
        queue = Task { @MainActor in
            await previous?.value
            await work()
            pending -= 1
        }
    }

    /// No work on the centre is queued or running (tests step the worker
    /// until this holds, since queued work can wait on the worker).
    public var isIdle: Bool { pending == 0 }
    @ObservationIgnored private var pending = 0
}

/// A set that forgets its oldest members past `capacity`, for what the
/// announcer remembers over a long run.
struct RecentSet<Element: Hashable> {
    private var members: Set<Element> = []
    private var order: [Element] = []
    let capacity: Int

    init(capacity: Int) { self.capacity = capacity }

    func contains(_ element: Element) -> Bool { members.contains(element) }

    mutating func insert(_ element: Element) {
        guard members.insert(element).inserted else { return }
        order.append(element)
        if order.count > capacity { members.remove(order.removeFirst()) }
    }

    mutating func remove(_ element: Element) {
        guard members.remove(element) != nil else { return }
        order.removeAll { $0 == element }
    }
}
