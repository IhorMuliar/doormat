// swift-tools-version: 6.2
//
// The Doormat Mac window.
//
// - `DoormatKit`: everything testable without a screen or the Rust core (the
//   MailCore protocol, the list model, the fake core).
// - `CoreBridge`: the adapter from the generated Rust core to MailCore.
// - `Doormat`: the AppKit + SwiftUI executable.
//
// The Rust core is the local package `Generated/DoormatCore`, made by
// `./build-core.sh` (git-ignored). `./build-app.sh` builds it first and wraps
// the executable into Doormat.app.
import Foundation
import PackageDescription

let core = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("Generated/DoormatCore/Package.swift").path
guard FileManager.default.fileExists(atPath: core) else {
    fatalError("The Rust core's Swift package is missing: run ./build-core.sh (or ./build-app.sh, which runs it) first.")
}

let package = Package(
    name: "Doormat",
    platforms: [.macOS(.v26)],
    products: [
        .executable(name: "Doormat", targets: ["Doormat"]),
    ],
    dependencies: [
        .package(path: "Generated/DoormatCore"),
    ],
    targets: [
        .target(name: "DoormatKit"),
        .target(
            name: "CoreBridge",
            dependencies: ["DoormatKit", .product(name: "DoormatCore", package: "DoormatCore")]
        ),
        .executableTarget(
            name: "Doormat",
            dependencies: ["DoormatKit", "CoreBridge"],
            linkerSettings: [.linkedFramework("Carbon")]
        ),
        .testTarget(name: "DoormatKitTests", dependencies: ["DoormatKit"]),
        .testTarget(name: "CoreBridgeTests", dependencies: ["CoreBridge", "DoormatKit"]),
        .testTarget(name: "DoormatTests", dependencies: ["Doormat", "DoormatKit"]),
    ]
)
