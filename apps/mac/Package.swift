// swift-tools-version: 6.2
//
// The Doormat Mac window. `DoormatKit` holds everything that can be tested
// without a screen (the MailCore protocol, the list model, the fake core);
// `Doormat` is the AppKit + SwiftUI executable. `build-app.sh` wraps the
// executable into Doormat.app.
import PackageDescription

let package = Package(
    name: "Doormat",
    platforms: [.macOS(.v26)],
    products: [
        .executable(name: "Doormat", targets: ["Doormat"]),
    ],
    targets: [
        .target(name: "DoormatKit"),
        .executableTarget(
            name: "Doormat",
            dependencies: ["DoormatKit"],
            linkerSettings: [.linkedFramework("Carbon")]
        ),
        .testTarget(name: "DoormatKitTests", dependencies: ["DoormatKit"]),
    ]
)
