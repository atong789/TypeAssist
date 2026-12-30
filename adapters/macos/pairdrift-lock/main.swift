// Pair-drift offer lock driver — types REAL key events at the session level into a
// throwaway TextEdit so the real helper's event tap sees them, taps Shift the way a
// person does, reads the throwaway TextEdit's own text, and counts the app's visible
// bubble-sized windows. Run via ./run.sh — never directly.
//
// Safety: before EVERY key it checks that TextEdit (the throwaway instance) is
// the frontmost app and aborts if not, so a stray focus change can never send
// these keys into another app. No screen recording: window frames only.
//
//   driver <textedit-pid> <app-pid> <step>...
//   steps:  type:<letters and spaces>   burst:<keys, ~3 ms apart>   del:<n>   wait:<seconds>
//           cues   shift   ret   clear   text  (`clear` sets the field through Accessibility, which
//           the helper's word-start memory does not see: use `ret` between phases)
import AppKit

setvbuf(stdout, nil, _IONBF, 0)
let editPid = pid_t(CommandLine.arguments[1])!
let appPid = pid_t(CommandLine.arguments[2])!
func wait(_ s: Double) {
    let end = CFAbsoluteTimeGetCurrent() + s
    while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.01, false) }
}
let codes: [Character: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "o": 31, "u": 32,
    "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46, " ": 49,
]
let source = CGEventSource(stateID: .hidSystemState)

func requireFront() {
    if let app = NSRunningApplication(processIdentifier: editPid), !app.isActive {
        app.activate(options: [.activateIgnoringOtherApps])
        wait(0.4)
    }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    guard front == editPid else {
        print("ABORT: the throwaway TextEdit is not frontmost (\(front.map(String.init) ?? "none")) — no key sent")
        exit(3)
    }
}
func press(_ code: CGKeyCode) {
    requireFront()
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        e.flags = []
        e.post(tap: .cgSessionEventTap)
        if down { wait(0.06) } // a real dwell, so the capture sees motor evidence
    }
    wait(0.13)
}
func cueWindows() -> Int {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    return list.filter { w in
        guard (w[kCGWindowOwnerPID as String] as? Int) == Int(appPid),
              let b = w[kCGWindowBounds as String] as? [String: Any],
              let width = b["Width"] as? Double, let height = b["Height"] as? Double else { return false }
        return (250...400).contains(width) && (80...160).contains(height)
    }.count
}

/// One Shift tap, as the helper's detector sees a person's: Shift down alone, held a
/// moment, up. Posted to the session like every other key.
func shiftTap() {
    requireFront()
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: 56, keyDown: down)!
        e.type = .flagsChanged
        e.flags = down ? .maskShift : []
        e.post(tap: .cgSessionEventTap)
        wait(down ? 0.09 : 0.1)
    }
}
func axString(_ e: AXUIElement, _ a: String) -> String? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, a as CFString, &v) == .success ? v as? String : nil
}
func textArea(_ e: AXUIElement, depth: Int = 0) -> AXUIElement? {
    if axString(e, kAXRoleAttribute as String) == "AXTextArea" { return e }
    guard depth < 8 else { return nil }
    var kids: CFTypeRef?
    guard AXUIElementCopyAttributeValue(e, kAXChildrenAttribute as CFString, &kids) == .success, let list = kids as? [AXUIElement] else { return nil }
    for k in list { if let t = textArea(k, depth: depth + 1) { return t } }
    return nil
}
func field() -> AXUIElement? { textArea(AXUIElementCreateApplication(editPid)) }
/// Fast keys with almost no dwell: a word's boundary and the next key land a few
/// milliseconds apart, closer than the worker can answer.
func burst(_ keys: String) {
    requireFront()
    for c in keys {
        guard let k = codes[c] else { print("ABORT: no key for \(c)"); exit(2) }
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: source, virtualKey: k, keyDown: down)!
            e.flags = []
            e.post(tap: .cgSessionEventTap)
            wait(0.003)
        }
    }
    wait(0.13)
}

for step in CommandLine.arguments.dropFirst(3) {
    let (name, arg) = step.contains(":") ? (String(step.split(separator: ":", maxSplits: 1)[0]), String(step.split(separator: ":", maxSplits: 1).last ?? "")) : (step, "")
    switch name {
    case "type":
        for c in arg { guard let k = codes[c] else { print("ABORT: no key for \(c)"); exit(2) }; press(k) }
    case "del":
        for _ in 0..<(Int(arg) ?? 0) { press(51) }
    case "wait":
        wait(Double(arg) ?? 1)
    case "cues":
        print("CUES \(cueWindows())")
    case "shift":
        shiftTap()
    case "burst":
        burst(arg)
    case "ret":
        press(36)
    case "clear":
        if let f = field() { AXUIElementSetAttributeValue(f, kAXValueAttribute as CFString, "" as CFString) } else { print("ABORT: no text area"); exit(2) }
        wait(0.3)
    case "text":
        print("TEXT [\((field().flatMap { axString($0, kAXValueAttribute as String) } ?? "<none>").replacingOccurrences(of: "\n", with: "|"))]")
    default:
        print("ABORT: unknown step \(step)"); exit(2)
    }
}
