// Words lock driver — the real app and real helper: types REAL key events at the
// session level into a throwaway TextEdit, opens Settings through the menu bar, and
// presses a "Remove … from your words" button. Run via ./run.sh — never directly.
//
// Safety: before EVERY key it checks that the throwaway TextEdit is the frontmost
// app and aborts if not, so keys can never reach another app. No screen recording:
// accessibility text and window frames only.
//
//   driver <textedit-pid> <app-pid> <step>...
//   steps:  type:<letters and spaces>   del:<n>   wait:<seconds>   cues
//           settings   remove:<word> (presses "Unpin <word>")   undo
import AppKit

setvbuf(stdout, nil, _IONBF, 0)
let editPid = pid_t(CommandLine.arguments[1])!
let appPid = pid_t(CommandLine.arguments[2])!
func wait(_ s: Double) {
    let end = CFAbsoluteTimeGetCurrent() + s
    while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.01, false) }
}
func until<T>(_ seconds: Double, _ probe: () -> T?) -> T? {
    let end = CFAbsoluteTimeGetCurrent() + seconds
    repeat { if let v = probe() { return v }; wait(0.15) } while CFAbsoluteTimeGetCurrent() < end
    return probe()
}
let codes: [Character: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "o": 31, "u": 32,
    "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46, " ": 49,
]
let source = CGEventSource(stateID: .hidSystemState)

// ---- accessibility ------------------------------------------------------------
func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}
func str(_ e: AXUIElement, _ name: String) -> String { (attr(e, name) as? String) ?? "" }
func kids(_ e: AXUIElement) -> [AXUIElement] { (attr(e, kAXChildrenAttribute) as? [AXUIElement]) ?? [] }
func frame(_ e: AXUIElement) -> CGRect? {
    guard let p = attr(e, kAXPositionAttribute), let s = attr(e, kAXSizeAttribute) else { return nil }
    var o = CGPoint.zero; var z = CGSize.zero
    guard AXValueGetValue(p as! AXValue, .cgPoint, &o), AXValueGetValue(s as! AXValue, .cgSize, &z) else { return nil }
    return CGRect(origin: o, size: z)
}
func walk(_ e: AXUIElement, depth: Int = 0, into out: inout [AXUIElement]) {
    guard depth < 40, out.count < 4000 else { return }
    out.append(e)
    for k in kids(e) { walk(k, depth: depth + 1, into: &out) }
}
func nodes(_ e: AXUIElement) -> [AXUIElement] { var o: [AXUIElement] = []; walk(e, into: &o); return o }
func texts(_ e: AXUIElement) -> [String] {
    [str(e, kAXValueAttribute), str(e, kAXTitleAttribute), str(e, kAXDescriptionAttribute)].filter { !$0.isEmpty }
}
func find(_ root: AXUIElement, role: String, where match: (String) -> Bool) -> AXUIElement? {
    nodes(root).first { str($0, kAXRoleAttribute) == role && texts($0).contains(where: match) }
}
let app = AXUIElementCreateApplication(appPid)
AXUIElementSetMessagingTimeout(app, 3)

func requireFront() {
    if let a = NSRunningApplication(processIdentifier: editPid), !a.isActive {
        a.activate(options: [.activateIgnoringOtherApps])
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
        if down { wait(0.06) }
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
func settingsWindow() -> AXUIElement? {
    (attr(app, kAXWindowsAttribute) as? [AXUIElement] ?? []).first { w in frame(w).map { (760...800).contains($0.width) } ?? false }
}

for step in CommandLine.arguments.dropFirst(3) {
    let parts = step.split(separator: ":", maxSplits: 1).map(String.init)
    let name = parts[0], arg = parts.count > 1 ? parts[1] : ""
    switch name {
    case "type":
        for c in arg { guard let k = codes[c] else { print("ABORT: no key for \(c)"); exit(2) }; press(k) }
    case "del":
        for _ in 0..<(Int(arg) ?? 0) { press(51) }
    case "wait":
        wait(Double(arg) ?? 1)
    case "cues":
        print("CUES \(cueWindows())")
    case "settings":
        // Web views only build their accessibility tree for a client that asks.
        AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        guard let barRoot = until(8, { () -> AXUIElement? in
            guard let b = attr(app, "AXExtrasMenuBar") else { return nil }
            return kids(b as! AXUIElement).first
        }) else { print("SETTINGS no menu-bar icon"); exit(4) }
        AXUIElementPerformAction(barRoot, kAXPressAction as CFString)
        guard let entry = until(4, { find(barRoot, role: kAXMenuItemRole, where: { $0 == "Open the App" }) }) else { print("SETTINGS no menu item"); exit(4) }
        AXUIElementPerformAction(entry, kAXPressAction as CFString)
        guard let w = until(8, { settingsWindow() }) else { print("SETTINGS no window"); exit(4) }
        AXUIElementPerformAction(w, kAXRaiseAction as CFString)
        wait(1)
        if let t = until(6, { find(w, role: kAXRadioButtonRole, where: { $0 == "Settings" }) }) { AXUIElementPerformAction(t, kAXPressAction as CFString) }
        wait(1.5)
        print("SETTINGS open")
    case "undo":
        guard let w = settingsWindow() else { print("UNDO no settings window"); exit(4) }
        guard let b = until(6, { find(w, role: kAXButtonRole, where: { $0 == "Undo" }) }) else { print("UNDO no button"); exit(5) }
        let ok = AXUIElementPerformAction(b, kAXPressAction as CFString) == .success
        wait(1.5)
        print("UNDO pressed=\(ok)")
    case "remove":
        guard let w = settingsWindow() else { print("REMOVE no settings window"); exit(4) }
        let label = "Unpin \(arg)"
        guard let b = until(6, { find(w, role: kAXButtonRole, where: { $0 == label }) }) else { print("REMOVE no button \"\(label)\""); exit(5) }
        let ok = AXUIElementPerformAction(b, kAXPressAction as CFString) == .success
        wait(1.5)
        print("REMOVE pressed=\(ok)")
    default:
        print("ABORT: unknown step \(step)"); exit(2)
    }
}
