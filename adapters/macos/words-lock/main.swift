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
func press(_ code: CGKeyCode, shift: Bool = false, char: Character? = nil) {
    requireFront()
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        e.flags = shift ? .maskShift : []
        // A real keyboard's event carries the character it produces; a capital needs it
        // spelled out or a listener reading characters sees the lowercase letter.
        if shift, let c = char { var u = Array(String(c).utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u) }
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

/// Every (role, name) in a window's accessibility tree — name = title or description.
func nodesIn(_ root: AXUIElement) -> [(String, String)] {
    var out: [(String, String)] = []
    func walk(_ e: AXUIElement, _ depth: Int) {
        if depth > 40 { return }
        let role = attr(e, kAXRoleAttribute as String) as? String ?? ""
        for a in [kAXTitleAttribute as String, kAXDescriptionAttribute as String] {
            if let t = attr(e, a) as? String, !t.isEmpty { out.append((role, t)) }
        }
        for k in kids(e) { walk(k, depth + 1) }
    }
    walk(root, 0)
    return out
}

for step in CommandLine.arguments.dropFirst(3) {
    let parts = step.split(separator: ":", maxSplits: 1).map(String.init)
    let name = parts[0], arg = parts.count > 1 ? parts[1] : ""
    switch name {
    case "type":
        for c in arg {
            let lower = Character(c.lowercased())
            guard let k = codes[lower] else { print("ABORT: no key for \(c)"); exit(2) }
            press(k, shift: c.isUppercase, char: c.isUppercase ? c : nil)
        }
    case "ret":
        press(36)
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
    case "rows":
        // What the Settings list shows right now: the pin buttons' names.
        guard let w = settingsWindow() else { print("ROWS no settings window"); break }
        let names = Array(Set(nodesIn(w).filter { $0.0 == kAXButtonRole as String && $0.1.hasPrefix("Unpin ") }.map { String($0.1.dropFirst(6)) }))
        print("ROWS \(names.sorted { $0.lowercased() < $1.lowercased() })")
    case "peek":
        // What the window holds at all: how many accessibility nodes, and which headings.
        guard let w = settingsWindow() else { print("PEEK no settings window"); break }
        let all = nodesIn(w)
        let texts = Set(all.map { $0.1 })
        print("PEEK nodes=\(all.count) settingsTitle=\(texts.contains("Settings")) wordsGroup=\(texts.contains("Words Jordan learned")) typingData=\(texts.contains("Your Typing Data")) pins=\(all.filter { $0.1.hasPrefix("Unpin ") }.count / 2)")
    case "dump":
        guard let w = settingsWindow() else { print("DUMP no settings window"); break }
        for (r, t) in nodesIn(w).prefix(60) { print("DUMP \(r) | \(t.prefix(60))") }
    case "menu":
        AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        guard let barRoot = until(8, { () -> AXUIElement? in
            guard let b = attr(app, "AXExtrasMenuBar") else { return nil }
            return kids(b as! AXUIElement).first
        }) else { print("MENU no icon"); break }
        AXUIElementPerformAction(barRoot, kAXPressAction as CFString)
        wait(0.8)
        let items = nodesIn(barRoot).filter { $0.0 == kAXMenuItemRole as String }.map { $0.1 }
        print("MENU \(items)")
        AXUIElementPerformAction(barRoot, kAXCancelAction as CFString)
    case "tray":
        AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        guard let barRoot = until(8, { () -> AXUIElement? in
            guard let b = attr(app, "AXExtrasMenuBar") else { return nil }
            return kids(b as! AXUIElement).first
        }) else { print("TRAY no icon"); exit(4) }
        AXUIElementPerformAction(barRoot, kAXPressAction as CFString)
        guard let item = until(4, { find(barRoot, role: kAXMenuItemRole, where: { $0 == arg }) }) else { print("TRAY no item \(arg)"); exit(4) }
        AXUIElementPerformAction(item, kAXPressAction as CFString)
        wait(1)
        _ = until(10, { nodesIn(settingsWindow() ?? barRoot).count > 60 ? true : nil })
        wait(1.5)
        print("TRAY pressed \(arg)")
    case "text":
        // What TextEdit actually received (its focused text area's value).
        let ed = AXUIElementCreateApplication(editPid)
        if let f = attr(ed, kAXFocusedUIElementAttribute as String), let v = attr(f as! AXUIElement, kAXValueAttribute as String) as? String {
            print("TEXT [\(v)]")
        } else { print("TEXT unreadable") }
    case "side":
        // Settings on the left, the throwaway TextEdit on the right, no overlap, both on
        // screen. Prints what the window server says, not what was asked for.
        guard let sw = settingsWindow() else { print("SIDE no settings window"); exit(4) }
        let ed = AXUIElementCreateApplication(editPid)
        guard let ew = (attr(ed, kAXWindowsAttribute) as? [AXUIElement])?.first else { print("SIDE no TextEdit window"); exit(4) }
        func put(_ w: AXUIElement, _ r: CGRect) {
            var o = r.origin, z = r.size
            if let p = AXValueCreate(.cgPoint, &o) { AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, p) }
            if let q = AXValueCreate(.cgSize, &z) { AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, q) }
        }
        let vis = NSScreen.main?.visibleFrame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
        if arg != "check" {
            let sf = frame(sw) ?? CGRect(x: 0, y: 0, width: 780, height: 600)
            put(sw, CGRect(x: 10, y: 50, width: sf.width, height: min(sf.height, vis.height - 80)))
            let ex = 10 + sf.width + 10
            put(ew, CGRect(x: ex, y: 50, width: max(380, min(560, vis.width - ex - 10)), height: 480))
            wait(1)
            AXUIElementPerformAction(sw, kAXRaiseAction as CFString); wait(0.3)
            AXUIElementPerformAction(ew, kAXRaiseAction as CFString); wait(0.5)
        }
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        func onscreen(_ pid: pid_t, _ pred: (CGRect) -> Bool) -> CGRect? {
            for w in list where (w[kCGWindowOwnerPID as String] as? Int) == Int(pid) && (w[kCGWindowLayer as String] as? Int) == 0 {
                if let b = w[kCGWindowBounds as String] as? [String: Any],
                   let x = b["X"] as? Double, let y = b["Y"] as? Double, let wd = b["Width"] as? Double, let h = b["Height"] as? Double {
                    let r = CGRect(x: x, y: y, width: wd, height: h); if pred(r) { return r }
                }
            }
            return nil
        }
        let a = onscreen(appPid) { (760...800).contains($0.width) }
        let b = onscreen(editPid) { $0.width > 300 }
        let overlap = (a != nil && b != nil) ? a!.intersection(b!) : .null
        print("SIDE settings_onscreen=\(a.map { "\($0)" } ?? "NO") textedit_onscreen=\(b.map { "\($0)" } ?? "NO") overlap_area=\(overlap.isNull ? 0 : Int(overlap.width * overlap.height)) screen=\(Int(vis.width))x\(Int(vis.height))")
    case "close":
        // The window's own close button — the app only HIDES the window.
        guard let w = settingsWindow() else { print("CLOSE no settings window"); break }
        if let b = attr(w, kAXCloseButtonAttribute as String) {
            let ok = AXUIElementPerformAction(b as! AXUIElement, kAXPressAction as CFString) == .success
            wait(1.5); print("CLOSE pressed=\(ok) window_still_listed=\(settingsWindow() != nil)")
        } else { print("CLOSE no close button") }
    case "reopen":
        AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        guard let barRoot = until(8, { () -> AXUIElement? in
            guard let b = attr(app, "AXExtrasMenuBar") else { return nil }
            return kids(b as! AXUIElement).first
        }) else { print("REOPEN no menu-bar icon"); exit(4) }
        AXUIElementPerformAction(barRoot, kAXPressAction as CFString)
        guard let entry = until(4, { find(barRoot, role: kAXMenuItemRole, where: { $0 == "Open the App" }) }) else { print("REOPEN no menu item"); exit(4) }
        AXUIElementPerformAction(entry, kAXPressAction as CFString)
        guard let w = until(8, { settingsWindow() }) else { print("REOPEN no window"); exit(4) }
        AXUIElementPerformAction(w, kAXRaiseAction as CFString)
        wait(1)
        let exposed = until(10, { nodesIn(settingsWindow() ?? w).count > 60 ? true : nil }) != nil
        print("REOPEN window_back=true web_content_exposed=\(exposed)")
    case "tab":
        guard let w = settingsWindow() else { print("TAB no settings window"); break }
        if let t = until(6, { find(w, role: kAXRadioButtonRole, where: { $0 == arg }) }) { AXUIElementPerformAction(t, kAXPressAction as CFString); wait(2.5); print("TAB \(arg) pressed") }
        else { print("TAB no \(arg) item") }
    default:
        print("ABORT: unknown step \(step)"); exit(2)
    }
}
