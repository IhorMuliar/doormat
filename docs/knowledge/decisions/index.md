# decisions

* [Doormat is a Rust core with a native AppKit window on the Mac](stack.md) - Sync, storage and search live in one Rust core shared by every device and the relay; the Mac window is a native AppKit panel with SwiftUI contents, not a GPU renderer of our own, because custom drawing gains no visible speed for this window and costs memory, text handling and the iPhone.
