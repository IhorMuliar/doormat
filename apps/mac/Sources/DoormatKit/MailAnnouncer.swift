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
///   Buttons: "Put away", and for a code "Copy <code> and put away" first.
/// - **A batch**: one arrivals call with more than
///   `BannerRules.batchThreshold` messages gets one summary banner, which
///   opens the list, instead of a banner each.
/// - **Always announced**, also while the panel is open on the list, as in
///   the prototype (`notify()` shows the banner whatever the view; clicking
///   it then selects and opens the row in the list).
/// - **Withdrawn** as soon as its message is no longer waiting (put away,
///   erased, junked, read, or gone, here or on another device): after every
///   local action and every reload the model answers which messages still
///   wait (`CatchUpModel.waiting`), and a batch goes when none of its
///   messages wait. So no banner is left whose button would act on a message
///   in another state than it shows.
/// - **Buttons run in the background** through the model's put-away path,
///   the same as ⌫ (so Z takes it back); a click on the banner opens the
///   letter (`onOpenLetter`) or, for a batch, the list (`onOpenList`).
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
        /// A message, and the category it was posted with (its buttons).
        case letter(Int64, category: String)
        case batch([Int64])
    }

    private let model: CatchUpModel
    private let center: any BannerCenter
    private let clock: @Sendable () -> TimeInterval
    @ObservationIgnored private var tracked: [String: Tracked] = [:]
    @ObservationIgnored private var registered: Set<String> = []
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

    /// Asks for permission if it was never asked, takes over the banners the
    /// system still holds from before a restart (so they are withdrawn when
    /// their mail is handled), registers the categories, and starts
    /// listening. Arrivals that come meanwhile wait for it.
    public func start() {
        model.onArrivals = { [weak self] rows, heard in self?.arrived(rows, heardAt: heard) }
        model.onMailChanged = { [weak self] in self?.recheck() }
        center.onResponse = { [weak self] response in self?.handle(response) }
        enqueue { [self] in
            var setting = await center.permission()
            if setting == .notDetermined { setting = await center.requestPermission() }
            permission = setting
            for (id, categoryID) in await center.delivered() {
                if let message = BannerRules.messageID(ofLetter: id) {
                    tracked[id] = .letter(message, category: categoryID)
                    registered.insert(categoryID)
                } else if let ids = BannerRules.messageIDs(ofBatch: id) {
                    tracked[id] = .batch(ids)
                }
            }
            registered.formUnion([BannerRules.letterCategory, BannerRules.batchCategory])
            await center.setCategories(BannerRules.categories(for: registered))
            started = true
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
    /// notifications become allowed, or the next banners would lack buttons.
    private func adopt(_ setting: NotificationPermission) async {
        guard permission != setting else { return }
        let wasAllowed = permission == .allowed
        permission = setting
        if setting == .allowed, !wasAllowed, started {
            await center.setCategories(BannerRules.categories(for: registered))
        }
    }

    /// How many banners are being kept true to their mail.
    public var bannersTracked: Int { tracked.count }

    // MARK: Arrivals

    func arrived(_ rows: [MailRow], heardAt: TimeInterval) {
        enqueue { [self] in await announce(rows, heardAt: heardAt) }
    }

    private func announce(_ rows: [MailRow], heardAt: TimeInterval) async {
        let fresh = rows.filter { $0.place == .inbox && !$0.seen && tracked[BannerRules.letterID($0.id)] == nil }
        onMeasure?("measure arrivals rows=\(rows.count) fresh=\(fresh.count) permission=\(permission)")
        guard !fresh.isEmpty else { return }
        if permission.silent {
            // Turned back on in System Settings since? Then announce.
            await adopt(await center.permission())
            guard !permission.silent else { return }
        }
        let banners: [Banner]
        if fresh.count > BannerRules.batchThreshold {
            let summary = BannerRules.batch(fresh)
            tracked[summary.id] = .batch(fresh.map(\.id))
            banners = [summary]
        } else {
            // Oldest first, so the newest ends on top.
            banners = fresh.reversed().map(BannerRules.letter)
            for banner in banners {
                if let id = BannerRules.messageID(ofLetter: banner.id) { tracked[banner.id] = .letter(id, category: banner.categoryID) }
            }
        }
        let needed = Set(banners.map(\.categoryID))
        if !needed.isSubset(of: registered) {
            // Keep only the categories of banners still on screen, plus the new.
            registered = needed.union(liveCategories()).union([BannerRules.letterCategory, BannerRules.batchCategory])
            await center.setCategories(BannerRules.categories(for: registered))
        }
        for banner in banners {
            center.add(banner) { [weak self] reason in
                guard let self else { return }
                self.tracked[banner.id] = nil
                self.refreshPermission()
                self.onMeasure?("measure banner-refused reason=\(reason)")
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
        var ids: [Int64] = []
        for item in tracked.values {
            switch item {
            case .letter(let id, _): ids.append(id)
            case .batch(let batch): ids += batch
            }
        }
        model.waiting(ids) { [weak self] answer in
            guard let self else { return }
            var gone: [String] = []
            for (bannerID, item) in self.tracked {
                switch item {
                case .letter(let id, _):
                    if answer[id] == false { gone.append(bannerID) }
                case .batch(let batch):
                    if batch.allSatisfy({ answer[$0] == false }) { gone.append(bannerID) }
                }
            }
            guard !gone.isEmpty else { return }
            for id in gone { self.tracked[id] = nil }
            self.center.remove(gone.sorted())
        }
    }

    // MARK: Responses

    private func handle(_ response: BannerResponse) {
        let item = tracked.removeValue(forKey: response.bannerID)
        if response.kind != .dismiss { center.remove([response.bannerID]) }
        switch response.kind {
        case .dismiss:
            return
        case .open:
            if let id = BannerRules.messageID(ofLetter: response.bannerID) {
                onOpenLetter?(id)
            } else if item != nil || BannerRules.messageIDs(ofBatch: response.bannerID) != nil {
                onOpenList?()
            }
        case .action(let action):
            guard let meaning = BannerRules.meaning(ofAction: action), meaning.putAway,
                  let id = BannerRules.messageID(ofLetter: response.bannerID) else { return }
            model.putAwayFromNotification(id, copying: meaning.copying)
        }
    }

    // MARK: Helpers

    private func enqueue(_ work: @escaping @MainActor () async -> Void) {
        let previous = queue
        queue = Task { @MainActor in
            await previous?.value
            await work()
        }
    }

    /// Waits until all queued work on the centre is done (tests).
    public func settle() async {
        while let current = queue {
            await current.value
            if queue == current { break }
        }
    }
}
