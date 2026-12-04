// How the event tap reported keys BEFORE the guard tracked Backspace — copied
// from the 0.4.2 `EventTap.process`. Compiled only when a lock replays a past
// guard (`GUARD_SRC=...`), so the same cases can be run against it.
extension AcceptGuard {
    func hardwareKey(_ code: Int64, shortcut: Bool, option: Bool) {
        if shortcut || [115, 116, 119, 121, 123, 124, 125, 126].contains(code) {
            caretRelocated()
        } else if code != 53 {
            keyDown(isSpace: [49, 36, 76, 48].contains(code))
        }
    }
}
