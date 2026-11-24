import AppKit
import SwiftUI

/// A part of the panel that is not built yet: a centred line in its place.
/// Each part's package replaces its own placeholder view.
final class PartPlaceholder: NSView {
    init(_ text: String) {
        super.init(frame: .zero)
        let host = NSHostingView(rootView: PlainMessage(text: text))
        host.safeAreaRegions = []
        host.translatesAutoresizingMaskIntoConstraints = false
        addSubview(host)
        NSLayoutConstraint.activate([
            host.centerXAnchor.constraint(equalTo: centerXAnchor),
            host.centerYAnchor.constraint(equalTo: centerYAnchor),
            host.widthAnchor.constraint(lessThanOrEqualTo: widthAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("built in code") }
}
