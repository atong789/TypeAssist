// SCREEN DRIVER — opens the real Progress screens of a throwaway copy of the app
// through macOS accessibility, reads their text and positions, and presses keys.
// No screen recording. Used by the UI locks; run through ./run.sh.
import AppKit

setvbuf(stdout, nil, _IONBF, 0)

// ---- plumbing --------------------------------------------------------------
func wait(_ s: Double) { let end = CFAbsoluteTimeGetCurrent() + s; while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.02, false) } }
/// Poll until `probe` answers or the time is up.
func until<T>(_ seconds: Double, _ probe: () -> T?) -> T? {
    let end = CFAbsoluteTimeGetCurrent() + seconds
    repeat { if let v = probe() { return v }; wait(0.15) } while CFAbsoluteTimeGetCurrent() < end
    return probe()
}
func say(_ s: String) {
    print("SAY: \(s)")
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/bin/say"); p.arguments = [s]
    try? p.run()
}

// ---- reading the screen ----------------------------------------------------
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
struct Node {
    let element: AXUIElement
    let role: String
    /// What the node says: value, title and description, whichever it has.
    let texts: [String]
    let depth: Int
}
func walk(_ root: AXUIElement, depth: Int = 0, into out: inout [Node]) {
    guard depth < 40, out.count < 4000 else { return }
    let texts = [str(root, kAXValueAttribute), str(root, kAXTitleAttribute), str(root, kAXDescriptionAttribute)].filter { !$0.isEmpty }
    out.append(Node(element: root, role: str(root, kAXRoleAttribute), texts: texts, depth: depth))
    for k in kids(root) { walk(k, depth: depth + 1, into: &out) }
}
func nodes(_ root: AXUIElement) -> [Node] { var out: [Node] = []; walk(root, into: &out); return out }
/// Every visible string in reading order, joined — for "does the screen say X".
func screenText(_ root: AXUIElement) -> String { nodes(root).flatMap { $0.texts }.joined(separator: " | ") }
/// The same with all spacing removed, for text a page splits into pieces.
func packed(_ s: String) -> String { s.replacingOccurrences(of: " | ", with: "").filter { !$0.isWhitespace } }
func find(_ root: AXUIElement, role: String? = nil, where match: (String) -> Bool) -> Node? {
    nodes(root).first { n in (role == nil || n.role == role) && n.texts.contains(where: match) }
}
func dump(_ root: AXUIElement) {
    for n in nodes(root) {
        let f = frame(n.element).map { "[\(Int($0.minX)),\(Int($0.minY)) \(Int($0.width))×\(Int($0.height))]" } ?? ""
        print("\(String(repeating: "  ", count: n.depth))\(n.role) \(f) \(n.texts.joined(separator: " · "))")
    }
}

// ---- the app under test ----------------------------------------------------
final class App {
    let process = Process()
    let log: URL
    var ax: AXUIElement!
    var pid: pid_t { process.processIdentifier }

    init(binary: String, dataDir: String, log: URL) throws {
        self.log = log
        FileManager.default.createFile(atPath: log.path, contents: nil)
        let h = try FileHandle(forWritingTo: log)
        process.executableURL = URL(fileURLWithPath: binary)
        var env = ProcessInfo.processInfo.environment
        env["TYPEASSIST_DATA_DIR"] = dataDir
        env["NO_COLOR"] = "1"
        process.environment = env
        process.standardOutput = h
        process.standardError = h
        try process.run()
        ax = AXUIElementCreateApplication(process.processIdentifier)
        AXUIElementSetMessagingTimeout(ax, 3)
    }
    var logText: String {
        let raw = (try? String(contentsOf: log, encoding: .utf8)) ?? ""
        return raw.replacingOccurrences(of: "\u{1b}\\[[0-9;]*m", with: "", options: .regularExpression)
    }
    func quit() {
        if process.isRunning { process.terminate(); _ = until(5) { process.isRunning ? nil : true } }
        if process.isRunning { kill(pid, SIGKILL) }
    }
    /// Web views only build their accessibility tree for a client that asks.
    func askForAccessibility() {
        AXUIElementSetAttributeValue(ax, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        AXUIElementSetAttributeValue(ax, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
    }
    var windows: [AXUIElement] { (attr(ax, kAXWindowsAttribute) as? [AXUIElement]) ?? [] }
    func window(width: ClosedRange<CGFloat>) -> AXUIElement? {
        windows.first { w in frame(w).map { width.contains($0.width) } ?? false }
    }
    /// Open the menu-bar menu and choose an item, the way a person would.
    /// What the menu-bar icon itself tells accessibility (its picture can't be read).
    func statusItem() -> String {
        guard let b = attr(ax, "AXExtrasMenuBar"), let bar = kids(b as! AXUIElement).first else { return "not found" }
        return [kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute].map { "\($0)=\"\(str(bar, $0))\"" }.joined(separator: " ")
    }
    func menu(_ item: String) -> Bool {
        guard let bar = until(8, { () -> AXUIElement? in
            guard let b = attr(self.ax, "AXExtrasMenuBar") else { return nil }
            return kids(b as! AXUIElement).first
        }) else { print("no menu-bar icon found"); return false }
        AXUIElementPerformAction(bar, kAXPressAction as CFString)
        guard let entry = until(4, { find(bar, role: kAXMenuItemRole, where: { $0 == item })?.element }) else {
            print("menu item \(item) not found: \(screenText(bar))"); return false
        }
        return AXUIElementPerformAction(entry, kAXPressAction as CFString) == .success
    }
    func key(_ code: CGKeyCode, _ char: String? = nil) {
        let source = CGEventSource(stateID: .privateState)
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
            e.flags = []
            if let c = char { var u = Array(c.utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u) }
            e.postToPid(pid)
        }
        wait(0.5)
    }
    func press(_ n: Node) -> Bool {
        let ok = AXUIElementPerformAction(n.element, kAXPressAction as CFString) == .success
        wait(0.6)
        return ok
    }
}

// ---- made-up data ----------------------------------------------------------
/// Numbers chosen so each one on screen can only have come from here.
func writeFixture(_ dir: URL, broken: String) throws {
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let ms = Int(Date().timeIntervalSince1970 * 1000)
    let f = DateFormatter(); f.dateFormat = "yyyy-MM-dd"; f.locale = Locale(identifier: "en_US_POSIX")
    func day(_ back: Int) -> String { f.string(from: Calendar.current.date(byAdding: .day, value: -back, to: Date())!) }
    func put(_ name: String, _ o: Any) throws { try JSONSerialization.data(withJSONObject: o).write(to: dir.appendingPathComponent(name)) }
    // Counted the current way for a month — except in the pass where counting
    // "changed today", when nothing may be compared.
    try put("data_version.json", ["version": 1, "migrated_ms": broken == "recent" ? ms : ms - 30 * 86_400_000])
    var dists: [String: Any] = [:]
    for k in "abcdefghijklmnopqrstuvwxyz" {
        dists[String(k)] = ["correct_count": 400.0, "incorrect": [String: Double](), "last_update": ms]
    }
    try put("motor_map.json", ["version": 2, "dists": dists, "last_now": ms, "total_observations": 10400])
    func pattern(_ typed: String, _ target: String, _ count: Double) -> [String: Any] {
        ["typed": typed, "target": target, "count": count, "last_update": ms, "consecutive_undos": 0]
    }
    var patterns = [pattern("teh", "the", 30), pattern("freind", "friend", 25)]   // letter order: e+h, i+e
    if broken != "pattern" { patterns.append(pattern("wprd", "word", 20)) }
    try put("word_patterns.json", ["version": 1, "patterns": patterns, "last_now": ms, "total_observations": 75])
    func row(_ back: Int, _ words: Int, _ coord: Int, _ precis: Int) -> [String: Any] {
        ["date": day(back), "words": words, "slips": coord + precis, "coord": coord, "precis": precis]
    }
    // This week (today and six days back): 6,501 words, 65 letter-order and 330
    // other slips → 94%, 99.0%, 94.9%; today alone is 1,101 words.
    var days = [row(0, broken == "words" ? 1102 : 1101, 11, 60)]
    for back in 1...5 { days.append(row(back, 900, 9, 45)) }
    // A far worse day just outside both weeks. Moved inside, every number shifts.
    days.append(broken == "window" ? row(6, 500, 200, 200) : row(6, 900, 9, 45))
    // The week before: twice the other slips (this week is clearly better), except
    // in the steady pass, where the two weeks are alike and nothing may be claimed.
    let alike = broken == "steady" || broken == "claim"
    for back in 7...13 { days.append(row(back, 900, 9, alike ? 45 : 90)) }
    days.append(row(14, 500, 200, 200))
    try put("progress_snapshots.json", ["version": 1, "days": days.reversed() as [[String: Any]]])
}

// ---- the lock --------------------------------------------------------------
var failures = 0
func check(_ ok: Bool, _ what: String, _ detail: @autoclosure () -> String = "") {
    print("\(ok ? "ok  " : "FAIL") \(what)\(ok ? "" : " — \(detail())")")
    if !ok { failures += 1 }
}

let args = CommandLine.arguments
guard args.count >= 4 else { print("usage: driver APP_BINARY WORK_DIR MODE"); exit(2) }
let binary = args[1], work = URL(fileURLWithPath: args[2]), mode = args[3]
guard AXIsProcessTrusted() else { print("PRECONDITION: this Terminal needs Accessibility"); exit(2) }

let dataDir = work.appendingPathComponent("data-\(mode)")
try writeFixture(dataDir, broken: mode)
let app = try App(binary: binary, dataDir: dataDir.path, log: work.appendingPathComponent("app-\(mode).log"))
func finish(_ code: Int32) -> Never { app.quit(); exit(code) }

// Never drive anything until the log proves this is the sandboxed copy.
guard until(20, { app.logText.contains("capture health -> Live") ? true : nil }) != nil else {
    print(app.logText.suffix(2000)); print("PRECONDITION: the test app never came up"); finish(2)
}
guard app.logText.contains("MOTOR_MAP_LOADED"), app.logText.contains(dataDir.lastPathComponent),
      !app.logText.contains(NSHomeDirectory() + "/.typeassist/") else {
    print("PRECONDITION: the test app is not on the made-up data — stopping"); finish(2)
}
check(app.logText.contains("LOGIN_ITEM default outcome=Ineligible"), "test copy leaves Open at Login alone")
app.askForAccessibility()

if mode == "probe" { print("menu-bar icon says: \(app.statusItem())") }

// -- the dropdown ------------------------------------------------------------
guard app.menu("Progress") else { check(false, "menu-bar ▸ Progress opens"); finish(1) }
guard let panel = until(8, { app.window(width: 380...420) }) else {
    check(false, "the dropdown window appears", "windows: \(app.windows.compactMap(frame))"); finish(1)
}
check(true, "menu-bar ▸ Progress opens the dropdown")
// Wait for the glance; any panel text at all proves the web view can be read.
_ = until(10, { screenText(panel).contains("Accuracy") ? true : nil })
let readable = screenText(panel).contains("Progress |") || screenText(panel).contains("Accuracy")
if mode == "probe" { wait(1); dump(panel) }
guard readable else {
    print("tree:"); dump(panel)
    print("UI LOCK: CANNOT DRIVE — the web view's content is not readable through accessibility"); finish(3)
}
let size = frame(panel)!.size
check(size.width == 400 && abs(size.height - 600) <= 1, "dropdown is 400×600", "\(size)")
func text(_ w: AXUIElement) -> String { packed(screenText(w)) }
func says(_ s: String) -> Bool { until(4, { text(panel).contains(packed(s)) ? true : nil }) != nil }
/// The static text that says exactly this, and where it is.
func place(_ s: String) -> CGRect? { find(panel, role: kAXStaticTextRole, where: { $0 == s }).flatMap { frame($0.element) } }
let dates = DateFormatter(); dates.dateFormat = "EEEE, d MMMM"
check(says("Progress") && says(dates.string(from: Date())), "header: Progress and today's date", screenText(panel))
if mode == "steady" {
    check(says("Here’s your week") && says("Your last seven days of typing, just as they went."),
          "two alike weeks: the plain headline", screenText(panel))
    check(!text(panel).contains(packed("coming back")) && !text(panel).contains("Fewer"),
          "...and nothing is compared", screenText(panel))
} else {
    check(says("Your hands are coming back") && says("Fewer of your words needed a correction than the week before."),
          "a clearly better week: the headline and its comparison", screenText(panel))
}
check(says("Accuracy") && place("94%") != nil, "hero: accuracy 94%", screenText(panel))
check(says("words with no corrected slip · last 7 days"), "the hero says what it counts")
check(says("Coordination") && place("99.0%") != nil && says("words with no letter-order slip"), "coordination as accuracy, with what it counts", screenText(panel))
check(says("Precision") && place("94.9%") != nil && says("words with no wrong, extra or missing letter"), "precision as accuracy, with what it counts", screenText(panel))
check(says("1,101") && says("words so far today"), "today's words", screenText(panel))
check(says("See your full progress →") && says("your keys, and the words behind them, in the app."), "the doorway and its line", screenText(panel))

let gone = ["Statistics", "Impact", "Slip rate", "Words — last 7 days", "per-key", "top 5", "press 1 / 2"]
let still = gone.filter { text(panel).contains(packed($0)) }
check(still.isEmpty && !nodes(panel).contains { ["AXTabGroup", "AXRadioButton", "AXCheckBox"].contains($0.role) },
      "tabs, bars, sparklines, keyboard and top-5 list are gone", "\(still)")
let early = ["insight", "speed", "words a minute", "WPM"]
check(early.allSatisfy { !screenText(panel).localizedCaseInsensitiveContains($0) }, "nothing from later sub-builds", screenText(panel))

let window = frame(panel)!
let outside = nodes(panel).filter { n in !n.texts.isEmpty && (frame(n.element).map { !window.insetBy(dx: -1, dy: -1).contains($0) } ?? false) }
check(outside.isEmpty, "everything is inside the window — nothing to scroll", "\(outside.map { $0.texts })")
check(!nodes(panel).contains { $0.role == "AXScrollBar" }, "no scroll bar")
if let h = place("Accuracy"), let big = place("94%"), let counted = place("words with no corrected slip · last 7 days"),
   let c = place("Coordination"), let pr = place("Precision"),
   let t = find(panel, role: kAXStaticTextRole, where: { $0.hasPrefix("1,101") }).flatMap({ frame($0.element) }),
   let door = find(panel, role: kAXButtonRole, where: { $0.contains("See your full progress") }).flatMap({ frame($0.element) }) {
    check(h.minY < big.minY && big.minY < c.minY && c.minY < pr.minY && pr.minY < t.minY && t.maxY <= door.minY,
          "top to bottom: accuracy, coordination, precision, words, doorway")
    check(c.minY - counted.maxY >= 80, "room is kept under the hero for the insight sentence", "\(c.minY - counted.maxY)")
    check(big.height >= 60, "the hero number is large", "\(big)")
    check(window.maxY - door.maxY <= 30 && door.height >= 44, "the doorway sits at the bottom and is a large target", "\(door)")
} else {
    let missing = ["Accuracy", "94%", "words with no corrected slip · last 7 days", "Coordination", "Precision"].filter { place($0) == nil }
    check(false, "the pieces can be located", "not found: \(missing) · static texts: \(nodes(panel).filter { $0.role == kAXStaticTextRole }.map { $0.texts })")
}

/// What holds keyboard focus, by what it says.
func focused() -> String {
    guard let f = attr(app.ax, kAXFocusedUIElementAttribute) else { return "" }
    let e = f as! AXUIElement
    return [str(e, kAXRoleAttribute), str(e, kAXTitleAttribute), str(e, kAXDescriptionAttribute)].joined(separator: " ")
}
func focusIs(_ s: String) -> Bool { until(3, { focused().contains(s) ? true : nil }) != nil }
func closed() -> Bool { until(4, { app.window(width: 380...420) == nil ? true : nil }) != nil }
func reopen() -> AXUIElement? { app.menu("Progress") ? until(8, { app.window(width: 380...420) }) : nil }
check(nodes(panel).filter { $0.role == kAXButtonRole }.count == 2, "two controls: close and the doorway")
check(focusIs("See your full progress"), "on open, focus is on the doorway", focused())
app.key(48)
check(focusIs("Close progress"), "Tab moves to close", focused())
app.key(48)
check(focusIs("See your full progress"), "Tab again returns: focus stays inside", focused())
app.key(53)
check(closed(), "Esc closes the dropdown")
if reopen() != nil {
    _ = focusIs("See your full progress"); app.key(48)
    app.key(49, " ")
    check(closed(), "Space on close closes it")
} else { check(false, "the dropdown reopens") }

// -- the doorway and the app window ------------------------------------------
guard reopen() != nil else { check(false, "the dropdown reopens"); finish(1) }
_ = focusIs("See your full progress")
app.key(36, "\r")
guard let main = until(8, { app.window(width: 760...800) }) else {
    check(false, "Return on the doorway opens the app window", "\(app.windows.compactMap(frame))"); finish(1)
}
if mode == "probe" { wait(1.5); dump(main) }
check(true, "Return on the doorway opens the app window")
check(closed(), "...and the dropdown closes")
// A map key is a toggle to accessibility (AXCheckBox), not a plain button.
func mapKey(_ letter: String) -> Node? { find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("\(letter) — ") }) }
let letters = "qwertyuiopasdfghjklzxcvbnm".map(String.init)
_ = until(8, { mapKey("q") })
let frames = letters.compactMap { mapKey($0).flatMap { frame($0.element) } }
check(frames.count == 26, "all 26 keys of the map are read with positions", "\(frames.count)")
if frames.count == 26, let w = frame(main) {
    check(frames.allSatisfy { w.contains($0) }, "every key is inside the window")
    let q = frames[0], ww = frames[1], a = frames[10], z = frames[19]
    check(q.minX < ww.minX && q.minY < a.minY && a.minY < z.minY, "key positions read as a keyboard", "\(q) \(ww) \(a) \(z)")
}
func rows() -> String { packed(screenText(main)) }
func shows(_ s: String) -> Bool { until(4, { rows().contains(packed(s)) ? true : nil }) != nil }
check(shows("tehcorrectedtothe") && shows("freindcorrectedtofriend"), "both letter-order words are listed at first", screenText(main))
if let k = mapKey("h") {
    check(app.press(k), "a key can be pressed")
    check(shows("The h key"), "pressing h picks the h key", screenText(main))
    check(shows("tehcorrectedtothe") && !rows().contains("freind"), "only the words behind h are listed", screenText(main))
} else { check(false, "the h key is found", screenText(main)) }
if let lens = find(main, role: kAXRadioButtonRole, where: { $0 == "Precision" }), app.press(lens), let k = mapKey("o") {
    _ = app.press(k)
    check(shows("wprdcorrectedtoword") && !rows().contains("tehcorrected"), "the Precision lens lists the made-up wrong-key word under o", screenText(main))
} else { check(false, "the Precision lens and the o key can be pressed", screenText(main)) }

print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
finish(failures == 0 ? 0 : 1)
