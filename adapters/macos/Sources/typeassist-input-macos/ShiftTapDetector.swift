/// The isolated-Shift-tap detector, with a report of what happened to each
/// press. Pure: the event tap feeds it, so its rules are locked by
/// `adapters/macos/shift-lock`.
///
/// **The accept rule is unchanged**: Shift goes down with no Control, Option or
/// Command, nothing else happens, Shift comes up. A later Shift-down while Shift
/// is still held re-arms it, as before.
///
/// Content-free: times and fixed labels only, and nothing at all about a press
/// that touched a password / secure field.
struct ShiftTapDetector {
    /// Why a press was, or wasn't, a tap. Raw values are the wire labels.
    enum Result: String {
        case tap
        case key
        case keyRepeat = "key_repeat"
        case click
        case modifier
    }

    struct Press: Equatable {
        /// Counts reported presses, so a lost message shows as a gap.
        let seq: UInt64
        let heldMs: UInt64
        let result: Result
        /// Shift-down to whatever cancelled it. `nil` for a tap.
        let cancelledAfterMs: UInt64?
    }

    private struct Open {
        let downMs: UInt64
        var cancel: (Result, UInt64)?
        var secure: Bool
    }

    private var armed = false
    private var open: Open?
    private var reported: UInt64 = 0

    private mutating func cancel(_ why: Result, atMs: UInt64) {
        armed = false
        if open != nil, open?.cancel == nil {
            open?.cancel = (why, atMs)
        }
    }

    /// A key went down (including an auto-repeat).
    mutating func keyDown(isRepeat: Bool, secure: Bool, atMs: UInt64) {
        if secure { open?.secure = true }
        cancel(isRepeat ? .keyRepeat : .key, atMs: atMs)
    }

    /// A mouse or trackpad button went down.
    mutating func click(atMs: UInt64) {
        cancel(.click, atMs: atMs)
    }

    /// A modifier changed. `tap` is the accept signal; `press` describes a Shift
    /// press that has just ended.
    mutating func flagsChanged(
        shiftDown: Bool, otherModifiers: Bool, secure: Bool, atMs: UInt64
    ) -> (tap: Bool, press: Press?) {
        if shiftDown {
            if open == nil {
                open = Open(downMs: atMs, cancel: nil, secure: secure)
            } else if secure {
                open?.secure = true
            }
            if otherModifiers {
                cancel(.modifier, atMs: atMs)
            } else {
                armed = true
            }
            return (false, nil)
        }
        let tap = armed && !otherModifiers
        if otherModifiers { cancel(.modifier, atMs: atMs) }
        armed = false
        guard let ended = open else { return (tap, nil) }
        open = nil
        if ended.secure || secure { return (tap, nil) }
        reported += 1
        let held = atMs >= ended.downMs ? atMs - ended.downMs : 0
        // A re-armed press fired, so it is a tap whatever happened before.
        let result: Result = tap ? .tap : (ended.cancel?.0 ?? .modifier)
        let after: UInt64? = tap ? nil : ended.cancel.map { $0.1 >= ended.downMs ? $0.1 - ended.downMs : 0 }
        return (tap, Press(seq: reported, heldMs: held, result: result, cancelledAfterMs: after))
    }
}
