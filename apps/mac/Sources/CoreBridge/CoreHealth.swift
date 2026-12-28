import DoormatCore

/// What the core's sync has been doing since launch, for the health line.
public struct CoreHealth: Sendable {
    public var passes, failedPasses, pushConnects, pushLosses, networkChanges, errors: UInt64

    public static func now() -> CoreHealth {
        let c = DoormatCore.healthCounters()
        return CoreHealth(passes: c.passes, failedPasses: c.failedPasses, pushConnects: c.pushConnects,
                          pushLosses: c.pushLosses, networkChanges: c.networkChanges, errors: c.errors)
    }
}
