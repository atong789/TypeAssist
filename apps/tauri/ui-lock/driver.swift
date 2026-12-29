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
    /// What each entry of the menu-bar menu tells accessibility, then close it.
    func menuEntries() -> [[String]] {
        guard let b = attr(ax, "AXExtrasMenuBar"), let bar = kids(b as! AXUIElement).first else { return [] }
        AXUIElementPerformAction(bar, kAXPressAction as CFString)
        let found = until(4, { () -> [[String]]? in
            let items = nodes(bar).filter { $0.role == kAXMenuItemRole }.map { n in
                [kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute, "AXMenuItemMarkChar"].map { str(n.element, $0) } }
            return items.isEmpty ? nil : items
        }) ?? []
        if let open = kids(bar).first { AXUIElementPerformAction(open, kAXCancelAction as CFString) }
        wait(0.6)
        return found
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
    func key(_ code: CGKeyCode, _ char: String? = nil, shift: Bool = false) {
        let source = CGEventSource(stateID: .privateState)
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
            e.flags = shift ? .maskShift : []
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

// ---- the speed numbers -------------------------------------------------------
/// Each pass: which made-up data it runs on, whether it turns "Show my typing
/// speed" on, the typing speed (words a minute) that must then show — `nil` when it
/// must not — and the minutes "What Jordan saved you" must say — `nil` when that
/// block must be absent. Time saved is always on, so it is checked with the switch
/// still off. The `s_sp_*` passes expect the wrong thing for their data, so they
/// must come out RED.
struct SpeedPlan { let data: String; let turnOn: Bool; let wpm: Int?; let saved: Int? }
let speedPlan: [String: SpeedPlan] = [
    "speed_off":    SpeedPlan(data: "rec", turnOn: false, wpm: nil, saved: 8),
    "speed_on":     SpeedPlan(data: "rec", turnOn: true, wpm: 48, saved: 8),
    "speed_hard":   SpeedPlan(data: "hard", turnOn: true, wpm: 60, saved: 6),
    "speed_fluent": SpeedPlan(data: "fluent", turnOn: true, wpm: 48, saved: 1),
    "speed_fixes":  SpeedPlan(data: "fixes", turnOn: true, wpm: 48, saved: nil),
    "speed_diary":  SpeedPlan(data: "late", turnOn: true, wpm: 48, saved: nil),
    "speed_thin":   SpeedPlan(data: "thin", turnOn: true, wpm: nil, saved: nil),
    "speed_bar":    SpeedPlan(data: "bar", turnOn: true, wpm: 48, saved: nil),
    "speed_tiny":   SpeedPlan(data: "tiny", turnOn: true, wpm: 120, saved: nil),
    "speed_day1":   SpeedPlan(data: "day1", turnOn: true, wpm: nil, saved: nil),
    "s_sp_off":     SpeedPlan(data: "rec", turnOn: true, wpm: nil, saved: 8),
    "s_sp_savedoff": SpeedPlan(data: "rec", turnOn: false, wpm: nil, saved: nil),
    "s_sp_fluent":  SpeedPlan(data: "fluent", turnOn: true, wpm: 48, saved: nil),
    "s_sp_thin":    SpeedPlan(data: "thin", turnOn: true, wpm: 48, saved: 8),
    "s_sp_fixes":   SpeedPlan(data: "fixes", turnOn: true, wpm: 48, saved: 8),
    "s_sp_diary":   SpeedPlan(data: "late", turnOn: true, wpm: 48, saved: 8),
    "s_sp_const":   SpeedPlan(data: "hard", turnOn: true, wpm: 48, saved: 8),
    "s_sp_shows":   SpeedPlan(data: "rec", turnOn: true, wpm: nil, saved: nil),
    "s_sp_hidden":  SpeedPlan(data: "bar", turnOn: true, wpm: nil, saved: nil),
    "s_sp_tiny":    SpeedPlan(data: "tiny", turnOn: true, wpm: 120, saved: 1),
    "s_sp_day1":    SpeedPlan(data: "day1", turnOn: true, wpm: 48, saved: 8),
]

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
    // The dropdown shows the calm card only to someone whose own typing has earned
    // it (a fall in slips, held, with offers taken), so every pass that looks at the
    // card is given a history that did. It is long past, which is enough: earning
    // is one-way. Story passes keep their recovery chart (17 weeks of rows), so
    // counting changed 110 days ago and the weeks right after it are the baseline;
    // the others change nothing but add the old history. "recent" is the one pass
    // where counting changed today, so nothing can have been earned.
    let storyLike = (["story", "storyprobe", "quiet", "q_over", "s_trend", "s_plate", "s_noticing", "s_words", "s_drill"] + Array(speedPlan.keys)).contains(broken)
    let countedBack = storyLike ? 110 : 220
    try put("data_version.json", ["version": 1, "migrated_ms": broken == "recent" ? ms : ms - countedBack * 86_400_000])
    var dists: [String: Any] = [:]
    for k in "abcdefghijklmnopqrstuvwxyz" {
        dists[String(k)] = ["correct_count": 400.0, "incorrect": [String: Double](), "last_update": ms]
    }
    try put("motor_map.json", ["version": 2, "dists": dists, "last_now": ms, "total_observations": 10400])
    func pattern(_ typed: String, _ target: String, _ count: Double) -> [String: Any] {
        ["typed": typed, "target": target, "count": count, "last_update": ms, "consecutive_undos": 0]
    }
    var patterns = [pattern("teh", "the", 30), pattern("freind", "friend", 25)]   // letter order: e+h, i+e
    let fewWords = ["quiet", "s_words"].contains(broken)
    if !["pattern", "s_rich_pattern"].contains(broken) && !fewWords { patterns.append(pattern("wprd", "word", 20)) }
    // The one made-up pass that puts a finger word on the screen, so the lock's
    // finger scan has something to catch.
    if broken == "s_rich_finger" { patterns.append(pattern("thumb", "thumbs", 40)) }
    // Enough more of each kind that both lists run past the bottom of the window.
    // The last of each (jsut, amd) has the lowest weight, so it is listed last.
    // Story passes: the h key is in seven letter-order words (one more than a
    // preview holds twice over), except where the drill must have nothing to expand.
    if ["story", "storyprobe", "q_over", "s_trend", "s_plate", "s_noticing", "s_words"].contains(broken) {
        patterns.append(pattern("hte", "the", 11)); patterns.append(pattern("hwat", "what", 8))
    }
    if !fewWords { for (typed, target, n) in [("adn", "and", 24), ("taht", "that", 22), ("waht", "what", 20), ("ahve", "have", 18),
                               ("yuo", "you", 16), ("wiht", "with", 14), ("thier", "their", 12), ("jsut", "just", 6)] {
        patterns.append(pattern(typed, target, Double(n)))                          // letter order
    }
    for (typed, target, n) in [("tgat", "that", 19), ("rhe", "the", 18), ("ghe", "the", 17), ("wiyh", "with", 16),
                               ("jyst", "just", 15), ("ahd", "and", 14), ("hsve", "have", 13), ("amd", "and", 5)] {
        patterns.append(pattern(typed, target, Double(n)))                          // wrong neighbouring key
    } }
    try put("word_patterns.json", ["version": 1, "patterns": patterns, "last_now": ms, "total_observations": 75 + 250])
    func row(_ back: Int, _ words: Int, _ coord: Int, _ precis: Int) -> [String: Any] {
        ["date": day(back), "words": words, "slips": coord + precis, "coord": coord, "precis": precis]
    }
    // This week (today and six days back): 6,501 words, 65 letter-order and 330
    // other slips → 94%, 99.0%, 94.9%; today alone is 1,101 words.
    var days = [row(0, ["words", "s_rich_words"].contains(broken) ? 1102 : 1101, 11, 60)]
    for back in 1...5 { days.append(row(back, 900, 9, 45)) }
    // A far worse day just outside both weeks. Moved inside, every number shifts.
    days.append(broken == "window" ? row(6, 500, 200, 200) : row(6, 900, 9, 45))
    // The week before: twice the other slips (this week is clearly better), except
    // in the steady pass, where the two weeks are alike and nothing may be claimed.
    let alike = ["steady", "claim", "noisy"].contains(broken)
    for back in 7...13 { days.append(row(back, 900, 9, alike ? 45 : 90)) }
    days.append(row(14, 500, 200, 200))
    // The sections beneath the keyboard. Every other pass has none of this: a
    // fortnight of rows and no offer counts, so those sections must be absent.
    let storyModes = ["story", "storyprobe", "quiet", "q_over", "s_trend", "s_plate", "s_noticing", "s_words", "s_drill"] + Array(speedPlan.keys)
    if storyModes.contains(broken) {
        // Weeks of typing to look back on: 17 full weeks, or 6 where the span is too short.
        let back = ["quiet", "s_trend"].contains(broken) ? 45 : 119
        // The weeks right after counting changed are the baseline (10 % of words);
        // everything since is 3 %, so the fall was earned long before today.
        for b in 15...back { days.append(b >= 96 && b <= 109 ? row(b, 900, 9, 81) : row(b, 900, 4, 23)) }
        // Offer counts on the last 14 complete days: 12 shown, 5 taken, 2 retyped each
        // → 70 taken + 28 retyped = 98. Under the bar: 7 days × 2 taken = 14 (< 20).
        let (shown, taken, retyped, count) = ["quiet", "s_plate"].contains(broken) ? (7, 2, 0, 7) : (12, 5, 2, 14)
        for b in 1...count {
            let i = days.firstIndex { ($0["date"] as? String) == day(b) }!
            days[i]["bubbles_shown"] = shown; days[i]["accepted"] = taken; days[i]["self_matched"] = retyped
        }
        // Offers taken on the week just beyond the 28 days the plate counts, so the
        // fall counts as earned without changing a number the screen adds up.
        for b in 29...35 {
            if let i = days.firstIndex(where: { ($0["date"] as? String) == day(b) }) {
                days[i]["bubbles_shown"] = 12; days[i]["accepted"] = 5; days[i]["self_matched"] = 2
            }
        }
    }
    // (The report's own passes are for someone who has NOT earned the card.)
    let wantsReport = broken.hasPrefix("rich") || broken.hasPrefix("s_rich") || broken == "demo_rich"
    if !storyLike && broken != "recent" && !broken.hasPrefix("view_") && !wantsReport {
        // 14 baseline days at 10 % of words, then 21 days at 4 % with offers taken.
        for b in 156...190 {
            let base = b >= 177
            let wobble = [0, 1, -1][b % 3]
            var r = row(b, 200, 0, (base ? 20 : 8) + wobble)
            r["bubbles_shown"] = 10; r["accepted"] = base ? 2 : 6; r["self_matched"] = 0
            days.append(r)
        }
    }
    if let sp = speedPlan[broken] {
        // 4,650 keystrokes a day over seven days; the week's 6,501 words are in the
        // snapshots above. A 250 ms gap is 48 words a minute; 200 ms is 60.
        var rdays: [[String: Any]] = []
        for b in 0...6 where sp.data != "day1" {
            var n = 4650
            if sp.data == "thin" { n = b == 6 ? 289 : 285 }       // 1,999 in all, one under the bar
            if sp.data == "bar" { n = b == 6 ? 290 : 285 }        // 2,000 in all, exactly the bar
            let sum = sp.data == "hard" ? n * 200 : sp.data == "tiny" ? n * 100 : n * 250
            let zero: [String: Any] = ["n": 0, "sum_ms": 0, "sq_ms": 0]
            let gap: [String: Any] = ["n": n, "sum_ms": sum, "sq_ms": 0]
            rdays.append(["date": day(b), "keys": ["a": ["hold": zero, "gap": gap]], "words": [String: Any]()])
        }
        // Day one has no typing rhythm file and no progress note at all.
        if sp.data != "day1" { try put("typing_rhythm.json", ["version": 1, "days": rdays.reversed() as [[String: Any]]]) }
        // The progress note: collecting since a month ago (three days ago in the
        // "late" pass, which leaves the window's early days uncovered), and the
        // fixes Jordan made, spread over the window.
        let since = ms - (sp.data == "late" ? 3 : 30) * 86_400_000
        if sp.data != "day1" { try String(since).write(to: dir.appendingPathComponent("resolution_diary.on"), atomically: true, encoding: .utf8) }
        let fixes = sp.data == "day1" ? 0 : sp.data == "fluent" ? 48 : sp.data == "tiny" ? 20 : (sp.data == "fixes" || sp.data == "bar") ? 19 : 320
        let spread = sp.data == "late" ? 3 : 6
        var lines = ""
        for i in 0..<fixes {
            let row: [String: Any] = ["v": 1, "id": "feedface-\(String(i, radix: 16))-0", "ts": ms - (i % spread) * 86_400_000 - 3_600_000 - i * 1000,
                                      "dev": "feedfacefeedface", "typed": "teh", "target": "the", "outcome": "taken"]
            lines += String(data: try JSONSerialization.data(withJSONObject: row), encoding: .utf8)! + "\n"
        }
        if sp.data != "day1" { try lines.write(to: dir.appendingPathComponent("resolution_diary.jsonl"), atomically: true, encoding: .utf8) }
    }
    try put("progress_snapshots.json", ["version": 1, "days": days.reversed() as [[String: Any]]])

    // The insight rules read the stats ledger. The silent passes have none.
    func ledger(_ keys: [String: Any], _ totals: [String: Int]?) throws {
        var r: [String: Any] = ["date": day(1), "device": "feedfacefeedface", "keys": keys]
        if let t = totals { r["totals"] = t }
        try put("stats_ledger.json", ["stats_version": 2, "rows": [r]])
    }
    func shownBefore(_ rules: [String]) throws {
        let then = ms - 3 * 86_400_000
        try put("insights_seen.json", ["version": 1, "earned": rules.map {
            ["rule_id": $0, "first_earned_at": then, "seen_at": then] as [String: Any] }])
    }
    // The insight passes also have Corrections on, so its checkmark is in the menu.
    if ["insight", "sentence", "seenfirst", "unshown", "longest", "rich_insight", "demo_rich"].contains(broken) {
        try put("allow_list.json", ["version": 1, "correction_enabled": true, "patterns": [String]()])
    }
    if ["insight", "sentence", "seenfirst", "unshown", "noisy", "rich_insight", "demo_rich", "story", "storyprobe", "q_over", "s_drill", "s_trend", "s_plate", "s_words"].contains(broken) || speedPlan[broken] != nil {
        let extra = broken == "sentence" ? 1 : 0
        try ledger([:], ["words": 4000, "slips": 120 + extra, "coord": 5, "precis": 115 + extra])
        // As if both had been marked before ever being on screen, or the second
        // one marked along with the first.
        if broken == "seenfirst" { try shownBefore(["first_read", "split"]) }
        if broken == "unshown" { try shownBefore(["split"]) }
    }
    if broken == "longest" {
        var keys: [String: Any] = [:]
        for k in "abcdfghjklmnpqrstuvwxyz" { keys[String(k)] = ["correct": 50_000, "miss": ["s": 5]] }
        keys["i"] = ["correct": 40_000, "miss": ["o": 1_234]]
        keys["o"] = ["correct": 38_000, "miss": ["i": 1_111]]
        keys["e"] = ["correct": 52_000, "miss": ["r": 1_000]]
        try ledger(keys, nil)
        try shownBefore(["first_read", "split", "pair", "change"])
    }
}

/// The typing history for the passes that test which view the dropdown shows. Days
/// end yesterday, in blocks of (days, slips a day of 200 words, offers shown a day,
/// offers taken a day); today is a short partial row. Counting changed long ago.
func writeViewHistory(_ dir: URL, kind: String) throws {
    let f = DateFormatter(); f.dateFormat = "yyyy-MM-dd"; f.locale = Locale(identifier: "en_US_POSIX")
    func day(_ back: Int) -> String { f.string(from: Calendar.current.date(byAdding: .day, value: -back, to: Date())!) }
    let ms = Int(Date().timeIntervalSince1970 * 1000)
    try JSONSerialization.data(withJSONObject: ["version": 1, "migrated_ms": ms - 400 * 86_400_000] as [String: Any])
        .write(to: dir.appendingPathComponent("data_version.json"))
    typealias Block = (n: Int, slips: Int, shown: Int?, taken: Int?)
    let base: Block = (14, 10, 10, 2), good: Block = (21, 4, 10, 6)
    let blocks: [Block]
    switch kind {
    case "view_slips": blocks = [base, (21, 4, 10, 1)]            // slips fell, offers rarely taken
    case "view_take": blocks = [base, (21, 10, 10, 6)]            // offers taken, slips unchanged
    case "view_missing": blocks = [base, (21, 4, nil, nil)]       // slips fell, no offer counts
    case "view_oneway": blocks = [base, good, (21, 30, 10, 0)]    // earned, then three awful weeks
    default: blocks = [base, good]                                // both
    }
    var rows: [[String: Any]] = []
    var back = blocks.reduce(0) { $0 + $1.n }
    for b in blocks {
        for i in 0..<b.n {
            let slips = b.slips >= 2 ? b.slips + [0, 1, -1][i % 3] : b.slips
            var r: [String: Any] = ["date": day(back), "words": 200, "slips": slips, "coord": 0, "precis": slips]
            if let s = b.shown, let t = b.taken { r["bubbles_shown"] = s; r["accepted"] = t; r["self_matched"] = 0 }
            rows.append(r); back -= 1
        }
    }
    rows.append(["date": day(0), "words": 100, "slips": 5, "coord": 0, "precis": 5])
    let file = dir.appendingPathComponent("progress_snapshots.json")
    switch kind {
    case "view_new": try? FileManager.default.removeItem(at: file)
    case "view_unreadable":
        // A row whose date cannot be read: the file parses, but the rule must say so.
        rows[0]["date"] = "soon"
        try JSONSerialization.data(withJSONObject: ["version": 1, "days": rows]).write(to: file)
    default: try JSONSerialization.data(withJSONObject: ["version": 1, "days": rows]).write(to: file)
    }
}

/// The insight rules this made-up Mac has shown, from the file itself.
func shownRules(_ dir: URL) -> Set<String> {
    guard let d = try? Data(contentsOf: dir.appendingPathComponent("insights_seen.json")),
          let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any],
          let e = o["earned"] as? [[String: Any]] else { return [] }
    return Set(e.filter { $0["seen_at"] != nil }.compactMap { $0["rule_id"] as? String })
}


// ---- "Your words" (Settings): made-up learned words ---------------------------
/// Six made-up words, sorted the way the screen sorts them (case-insensitive).
let madeUpWords = ["brinkle", "krutrimish", "mopsy", "quillby", "vantor", "zorbo"]
func writeLearned(_ dir: URL, mode: String) throws {
    let file = dir.appendingPathComponent("learned_lexicon.json")
    if mode == "words_none" { try? FileManager.default.removeItem(at: file); return }
    let ms = Int(Date().timeIntervalSince1970 * 1000)
    if mode == "words_case" {
        // A file from before case forms were merged: the same made-up word in two cases
        // (the higher tally is `Glorptix`), and one ordinary word.
        let entries: [(String, Int)] = [("GLORPTIX", 3), ("Glorptix", 5), ("krutrimish", 3)]
        let ws: [[String: Any]] = entries.enumerated().map { i, e in
            ["word": e.0, "lane": ["kind": "fast"], "motor_verdict": "clean", "tier": ["kind": "confirmed"],
             "occasions": e.1, "last_motor_evidence": 0.0, "last_record_id": i + 1, "last_seen_ms": ms - 86_400_000,
             "plausibility": -2.5, "proximity": "far_from_known", "norvig_freq": 0, "version": 4]
        }
        try JSONSerialization.data(withJSONObject: ["version": 1, "words": ws]).write(to: file)
        return
    }
    let words: [[String: Any]] = madeUpWords.enumerated().map { i, w in
        ["word": w, "lane": ["kind": "fast"], "motor_verdict": "clean", "tier": ["kind": "confirmed"],
         "occasions": 9, "last_motor_evidence": 0.0, "last_record_id": i + 1, "last_seen_ms": ms - 86_400_000,
         "plausibility": -2.5, "proximity": "far_from_known", "norvig_freq": 0, "version": 4]
    }
    try JSONSerialization.data(withJSONObject: ["version": 1, "words": words]).write(to: file)
}
func learnedFile(_ dir: URL) -> (words: [String], removed: [String]) {
    guard let d = try? Data(contentsOf: dir.appendingPathComponent("learned_lexicon.json")),
          let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return ([], []) }
    let w = (o["words"] as? [[String: Any]] ?? []).compactMap { $0["word"] as? String }
    return (w, o["removed"] as? [String] ?? [])
}
/// The macOS user dictionary is the person's own: Jordan must leave it exactly as it was.
func macDictionaryStamp() -> String {
    let p = NSHomeDirectory() + "/Library/Spelling/LocalDictionary"
    guard let a = try? FileManager.default.attributesOfItem(atPath: p) else { return "absent" }
    return "\(a[.size] ?? 0) @ \((a[.modificationDate] as? Date)?.timeIntervalSince1970 ?? 0)"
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

// "real" / "demo_real": a COPY of a real data folder (UILOCK_DATA), used as it is.
let usesCopy = mode == "real" || mode == "demo_real"
let dataDir = usesCopy
    ? URL(fileURLWithPath: ProcessInfo.processInfo.environment["UILOCK_DATA"] ?? "/nonexistent")
    : work.appendingPathComponent("data-\(mode)")
if !usesCopy { try writeFixture(dataDir, broken: mode) }
if mode.hasPrefix("view_") { try writeViewHistory(dataDir, kind: mode) }
if mode.hasPrefix("words") { try writeLearned(dataDir, mode: mode) }
let dictionaryBefore = macDictionaryStamp()
// A person's look at the same two fixtures: "demo_view_both" is an earned history,
// "demo_view_new" a brand-new one. The copy opens the dropdown and stays up.
if mode.hasPrefix("demo_view_") { try writeViewHistory(dataDir, kind: String(mode.dropFirst(5))) }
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
let newInProgress = "something new in Progress"
func dotLit() -> Bool { app.statusItem().contains(newInProgress) }
/// What the app reports its menu-bar button holds (its picture can't be read).
func dotLines() -> [String] { app.logText.components(separatedBy: "\n").filter { $0.contains("TRAY_DOT ") } }
/// Exactly one dot view, small, in the icon's top-right corner, inside the button.
func dotInPlace(_ line: String) -> Bool {
    func rect(_ key: String) -> CGRect? {
        guard let part = line.components(separatedBy: " ").first(where: { $0.hasPrefix("\(key)=") }) else { return nil }
        let n = part.dropFirst(key.count + 1).split(separator: ",").compactMap { Double($0) }
        return n.count == 4 ? CGRect(x: n[0], y: n[1], width: n[2], height: n[3]) : nil
    }
    guard line.contains("lit=true"), line.contains("views=1"), let d = rect("dot"), let i = rect("image"), let b = rect("button") else { return false }
    let top = line.contains("flipped=true") ? abs(d.minY - i.minY) < 0.6 : abs(d.maxY - i.maxY) < 0.6
    return abs(i.width - 18) < 1 && d.width >= 5 && d.width <= 7 && abs(d.maxX - i.maxX) < 0.6 && top && b.insetBy(dx: -0.5, dy: -0.5).contains(d)
}
/// A number the app reports from AppKit's menu layout (-99 = not reported).
func value(_ line: String, _ key: String) -> Int {
    line.components(separatedBy: " ").last { $0.hasPrefix("\(key)=") }.flatMap { Int($0.dropFirst(key.count + 1)) } ?? -99
}
/// One gutter: every entry's text starts in line, and the status dot, the
/// Progress dot and the Corrections checkmark claim the same column.
func gutter(progressLit: Bool, correctionsOn: Bool) -> (Bool, String) {
    var latest: [String: String] = [:]
    let lines = app.logText.components(separatedBy: "\n").filter { $0.contains("MENU_ROW ") }
    for l in lines {
        if let a = l.range(of: "item=\""), let b = l.range(of: "\" mark=") { latest[String(l[a.upperBound..<b.lowerBound])] = l }
    }
    let marked = ["Jordan is active"] + (progressLit ? ["Progress"] : []) + (correctionsOn ? ["Corrections"] : [])
    let plain = ["Warm-up", "Open the App", "Settings…", "Quit Jordan"] + (progressLit ? [] : ["Progress"]) + (correctionsOn ? [] : ["Corrections"])
    let column = Set(marked.map { value(latest[$0] ?? "", "mark") })
    let ok = !lines.isEmpty && lines.allSatisfy { value($0, "indent") == 0 }
        && column.count == 1 && column.first! >= 12
        && plain.allSatisfy { value(latest[$0] ?? "", "mark") == 0 }
        && !latest.keys.contains { $0.contains("TenCalmDigits") }   // the menu names one product: Jordan
    return (ok, lines.isEmpty ? "no MENU_ROW line" : latest.values.map { String($0.drop { $0 != "M" }) }.sorted().joined(separator: " / "))
}
/// The same signal inside the menu: on Progress, and on nothing else.
func menuDotLines() -> [String] { app.logText.components(separatedBy: "\n").filter { $0.contains("MENU_DOT ") } }
func menuSays(new: Bool) -> (Bool, String) {
    let entries = app.menuEntries()
    let marked = entries.filter { $0.joined(separator: " ").contains("something new") }.map { $0[0] }
    let progress = entries.first { $0[0] == "Progress" }
    let spoken = progress.map { $0.joined(separator: " ").contains("something new") } ?? false
    return (progress != nil && spoken == new && marked == (new ? ["Progress"] : []), "\(entries)")
}
/// The "new" chip beside a sentence.
func marker(_ w: AXUIElement) -> Node? { find(w, role: kAXStaticTextRole, where: { $0.lowercased() == "new" }) }

// -- insights ----------------------------------------------------------------
let first = "A first read of the last 28 complete days: you corrected a small letter slip in 120 of 4,000 words (3.0%)."
let second = "Of the slips you corrected in the last 28 complete days, most were precision: 115 precision (a wrong, extra or missing letter) and 5 coordination (two neighbouring letters swapped)."
let longest = "In the last 28 complete days, these letters came out as another key more often than your letters overall, counted where you corrected it: i (1,234 of 41,234 times), o (1,111 of 39,111 times) and e (1,000 of 53,000 times). Dropped, doubled and swapped letters are not in this count."

func insightLock(_ expected: String) -> Never {
    let before: Set<String> = mode == "longest" ? ["first_read", "split", "pair", "change"] : []
    check(until(15, { dotLit() ? true : nil }) != nil, "unseen insight: the menu-bar icon says something new", app.statusItem())
    check(until(4, { dotLines().last.map(dotInPlace) == true ? true : nil }) != nil, "...and holds one dot in the icon's top-right corner", dotLines().last ?? "no TRAY_DOT line")
    check(until(4, { menuDotLines().last.map { $0.contains("item=progress lit=true") && value($0, "mark") >= 12 } == true ? true : nil }) != nil,
          "unseen insight: the menu's Progress entry holds the dot, and AppKit's layout draws it", menuDotLines().last ?? "no MENU_DOT line")
    let aligned = until(8, { gutter(progressLit: true, correctionsOn: true).0 ? true : nil }) != nil
    check(aligned, "every menu entry's text is in line; both dots and the checkmark share one gutter", gutter(progressLit: true, correctionsOn: true).1)
    let ticks = app.menuEntries()
    check(ticks.contains { $0[0] == "Corrections" && !$0[3].isEmpty } && ticks.filter { $0[0] != "Corrections" }.allSatisfy { $0[3].isEmpty },
          "only Corrections is announced as ticked — a dot is not a tick", "\(ticks)")
    let lit = menuSays(new: true)
    check(lit.0, "...and says so, and no other entry does", lit.1)
    wait(4)
    check(shownRules(dataDir) == before, "nothing is marked shown before Progress is opened (looking at the menu isn't)", "\(shownRules(dataDir))")
    func open() -> AXUIElement {
        guard app.menu("Progress"), let w = until(8, { app.window(width: 380...420) }) else {
            check(false, "the dropdown opens"); finish(1)
        }
        _ = until(10, { screenText(w).contains("Accuracy") ? true : nil })
        return w
    }
    func shut() { app.key(53); check(until(4, { app.window(width: 380...420) == nil ? true : nil }) != nil, "Esc closes the dropdown") }
    func says(_ w: AXUIElement, _ s: String) -> Bool { until(4, { packed(screenText(w)).contains(packed(s)) ? true : nil }) != nil }
    func fits(_ w: AXUIElement, _ sentence: String) {
        let window = frame(w)!
        let outside = nodes(w).filter { n in !n.texts.isEmpty && (frame(n.element).map { !window.insetBy(dx: -1, dy: -1).contains($0) } ?? false) }
        check(outside.isEmpty && !nodes(w).contains { $0.role == "AXScrollBar" }, "everything is inside the window — nothing to scroll", "\(outside.map { $0.texts })")
        func at(_ s: String) -> CGRect? { find(w, role: kAXStaticTextRole, where: { $0 == s }).flatMap { frame($0.element) } }
        let pieces = nodes(w).filter { n in n.role == kAXStaticTextRole && n.texts.contains { $0.count > 8 && sentence.contains($0.trimmingCharacters(in: .whitespaces)) } }
            .compactMap { frame($0.element) }
        func row(_ n: String) -> CGRect? { find(w, role: kAXButtonRole, where: { $0.hasPrefix("\(n) ") }).flatMap { frame($0.element) } }
        guard let counted = at("words with no corrected slip · last 7 days"), let c = row("Coordination"), let m = marker(w).flatMap({ frame($0.element) }),
              let door = find(w, role: kAXButtonRole, where: { $0.contains("See your full progress") }).flatMap({ frame($0.element) }),
              let one = pieces.first else {
            check(false, "the sentence and its marker can be located", "\(nodes(w).filter { $0.role == kAXStaticTextRole }.map { $0.texts })"); return
        }
        let block = pieces.reduce(one) { $0.union($1) }
        check(block.minY >= counted.maxY && block.maxY <= c.minY, "the sentence sits between the hero and Coordination, overlapping neither", "\(counted) \(block) \(c)")
        check(m.minY >= counted.maxY && m.maxY <= c.minY && m.midX > window.midX && m.minY - block.minY < 12, "the marker sits beside the sentence's first line", "\(m) \(block)")
        check(window.maxY - door.maxY >= 0 && door.height >= 44, "the doorway is still whole", "door \(door) window \(window) sentence \(block) hero caption \(counted) coordination \(c)")
    }

    var w = open()
    check(says(w, expected), "the exact sentence", screenText(w))
    check(marker(w) != nil, "...marked new", screenText(w))
    wait(0.5)
    fits(w, expected)
    check(until(4, { dotLit() ? nil : true }) != nil, "opening Progress puts the dot out", app.statusItem())
    check(until(4, { dotLines().last?.contains("lit=false views=0") == true ? true : nil }) != nil, "...and the dot view is gone", dotLines().last ?? "no TRAY_DOT line")
    let shown = mode == "longest" ? "keys" : "first_read"
    check(until(4, { shownRules(dataDir) == before.union([shown]) ? true : nil }) != nil, "only the sentence on screen is marked shown", "\(shownRules(dataDir))")
    wait(3)
    check(!dotLit(), "the dot stays out", app.statusItem())
    check(menuDotLines().last.map { $0.contains("item=progress lit=false") && value($0, "mark") == 0 } == true, "opening Progress cleared the menu's dot too", menuDotLines().last ?? "no MENU_DOT line")
    shut()
    if mode == "longest" {
        w = open()
        check(says(w, expected) && marker(w) == nil, "reopened: the sentence stays, no longer new", screenText(w))
    } else {
        w = open()
        check(says(w, second) && !packed(screenText(w)).contains(packed(first)), "reopened: the other unseen sentence, one at a time", screenText(w))
        check(marker(w) != nil, "...marked new", screenText(w))
        check(until(4, { shownRules(dataDir) == ["first_read", "split"] ? true : nil }) != nil, "now both are marked shown", "\(shownRules(dataDir))")
        shut()
        w = open()
        check(says(w, first), "all shown: a sentence stays", screenText(w))
        wait(1)
        check(marker(w) == nil, "...and \"new\" stays gone", screenText(w))
    }
    shut()
    wait(3)
    check(!dotLit(), "no dot once shown", app.statusItem())
    check(menuDotLines().last.map { $0.contains("item=progress lit=false") && value($0, "mark") == 0 } == true, "the menu's dot is gone", menuDotLines().last ?? "no MENU_DOT line")
    let plain = menuSays(new: false)
    check(plain.0, "...and the menu says nothing new", plain.1)
    check(gutter(progressLit: false, correctionsOn: true).0, "with the dot gone the entries stay in line", gutter(progressLit: false, correctionsOn: true).1)
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}
if ["insight", "sentence", "seenfirst", "unshown"].contains(mode) { insightLock(first) }
if mode == "longest" { insightLock(longest) }


// -- the real data, on a copy ---------------------------------------------------
/// Opens the dropdown on a COPY of real data and checks it shows the view the rule gives
/// (UILOCK_EXPECT = report | card), the toggle only where it belongs, and that opening
/// puts the attention dot out and marks only what was on screen. Writes only to the copy.
func realLock() -> Never {
    let expect = ProcessInfo.processInfo.environment["UILOCK_EXPECT"] ?? "report"
    let seenBefore = shownRules(dataDir)
    let dotBefore = until(15, { dotLit() ? true : nil }) != nil
    print("info: before opening, the menu-bar icon \(dotBefore ? "carries" : "does not carry") the new-in-Progress dot; sentences already shown: \(seenBefore.sorted())")
    guard app.menu("Progress"), let w = until(8, { app.window(width: 380...420) }) else { check(false, "the dropdown opens"); finish(1) }
    _ = until(10, { let t = screenText(w); return t.contains("Slip rate") || t.contains("Accuracy") || t.contains("Statistics") ? true : nil })
    wait(1.5)
    let t = packed(screenText(w))
    let isCard = t.contains("Accuracy") && t.contains(packed("See your full progress"))
    let isReport = find(w, where: { $0 == "Statistics" }) != nil && find(w, where: { $0 == "Impact" }) != nil
    let toggles = ["Show full report", "Show summary"].filter { l in find(w, role: kAXButtonRole, where: { $0 == l }) != nil }
    check(expect == "report" ? (isReport && !isCard) : (isCard && !isReport), "the dropdown shows the \(expect) the rule gives", screenText(w))
    check(expect == "report" ? toggles.isEmpty : toggles.count == 1, expect == "report" ? "...with no toggle anywhere" : "...with its toggle", "\(toggles)")
    if expect == "card", let b = find(w, role: kAXButtonRole, where: { $0 == "Show full report" }) {
        _ = app.press(b)
        check(until(5, { find(w, where: { $0 == "Statistics" }) != nil ? true : nil }) != nil, "the toggle opens the report", screenText(w))
        app.key(53); _ = until(4, { app.window(width: 380...420) == nil ? true : nil })
        if app.menu("Progress"), let w2 = until(8, { app.window(width: 380...420) }) {
            wait(1.5)
            check(find(w2, where: { $0 == "Statistics" }) != nil, "close and reopen: the choice holds", screenText(w2))
            if let back = find(w2, role: kAXButtonRole, where: { $0 == "Show summary" }) { _ = app.press(back) }
            check(until(5, { packed(screenText(w2)).contains("Accuracy") ? true : nil }) != nil, "the toggle comes back to the card", screenText(w2))
        } else { check(false, "the dropdown reopens") }
    }
    // The insight line and the dot.
    check(until(5, { dotLit() ? nil : true }) != nil, "after opening, the new-in-Progress dot is out", app.statusItem())
    let seenAfter = shownRules(dataDir)
    let said = nodes(w).filter { $0.role == kAXStaticTextRole }.flatMap { $0.texts }.filter { $0.count > 60 }
    print("info: sentence(s) on screen: \(said.isEmpty ? "none (nothing earned, or all shown already)" : "\(said.count)"); sentences marked shown now: \(seenAfter.sorted())")
    check(seenAfter.isSuperset(of: seenBefore), "nothing that was shown was un-shown", "\(seenBefore) \(seenAfter)")
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}

// -- which view the dropdown shows ---------------------------------------------
/// The shell picks the calm card or the fuller report from the person's own typing.
/// Each `view_*` pass is a data fixture; the lock opens the real dropdown and looks.
///   view_new / view_slips / view_take / view_missing / view_unreadable: not earned,
///     so the report, with no toggle (and an unreadable file says so, in the log too).
///   view_both: earned, so the card, with a toggle beside the close button.
///   view_oneway: earned, then three awful weeks: still the card.
///   view_toggle: the toggle goes to the report and back, and the choice holds on reopen.
///   view_nostage: earned; nothing about it is written anywhere in the data folder.
func viewLock() -> Never {
    func open() -> AXUIElement? {
        guard app.menu("Progress") else { return nil }
        return until(8, { app.window(width: 380...420) })
    }
    guard let w = open() else {
        check(false, "menu-bar ▸ Progress opens the dropdown", "windows: \(app.windows.compactMap(frame)) · log: \(app.logText.suffix(600))"); finish(1)
    }
    check(true, "menu-bar ▸ Progress opens the dropdown")
    _ = until(10, { let t = screenText(w); return t.contains("Slip rate") || t.contains("Accuracy") ? true : nil })
    func text(_ x: AXUIElement) -> String { packed(screenText(x)) }
    func isCard(_ x: AXUIElement) -> Bool { text(x).contains("Accuracy") && text(x).contains(packed("See your full progress")) }
    // The report is known by its two tabs (a person with no days yet sees its empty state, not "Slip rate").
    func isReport(_ x: AXUIElement) -> Bool { find(x, where: { $0 == "Statistics" }) != nil && find(x, where: { $0 == "Impact" }) != nil }
    func button(_ x: AXUIElement, _ label: String) -> Node? { find(x, role: kAXButtonRole, where: { $0 == label }) }
    func reopened() -> AXUIElement {
        guard let r = open() else { check(false, "the dropdown reopens"); finish(1) }
        _ = until(10, { let t = screenText(r); return t.contains("Slip rate") || t.contains("Accuracy") ? true : nil })
        return r
    }
    func shut() { app.key(53); _ = until(4, { app.window(width: 380...420) == nil ? true : nil }) }
    func nothingToScroll(_ x: AXUIElement) {
        let window = frame(x)!
        let outside = nodes(x).filter { n in !n.texts.isEmpty && (frame(n.element).map { !window.insetBy(dx: -1, dy: -1).contains($0) } ?? false) }
        check(outside.isEmpty && !nodes(x).contains { $0.role == "AXScrollBar" }, "the card still has nothing to scroll", "\(outside.map { $0.texts })")
        if let door = find(x, role: kAXButtonRole, where: { $0.contains("See your full progress") }).flatMap({ frame($0.element) }) {
            check(door.height >= 44 && door.maxY <= window.maxY, "...and the doorway is still whole", "\(door) \(window)")
        } else { check(false, "the doorway can be found") }
    }
    let cardToggle = "Show full report", reportToggle = "Show summary"
    let notEarned = ["view_new", "view_slips", "view_take", "view_missing", "view_unreadable"]

    if notEarned.contains(mode) {
        check(isReport(w) && !isCard(w), "not earned: the fuller report", screenText(w))
        check(button(w, cardToggle) == nil && button(w, reportToggle) == nil, "...with no toggle at all", screenText(w))
        let flagged = app.logText.contains("PROGRESS_VIEW_UNREADABLE")
        check(flagged == (mode == "view_unreadable"), mode == "view_unreadable" ? "an unreadable file is logged by name" : "a readable file logs no unreadable line", "")
    } else {
        check(isCard(w) && !isReport(w), "earned: the calm card", screenText(w))
        guard let t = button(w, cardToggle), let tf = frame(t.element), let win = frame(w) else {
            check(false, "the card has the toggle \"\(cardToggle)\"", screenText(w)); finish(1)
        }
        check(true, "...with the toggle \"\(cardToggle)\"")
        let close = find(w, role: kAXButtonRole, where: { $0 == "Close progress" }).flatMap { frame($0.element) }
        check(tf.height >= 43.5 && tf.minY - win.minY < 70, "...in the header row, at least 44 tall", "\(tf) \(win)")
        check(close.map { tf.maxX <= $0.minX } == true, "...beside the close button, not over it", "\(tf) \(String(describing: close))")
        let title = find(w, role: kAXStaticTextRole, where: { $0 == "Progress" }).flatMap { frame($0.element) }
        check(title.map { tf.minX >= $0.maxX } == true, "...and clear of the title", "\(tf) \(String(describing: title))")
        wait(0.5)
        nothingToScroll(w)
    }

    if mode == "view_toggle" {
        check(app.press(button(w, cardToggle)!), "press the toggle")
        check(until(5, { isReport(w) ? true : nil }) != nil, "...the fuller report", screenText(w))
        check(button(w, reportToggle) != nil, "...with a toggle back, \"\(reportToggle)\"", screenText(w))
        check(fingerWords(text(w) == "" ? "" : screenText(w)).isEmpty, "...and no finger or hand wording in it", "\(fingerWords(screenText(w)))")
        shut()
        let again = reopened()
        check(isReport(again) && button(again, reportToggle) != nil, "close and reopen: the choice holds, the report", screenText(again))
        check(app.press(button(again, reportToggle)!), "press the toggle back")
        check(until(5, { isCard(again) ? true : nil }) != nil, "...the card", screenText(again))
        shut()
        let third = reopened()
        check(isCard(third) && button(third, cardToggle) != nil, "close and reopen: the card holds", screenText(third))
    }
    if mode == "view_nostage" {
        // Nothing about being earned is written anywhere in the data folder.
        var hits: [String] = []
        let names = (try? FileManager.default.subpathsOfDirectory(atPath: dataDir.path)) ?? []
        for n in names {
            let lower = n.lowercased()
            let body = ((try? String(contentsOf: dataDir.appendingPathComponent(n), encoding: .utf8)) ?? "").lowercased()
            for word in ["calm_earned", "progress_view", "fluent", "beginner", "graduat", "stage"] where lower.contains(word) || body.contains(word) { hits.append("\(n): \(word)") }
        }
        check(hits.isEmpty && !names.isEmpty, "no stage, flag or label written anywhere in the data folder", "\(hits)")
    }
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}

// -- the richer view ---------------------------------------------------------
/// The two-tab Statistics / Impact report, shown in the dropdown by a build made
/// with VITE_PROGRESS_RICH_PREVIEW=1 (a stand-in until the switch exists). Its
/// own wording: "Slip rate", never the calm card's "Accuracy".
/// `rich`: the report on the made-up week. `rich_insight`: with the insight line.
/// `s_rich_*`: changed data must come out RED. `demo_rich`: leave it open for a person.
func fingerWords(_ s: String) -> [String] {
    let bad: Set<String> = ["finger", "fingers", "thumb", "thumbs", "pinky", "pinkie", "hand", "hands", "index", "ring"]
    return s.lowercased().split(whereSeparator: { !($0.isLetter || $0 == "-") }).map(String.init).filter { bad.contains($0) }
}
func richLock() -> Never {
    func open() -> AXUIElement? {
        guard app.menu("Progress") else { return nil }
        return until(8, { app.window(width: 380...420) })
    }
    guard let w = open() else { check(false, "menu-bar ▸ Progress opens the dropdown"); finish(1) }
    check(true, "menu-bar ▸ Progress opens the dropdown")
    if mode == "demo_rich" {
        print("READY: the richer view is open on made-up data. Use the menu-bar icon ▸ Progress. This copy closes itself in 25 minutes.")
        wait(1500); finish(0)
    }
    // The richer view says "Slip rate"; the calm card says "Accuracy". Wait for either, so a
    // build that still shows the card fails here, on screen, instead of timing out.
    _ = until(10, { let t = screenText(w); return t.contains("Slip rate") || t.contains("Accuracy") ? true : nil })
    func text(_ x: AXUIElement) -> String { packed(screenText(x)) }
    func says(_ x: AXUIElement, _ t: String) -> Bool { until(4, { text(x).contains(packed(t)) ? true : nil }) != nil }
    func press(_ x: AXUIElement, _ t: String) -> Bool {
        guard let n = find(x, where: { $0 == t || $0.hasPrefix("\(t) ") || $0.hasPrefix("\(t),") }) else { return false }
        return app.press(n)
    }
    func focused() -> String {
        guard let f = attr(app.ax, kAXFocusedUIElementAttribute) else { return "" }
        let e = f as! AXUIElement
        return [str(e, kAXRoleAttribute), str(e, kAXTitleAttribute), str(e, kAXDescriptionAttribute)].joined(separator: " ")
    }
    var seen: [String] = []      // every screen's text, for the finger scan
    func remember(_ x: AXUIElement) { seen.append(screenText(x)) }

    // The window and its wording.
    let size = frame(w)!.size
    check(size.width == 400 && abs(size.height - 600) <= 1, "the window is still 400×600", "\(size)")
    check(says(w, "Slip rate") && says(w, "Words") && says(w, "What the slip rate is made of"),
          "the report's own wording: Slip rate, Words, what the slip rate is made of", screenText(w))
    check(!text(w).contains("Accuracy") && !text(w).contains(packed("words with no corrected slip")),
          "...and not the calm card's Accuracy", screenText(w))
    let dates = DateFormatter(); dates.dateFormat = "EEEE, d MMMM"
    check(says(w, "Progress") && says(w, dates.string(from: Date())), "header: Progress and today's date", screenText(w))
    // Today's made-up numbers: 1,101 words, 11 letter-order and 60 other slips.
    check(says(w, "1,101") && says(w, "6.4%") && says(w, "1.0%") && says(w, "5.4%"),
          "today: 1,101 words, slip rate 6.4% = Coordination 1.0% + Precision 5.4%", screenText(w))
    check(says(w, "Words — last 7 days"), "the last seven days of words", screenText(w))
    check(["Statistics", "Impact"].allSatisfy { t in find(w, where: { $0 == t }) != nil }, "two tabs: Statistics and Impact", screenText(w))
    check(until(3, { focused().contains("Statistics") ? true : nil }) != nil, "opening lands focus on the Statistics tab", focused())
    remember(w)
    // The insight line, on this first open (a sentence is marked shown once it has been on screen).
    if mode == "rich_insight" {
        check(says(w, first), "the insight line is on the richer view", screenText(w))
        check(find(w, role: kAXStaticTextRole, where: { $0.lowercased() == "new" }) != nil, "...marked new", screenText(w))
        if let sentence = find(w, where: { $0.contains("A first read of the last 28 complete days") }).flatMap({ frame($0.element) }),
           let tab = find(w, where: { $0 == "Statistics" }).flatMap({ frame($0.element) }) {
            check(sentence.maxY <= tab.minY, "...above the tabs", "\(sentence) \(tab)")
        } else { check(false, "the sentence and the tabs can be located", screenText(w)) }
        check(until(4, { dotLit() ? nil : true }) != nil, "opening it puts the dot out", app.statusItem())
        check(until(4, { shownRules(dataDir) == ["first_read"] ? true : nil }) != nil, "only that sentence is marked shown", "\(shownRules(dataDir))")
    } else {
        // Nothing earned: no sentence and no marker, and no room kept for one.
        check(find(w, role: kAXStaticTextRole, where: { $0.lowercased() == "new" }) == nil, "silent: no marker", screenText(w))
        check(!text(w).contains(packed("complete days")), "silent: no insight sentence", screenText(w))
    }

    // Every control is at least 44 tall (a key is as wide as ten fit in a row).
    let controls = nodes(w).filter { [kAXButtonRole, kAXRadioButtonRole, kAXCheckBoxRole].contains($0.role) }
    let small = controls.filter { n in (frame(n.element).map { $0.height < 43.5 } ?? true) }
    check(!controls.isEmpty && small.isEmpty, "every control is at least 44 tall", "\(small.map { $0.texts })")
    if let close = find(w, role: kAXButtonRole, where: { $0 == "Close progress" }).flatMap({ frame($0.element) }) {
        check(close.width >= 43.5 && close.height >= 43.5, "the close button is at least 44×44", "\(close)")
    } else { check(false, "the close button can be found", screenText(w)) }

    // Tabs: arrows move focus, they do not switch; Enter switches.
    app.key(124)
    check(until(3, { focused().contains("Impact") ? true : nil }) != nil, "→ moves focus to the Impact tab", focused())
    check(says(w, "What the slip rate is made of") && !text(w).contains(packed("What’s behind your slip rate")),
          "...without switching what is shown", screenText(w))
    app.key(36, "\r")
    check(says(w, "What’s behind your slip rate"), "Enter switches to Impact", screenText(w))
    // Impact: the top five of each, and the way to the full list.
    check(says(w, "Your top 5 of each") && says(w, "right keys, right order") && says(w, "right key, clean hit"),
          "Impact: top 5 of each kind", screenText(w))
    check(["teh", "the", "freind", "friend"].allSatisfy { says(w, $0) }, "...with the corrections themselves", screenText(w))
    if mode == "s_rich_pattern" || mode == "rich" || mode == "rich_insight" || mode == "s_rich_words" || mode == "s_rich_finger" {
        check(says(w, "wprd"), "...including every made-up pair (wprd → word)", screenText(w))
    }
    check(find(w, role: kAXButtonRole, where: { $0.contains("See the full list in the app") }) != nil, "...and the link to the full list in the app", screenText(w))
    remember(w)
    app.key(18, "1")
    check(says(w, "What the slip rate is made of"), "1 goes back to Statistics", screenText(w))

    // The per-key drill-down.
    for (row, line) in [("Coordination", "letter-order slips"), ("Precision", "other-key slips")] {
        guard find(w, role: kAXButtonRole, where: { $0.hasPrefix("\(row), ") }) != nil, press(w, "\(row),") else {
            check(false, "the \(row) row opens the per-key keyboard", screenText(w)); continue
        }
        // (The colour legend is decorative, hidden from accessibility; its words are read from the source.)
        check(says(w, "by key") && says(w, "Back to statistics"),
              "\(row): the keyboard opens, titled by key, with a way back", screenText(w))
        let keys = "qwertyuiopasdfghjklzxcvbnm".filter { l in find(w, where: { $0.hasPrefix("\(l) · ") }) != nil }
        check(keys.count == 26, "...26 keys on the board", "\(keys.count): \(screenText(w).prefix(300))")
        check(says(w, "cluster on") || says(w, "steady across every key") || says(w, "Not enough typing yet"),
              "...and one plain line about where \(line) cluster", screenText(w))
        check(until(3, { focused().contains("Back") ? true : nil }) != nil, "...focus lands on Back", focused())
        remember(w)
        app.key(53)
        check(says(w, "What the slip rate is made of") && until(3, { focused().contains(row) ? true : nil }) != nil,
              "Esc goes back to Statistics with focus on the \(row) row", focused())
    }

    // Tab wraps inside the window and never leaves it.
    var stops: [String] = []
    for _ in 0..<24 { app.key(48); stops.append(focused()) }
    check(!stops.contains(""), "Tab never drops focus out of the window", "\(stops)")
    check(Set(stops).count < stops.count, "...and wraps back round", "\(stops)")

    // Nothing about fingers or hands, anywhere the report goes.
    let found = fingerWords(seen.joined(separator: " "))
    check(fingerWords("left thumb and a pinky") == ["thumb", "pinky"], "the finger scan itself can fail (it catches a thumb and a pinky)")
    check(found.isEmpty, "no finger or hand wording on any screen of the report", "\(found)")

    // Esc closes.
    app.key(53)
    check(until(4, { app.window(width: 380...420) == nil ? true : nil }) != nil, "Esc closes the dropdown")

    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}

// -- the sections beneath the keyboard ---------------------------------------
/// "Your most-slipped words", "What I'm noticing", "Your recovery" and "What I've
/// taken off your plate": present when their data is meaningful, absent (and
/// nothing in their place) when it is not, and reachable to the end by keyboard.
func storyLock() -> Never {
    let quiet = mode == "quiet" || mode == "q_over"   // q_over: bars cleared, so "absent" must fail
    // Straight from the menu, so the dropdown's own sentence is never marked shown.
    guard app.menu("Open the App") else { check(false, "Open the App is in the menu"); finish(1) }
    guard let opened = until(8, { app.window(width: 760...800) }) else { check(false, "the app window opens"); finish(1) }
    var main = opened
    AXUIElementPerformAction(main, kAXRaiseAction as CFString)
    if let tab = until(6, { find(main, role: kAXRadioButtonRole, where: { $0 == "Progress" }) }) { _ = app.press(tab) }
    _ = until(10, { find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("q — ") }) })
    wait(1)
    let win = frame(main)!
    func all() -> String { packed(screenText(main)) }
    func has(_ s: String) -> Bool { until(4, { all().contains(packed(s)) ? true : nil }) != nil }
    func lacks(_ s: String) -> Bool { wait(0.5); return !all().contains(packed(s)) }
    func at(_ s: String) -> CGRect? { find(main, where: { $0 == s || $0.hasPrefix(s) }).flatMap { frame($0.element) } }
    func focusedText() -> String {
        guard let f = attr(app.ax, kAXFocusedUIElementAttribute) else { return "" }
        let e = f as! AXUIElement
        return [str(e, kAXRoleAttribute), str(e, kAXTitleAttribute), str(e, kAXDescriptionAttribute)].joined(separator: " ")
    }
    func button(_ prefix: String) -> Node? { find(main, role: kAXButtonRole, where: { $0.hasPrefix(prefix) }) }
    func top() -> CGFloat? {
        nodes(main).filter { $0.role == kAXStaticTextRole && $0.texts.contains("Progress") }.compactMap { frame($0.element) }
            .first { $0.minX > win.minX + 200 && $0.height < 60 }.map { $0.minY - win.minY }
    }
    let topY = top() ?? 0
    func inView(_ r: CGRect?) -> Bool { r.map { $0.minY >= win.minY && $0.maxY <= win.maxY } ?? false }
    let keys = "qwertyuiopasdfghjklzxcvbnm".compactMap { ch in find(main, role: kAXCheckBoxRole, where: { s in s.hasPrefix("\(ch) — ") }) }
    check(keys.count == 26, "the keyboard is there", "\(keys.count) keys")

    let wordsT = "Your most-slipped words", noticeT = "What I’m noticing", recoverT = "Your recovery", plateT = "What I’ve taken off your plate"
    if quiet {
        // Below every bar: each section absent, and nothing standing in for it.
        for t in [wordsT, noticeT, recoverT, plateT, "See all", "last 28 days", "Counting changed"] {
            check(lacks(t), "below the bar there is no “\(t)”", screenText(main))
        }
        let filler = ["not enough", "coming soon", "will appear", "once you", "no data", "nothing yet"]
        let said = all().lowercased()
        let found = filler.filter { said.contains(packed($0)) }
        check(found.isEmpty, "...and no placeholder in its place", "\(found) in \(screenText(main).lowercased())")
        check(keys.count == 26, "the keyboard is untouched")
        print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
        finish(failures == 0 ? 0 : 1)
    }

    // The story pass: every section present, in order.
    check(has(wordsT) && has(noticeT) && has(recoverT) && has(plateT), "all four sections are present", screenText(main))
    let ys = [wordsT, recoverT, noticeT, plateT].map { at($0)?.minY }
    check(ys.allSatisfy { $0 != nil } && zip(ys, ys.dropFirst()).allSatisfy { $0! < $1! }, "...in order: words, recovery, noticing (28 days), plate (28 days)", "\(ys)")
    let board = keys.compactMap { frame($0.element) }.reduce(CGRect.null) { $0.union($1) }
    check(ys[0].map { $0 > board.maxY } == true, "...all beneath the keyboard", "\(String(describing: ys[0])) vs \(board.maxY)")
    check(lacks("this month") && lacks("Ignored"), "nothing says “this month”")

    // The insights are marked shown only while on screen.
    let arrivedVisible = inView(at(noticeT))
    wait(3)
    check(shownRules(dataDir) == (arrivedVisible ? ["first_read", "split"] : []), "an insight below the fold is not marked shown", "\(shownRules(dataDir)) visible=\(arrivedVisible)")
    let chips = nodes(main).filter { $0.role == kAXStaticTextRole && $0.texts.contains { $0.lowercased() == "new" } }.count
    check(chips == 2, "both earned insights carry “new”", "\(chips)")

    // Words: a subset, with a way to the whole list.
    let total = mode == "s_drill" ? 10 : 12
    check(has("Showing 5 of \(total)") && has("These are some of them, not all."), "the words are a labelled subset", screenText(main))
    check(has("adncorrectedtoand") && has("wahtcorrectedtowhat") && lacks("jsut"), "...the top five, and not the rest", screenText(main))
    if let b = button("See all \(total) words") {
        check(app.press(b), "See all \(total) words → can be pressed")
        check(has("jsutcorrectedtojust"), "...and the whole list is there", screenText(main))
        let region = find(main, where: { $0 == "All \(total) words" }).flatMap { frame($0.element) }
        check(region.map { $0.height <= 420 && $0.width <= win.width } == true, "...in its own bounded region", "\(String(describing: region)) \(win)")
        // Show fewer words sits right after the list, so Shift+Tab from it lands on the list.
        guard let f = until(4, { button("Show fewer words") }) else { check(false, "Show fewer words is offered", screenText(main)); finish(1) }
        AXUIElementSetAttributeValue(f.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        wait(0.3)
        app.key(48, shift: true)
        check(until(3, { focusedText().contains("All \(total) words") ? true : nil }) != nil, "...which the keyboard can reach", focusedText())
        _ = app.press(f)
        check(has("Showing 5 of \(total)") && lacks("jsut"), "Show fewer words goes back to the five", screenText(main))
    } else { check(false, "See all \(total) words → is offered", screenText(main)) }

    // Noticing: every earned sentence, new on each.
    check(has(first) && has(second), "every earned insight is listed", screenText(main))

    // Recovery: fixed scale, one picture, the counting change marked.
    let dates = DateFormatter(); dates.dateFormat = "d MMM"; dates.locale = Locale(identifier: "en_US_POSIX")
    let changed = dates.string(from: Date(timeIntervalSinceNow: -110 * 86_400))
    check(has("The scale stays fixed from 80% to 100%"), "the recovery chart states its fixed scale", screenText(main))
    check(has("hollow = a week with too little typing to read") && has("a gap = no typing that week"), "...says how thin and missing weeks look", screenText(main))
    check(has("Counting changed \(changed)"), "...marks the day counting changed (\(changed))", screenText(main))
    check(has("Weekly accuracy from the week of") && has("on a fixed scale from 80% to 100%"), "...and reads out as a sentence", screenText(main))

    // The plate: a rolling 28 days, said exactly so.
    check(has("last 28 days"), "the plate is labelled last 28 days", screenText(main))
    check(has("Taken70") && has("Retyped28"), "Taken 70 and Retyped 28", screenText(main))
    check(lacks("Left as typed") && lacks("stayed as you typed") && lacks("offers shown"), "...and no “Left as typed”, no offers-shown total", screenText(main))
    check(has("you fixed it yourself after seeing Jordan’s offer") && lacks("typed yourself after seeing them"), "Retyped says “you fixed it yourself after seeing Jordan’s offer”", screenText(main))
    check(has("98 offers taken or retyped in the last 28 days"), "...the headline is Taken + Retyped: 98, over the last 28 days", screenText(main))
    check(has("Counted from the offers I showed you in the last 28 days. Retyped can read low.") && lacks("you may not have noticed"), "...and the footer says so too", screenText(main))

    // The keyboard reaches the end, and back.
    if mode == "storyprobe" { dump(main) }
    app.key(115)   // Home
    check(until(4, { top().map { abs($0 - topY) <= 3 } == true ? true : nil }) != nil, "Home goes to the top", "\(String(describing: top())) vs \(topY)")
    app.key(121)   // Page Down
    check(until(4, { top().map { $0 < topY - 40 } == true ? true : nil }) != nil, "Page Down scrolls the screen", "\(String(describing: top())) vs \(topY)")
    var last: CGFloat = top() ?? 0
    for _ in 0..<14 { app.key(121); let t = top() ?? last; if t == last { break }; last = t }
    let footer = at("Counted from the offers I showed you in the last 28 days.")
    check(inView(footer), "Page Down reaches the end: the last line is on screen", "\(String(describing: footer)) in \(win)")
    check(until(8, { shownRules(dataDir) == ["first_read", "split"] ? true : nil }) != nil, "paging past the insights marks them shown", "\(shownRules(dataDir))")
    app.key(121)
    check(top() == last, "...and stops there", "\(String(describing: top())) vs \(last)")
    app.key(116)   // Page Up
    check(until(4, { top().map { $0 > last + 40 } == true ? true : nil }) != nil, "Page Up comes back", "\(String(describing: top())) vs \(last)")
    // Home and End belong to the lens toggle and the sidebar while focus is on them.
    for _ in 0..<6 where focusedText().contains("AXRadioButton") || focusedText().contains("AXTab") { app.key(48) }
    app.key(119)   // End
    check(until(4, { inView(at("Counted from the offers I showed you in the last 28 days.")) ? true : nil }) != nil, "End goes to the bottom", "\(String(describing: top()))")
    app.key(115)
    check(until(4, { top().map { abs($0 - topY) <= 3 } == true ? true : nil }) != nil, "Home goes back to the top", "\(String(describing: top())) vs \(topY)")

    // -- a picked key: preview, don't dump ---------------------------------------
    func rowOf(_ typed: String, _ target: String) -> Bool { all().contains(packed("\(typed) corrected to \(target)")) }
    func pickH() -> Bool {
        guard let k = until(4, { find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("h — ") }) }) else { return false }
        return app.press(k)
    }
    let missed = "Show all words"
    check(pickH() && has("The h key"), "pressing h opens its words", screenText(main))
    let shownOf = all().range(of: "Showing5of(\\d+)", options: .regularExpression).flatMap { Int(all()[$0].dropFirst("Showing5of".count)) } ?? 0
    check(shownOf >= 6 || mode == "s_drill", "...as a preview: 5 of the key's \(shownOf)", screenText(main))
    check(shownOf >= 6, "the h key has more than five words to expand", "\(shownOf)")
    check(rowOf("teh", "the") && !rowOf("hwat", "what") && !rowOf("hte", "the"), "...the five heaviest, not the whole list", screenText(main))
    check(button("See all \(shownOf) ") != nil, "...with “See all \(shownOf) h words →”", screenText(main))
    check(lacks(missed), "no control says “Show all words”", screenText(main))
    if let b = button("See all \(shownOf) ") {
        _ = app.press(b)
        check(rowOf("hwat", "what") && rowOf("hte", "the"), "See all expands to the whole list", screenText(main))
        check(until(4, { button("Show fewer words") }) != nil && lacks(missed), "...and the same control now says “Show fewer words”", screenText(main))
        if let f = button("Show fewer words") { _ = app.press(f) }
        check(has("Showing 5 of \(shownOf)") && !rowOf("hwat", "what"), "Show fewer collapses back to five", screenText(main))
    } else { check(false, "the drill offers See all", screenText(main)) }
    if let back = button("← Back") ?? button("Back") {
        _ = app.press(back)
        check(has(wordsT) && lacks("The h key") && has("Showing 5 of \(total)"), "← Back returns to the all-keys view", screenText(main))
    } else { check(false, "the drill has a ← Back", screenText(main)) }

    // -- every arrival lands fresh -------------------------------------------------
    func closeWindow() {
        if let b = attr(main, kAXCloseButtonAttribute) { AXUIElementPerformAction(b as! AXUIElement, kAXPressAction as CFString) }
        _ = until(4, { app.window(width: 760...800) == nil ? true : nil })
    }
    func dirty() {
        // A key picked, its list expanded, the page scrolled, the other lens chosen.
        if let r = find(main, role: kAXRadioButtonRole, where: { $0 == "Precision" }) { _ = app.press(r) }
        if let r = find(main, role: kAXRadioButtonRole, where: { $0 == "Coordination" }) { _ = app.press(r) }
        _ = pickH()
        if let b = button("See all") { _ = app.press(b) }
        app.key(121)
    }
    func fresh(_ how: String) {
        check(until(6, { lacks("The h key") ? true : nil }) != nil && has("Showing 5 of \(total)"), "\(how): no key picked, five words", screenText(main))
        check(until(4, { top().map { abs($0 - topY) <= 3 } == true ? true : nil }) != nil, "\(how): scrolled to the top", "\(String(describing: top())) vs \(topY)")
        let lensNow = ["Coordination", "Precision"].first { n in find(main, role: kAXRadioButtonRole, where: { $0 == n }).flatMap { attr($0.element, kAXValueAttribute) as? NSNumber }?.intValue == 1 }
        check(lensNow == "Coordination", "\(how): on the default lens", "\(String(describing: lensNow))")
    }
    // 1. the dropdown's doorway, with the window left dirty
    dirty()
    if let r = find(main, role: kAXRadioButtonRole, where: { $0 == "Precision" }) { _ = app.press(r) }
    closeWindow()
    if app.menu("Progress"), let panel = until(8, { app.window(width: 380...420) }),
       let door = until(6, { find(panel, role: kAXButtonRole, where: { $0.contains("See your full progress") }) }) {
        _ = app.press(door)
        if let w = until(8, { app.window(width: 760...800) }) { main = w; wait(1); fresh("via the dropdown's Progress") }
        else { check(false, "the doorway opens the app window") }
    } else { check(false, "the dropdown opens") }
    // 2. Open the App, then the sidebar
    dirty()
    closeWindow()
    if app.menu("Open the App"), let w = until(8, { app.window(width: 760...800) }) {
        main = w; wait(1)
        if let tab = until(6, { find(main, role: kAXRadioButtonRole, where: { $0 == "Progress" }) }) { _ = app.press(tab) }
        _ = until(8, { find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("q — ") }) })
        wait(1)
        fresh("via Open the App, then Progress in the sidebar")
    } else { check(false, "Open the App opens the app window") }
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}

/// The 7-day group of the app's Progress screen. "What Jordan saved you" (minutes,
/// always on) shows with the speed switch OFF; "Typing speed" (words a minute) is
/// off by default and, once on, is the only words-a-minute number on the screen.
func speedLock(_ plan: SpeedPlan) -> Never {
    guard app.menu("Open the App"), let opened = until(8, { app.window(width: 760...800) }) else {
        check(false, "Open the App opens the app window"); finish(1)
    }
    let main = opened
    AXUIElementPerformAction(main, kAXRaiseAction as CFString)
    wait(1)
    func all() -> String { packed(screenText(main)) }
    func has(_ s: String) -> Bool { until(4, { all().lowercased().contains(packed(s).lowercased()) ? true : nil }) != nil }
    func lacks(_ s: String) -> Bool { wait(0.6); return !all().lowercased().contains(packed(s).lowercased()) }
    func at(_ s: String) -> CGRect? { find(main, where: { $0 == s || $0.hasPrefix(s) }).flatMap { frame($0.element) } }
    func go(_ tab: String) {
        if let t = until(6, { find(main, role: kAXRadioButtonRole, where: { $0 == tab }) }) { _ = app.press(t) }
        wait(1.2)
    }
    func onProgress() {
        go("Progress"); _ = until(10, { find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("q — ") }) }); wait(1.5)
    }
    // What only the typing speed says. Settings' own switch and description say
    // "typing speed", so there that title is not a sign.
    let typingTokens = ["words a minute", "while you’re actively typing", "Counted the standard way", "Typing speed"]
    func noTyping(_ where_: String, settings: Bool = false) {
        let found = typingTokens.filter { !(settings && $0 == "Typing speed") }.filter { all().lowercased().contains(packed($0).lowercased()) }
        check(found.isEmpty, "\(where_): no typing speed, no words-a-minute number", "\(found) in \(screenText(main))")
    }
    /// The words-a-minute numbers on the whole screen, each distinct one once.
    func wpmNumbers() -> Set<String> {
        let text = screenText(main)
        let re = try! NSRegularExpression(pattern: "(\\d+) words a minute")
        return Set(re.matches(in: text, range: NSRange(text.startIndex..., in: text)).map { String(text[Range($0.range(at: 1), in: text)!]) })
    }
    func switchNode() -> Node? {
        nodes(main).first { $0.texts.contains("Show my typing speed") && [kAXCheckBoxRole, "AXSwitch", kAXButtonRole, "AXToggle"].contains($0.role) }
    }
    func switchOn() -> Bool? {
        guard let n = switchNode() else { return nil }
        return (attr(n.element, kAXValueAttribute) as? NSNumber).map { $0.intValue == 1 }
    }
    let savedT = "What Jordan saved you", typingT = "Typing speed"
    let wordsT = "Your most-slipped words", recoverT = "Your recovery", noticeT = "What I’m noticing", plateT = "What I’ve taken off your plate"
    /// "What Jordan saved you": minutes only, labelled an estimate for the last 7 days.
    func checkSaved(_ minutes: Int?, _ when: String) {
        if let m = minutes {
            let line = "About \(m) \(m == 1 ? "minute" : "minutes") of backspacing and retyping."
            check(has(savedT) && has(line), "\(when): “What Jordan saved you — \(line)”", screenText(main))
            check(has("An estimate · last 7 days") && has("Built only from the fixes I made in the last 7 days, at your own typing rate. It leaves out the time you’d spend noticing a slip and going back to it, so it reads low."),
                  "...labelled an estimate, last 7 days, with what it leaves out", screenText(main))
            check(lacks("About 0 minute") && lacks("With Jordan"), "...never “about 0”, and no with/without pair", screenText(main))
        } else {
            for t in [savedT, "of backspacing and retyping", "With Jordan"] {
                check(lacks(t), "\(when): no “\(t)”", screenText(main))
            }
            let said = all().lowercased()
            let found = ["not enough", "coming soon", "will appear", "no data", "nothing yet"].filter { said.contains(packed($0)) }
            check(found.isEmpty, "...and no placeholder in its place", "\(found)")
        }
    }

    // Off by default: no typing speed on Today, Progress or Settings.
    noTyping("Today, by default")
    onProgress()
    check(has(wordsT) && has(plateT), "Progress is up, with its sections", screenText(main))
    noTyping("Progress, by default")
    // ...but what Jordan saved you is not behind the switch.
    checkSaved(plan.saved, "with the speed switch OFF")
    check(wpmNumbers().isEmpty, "...and with the switch off there is no words-a-minute number at all", "\(wpmNumbers())")
    go("Settings")
    check(has("Show my typing speed"), "Settings has “Show my typing speed”", screenText(main))
    check(switchOn() == false, "...and it is off by default", "\(String(describing: switchOn()))")
    noTyping("Settings, by default", settings: true)

    if plan.turnOn {
        if let n = switchNode() { _ = app.press(n) } else { check(false, "the switch can be pressed", screenText(main)) }
        check(until(4, { switchOn() == true ? true : nil }) != nil, "pressing it turns it on", "\(String(describing: switchOn()))")
    }
    onProgress()
    checkSaved(plan.saved, "with the speed switch \(plan.turnOn ? "on" : "off")")
    if let w = plan.wpm {
        check(has(typingT) && has("about \(w) words a minute"), "the typing speed is the real computed \(w)", screenText(main))
        check(has("while you’re actively typing · last 7 days"), "...labelled while you’re actively typing, last 7 days", screenText(main))
        check(has("Counted the standard way — five keystrokes to a word — and only while you’re typing, so long pauses are left out. It’s how fast you type when you’re typing, not your pace over a whole sitting."),
              "...with the how-it's-counted note", screenText(main))
        check(wpmNumbers() == [String(w)], "...and it is the ONLY words-a-minute number on the screen", "\(wpmNumbers())")
        let keys = "qwertyuiopasdfghjklzxcvbnm".compactMap { ch in find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("\(ch) — ") }) }
        let board = keys.compactMap { frame($0.element) }.reduce(CGRect.null) { $0.union($1) }
        let accuracy = find(main, role: kAXStaticTextRole, where: { $0.hasSuffix("words with no corrected slip · last 7 days") }).flatMap { frame($0.element) }
        let title = at(typingT)
        check(accuracy != nil && title != nil && accuracy!.minY < title!.minY, "the typing speed sits below the accuracy", "\(String(describing: accuracy)) \(String(describing: title))")
        check(title != nil && title!.minY > board.maxY, "...and not under the keyboard", "\(String(describing: title)) keyboard \(board)")
    } else {
        noTyping("the typing speed is off or below its bar")
        check(wpmNumbers().isEmpty, "...so there is no words-a-minute number", "\(wpmNumbers())")
        let said = all().lowercased()
        let found = ["not enough", "coming soon", "will appear", "no data", "nothing yet"].filter { said.contains(packed($0)) }
        check(found.isEmpty, "...and no placeholder in its place", "\(found)")
    }
    // The groups, in order: 28-day (noticing, plate) then 7-day (saved, typing speed).
    let ys = [wordsT, recoverT, noticeT, plateT, plan.saved != nil ? savedT : nil, plan.wpm != nil ? typingT : nil]
        .compactMap { $0 }.map { (name: $0, y: at($0)?.minY) }
    check(ys.allSatisfy { $0.y != nil } && zip(ys, ys.dropFirst()).allSatisfy { $0.y! < $1.y! },
          "the sections run: \(ys.map { $0.name }.joined(separator: " → "))", "\(ys)")
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}

// ---- a replaced sandbox starts clean -----------------------------------------
/// Does the bundle id's SHARED web storage (the one the installed app uses, and
/// every run that is not given a storage of its own) hold the typing-speed
/// switch? Read from a copy of the files, with sqlite3, read-only.
func sharedStoreHoldsSpeedSwitch() -> Bool {
    let root = NSHomeDirectory() + "/Library/WebKit/app.tencalmdigits.uilock/WebsiteData/Default"
    let copy = FileManager.default.temporaryDirectory.appendingPathComponent("ui-lock-store-\(getpid())")
    try? FileManager.default.removeItem(at: copy)
    try? FileManager.default.createDirectory(at: copy, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: copy) }
    guard let walk = FileManager.default.enumerator(atPath: root) else { return false }
    for case let rel as String in walk where rel.contains("LocalStorage/localstorage.sqlite3") {
        try? FileManager.default.copyItem(atPath: root + "/" + rel, toPath: copy.appendingPathComponent(rel.replacingOccurrences(of: "/", with: "_")).path)
    }
    let files = (try? FileManager.default.contentsOfDirectory(atPath: copy.path)) ?? []
    for f in files where f.hasSuffix("localstorage.sqlite3") {
        let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/bin/sqlite3")
        p.arguments = ["-readonly", copy.appendingPathComponent(f).path, "select count(*) from ItemTable where key='ta.showSpeed'"]
        let out = Pipe(); p.standardOutput = out; p.standardError = Pipe()
        try? p.run(); p.waitUntilExit()
        let text = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
        if (Int(text.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0) > 0 { return true }
    }
    return false
}

/// The typing-speed switch lives in the webview's own storage, which used to be
/// shared by every run of the app. Here: turn it on; run again on the same folder
/// (the choice stays); then replace the sandbox — delete the folder and make it
/// again, the way a fresh copy is made — and it must read OFF. `carry` keeps the
/// folder and only swaps its files in place, so the storage is carried over and
/// the lock must see the ON that should have been cleared (RED).
func cleanLock(carry: Bool) throws -> Never {
    func open(_ a: App) -> AXUIElement? {
        guard until(20, { a.logText.contains("capture health -> Live") ? true : nil }) != nil,
              !a.logText.contains(NSHomeDirectory() + "/.typeassist/") else { return nil }
        a.askForAccessibility()
        guard a.menu("Open the App"), let w = until(8, { a.window(width: 760...800) }) else { return nil }
        AXUIElementPerformAction(w, kAXRaiseAction as CFString)
        wait(1)
        if let t = until(6, { find(w, role: kAXRadioButtonRole, where: { $0 == "Settings" }) }) { _ = a.press(t) }
        wait(1.2)
        return w
    }
    func switchNode(_ w: AXUIElement) -> Node? {
        nodes(w).first { $0.texts.contains("Show my typing speed") && [kAXCheckBoxRole, "AXSwitch", kAXButtonRole, "AXToggle"].contains($0.role) }
    }
    func state(_ w: AXUIElement) -> Bool? {
        guard let n = until(6, { switchNode(w) }) else { return nil }
        return (attr(n.element, kAXValueAttribute) as? NSNumber).map { $0.intValue == 1 }
    }
    app.quit()
    func launch(_ n: String) throws -> App { try App(binary: binary, dataDir: dataDir.path, log: work.appendingPathComponent("app-\(mode)-\(n).log")) }
    // First run: the default, then turn it on.
    var a = try launch("1")
    guard let w1 = open(a) else { check(false, "the first run comes up"); a.quit(); exit(1) }
    check(state(w1) == false, "a new sandbox starts with the switch off", "\(String(describing: state(w1)))")
    if let n = switchNode(w1) { _ = app.press(n) }
    check(until(4, { state(w1) == true ? true : nil }) != nil, "pressing it turns it on")
    wait(5)   // let the web view write its storage before the app is stopped
    a.quit()
    // Same folder again: the user's own choice persists.
    a = try launch("2")
    guard let w2 = open(a) else { check(false, "the second run comes up"); a.quit(); exit(1) }
    check(state(w2) == true, "run again on the same folder: the choice stays on", "\(String(describing: state(w2)))")
    // A run given its own storage must never write the shared one, which is the
    // installed app's: nothing a test build does may reach it.
    check(!sharedStoreHoldsSpeedSwitch(), "the switch was written to the sandbox's own storage, not the shared one the installed app uses")
    a.quit()
    // The sandbox is replaced.
    if carry {
        for f in (try? FileManager.default.contentsOfDirectory(atPath: dataDir.path)) ?? [] {
            try? FileManager.default.removeItem(at: dataDir.appendingPathComponent(f))
        }
    } else {
        try? FileManager.default.removeItem(at: dataDir)
    }
    wait(1.5)
    try writeFixture(dataDir, broken: "speed_off")
    a = try launch("3")
    guard let w3 = open(a) else { check(false, "the replaced sandbox comes up"); a.quit(); exit(1) }
    let ids = (1...3).map { n -> String in
        let t = (try? String(contentsOf: work.appendingPathComponent("app-\(mode)-\(n).log"), encoding: .utf8)) ?? ""
        return t.components(separatedBy: "\n").first { $0.contains("SANDBOX_STORE") }.map { String($0.suffix(34)) } ?? "none"
    }
    check(state(w3) == false, "a replaced sandbox starts with the switch off", "\(String(describing: state(w3))) storage ids \(ids)")
    go3: do {
        // And nothing speed-like is on its Progress screen.
        if let t = until(6, { find(w3, role: kAXRadioButtonRole, where: { $0 == "Progress" }) }) { _ = a.press(t) }
        wait(2)
        let said = packed(screenText(w3)).lowercased()
        check(!said.contains("words a minute"), "...and Progress shows no speed", screenText(w3))
    }
    a.quit()
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    exit(failures == 0 ? 0 : 1)
}

/// The "Your words" group in Settings, on the real screen: six made-up learned words,
/// each with a Remove button; what pressing it (and Space, and Return) does; what the
/// file and the log say; where focus goes; and that the macOS dictionary is untouched.
func wordsLock(none: Bool) -> Never {
    guard app.menu("Open the App"), let w = until(8, { app.window(width: 760...800) }) else {
        check(false, "Open the App opens the app window"); print("UI LOCK: RED (\(failures))"); finish(1)
    }
    AXUIElementPerformAction(w, kAXRaiseAction as CFString)
    wait(1)
    if let t = until(6, { find(w, role: kAXRadioButtonRole, where: { $0 == "Settings" }) }) { _ = app.press(t) }
    wait(1.5)
    func text() -> String { packed(screenText(w)) }
    func button(_ word: String) -> Node? { find(w, role: kAXButtonRole, where: { $0 == "Unpin \(word)" }) }
    func buttons() -> [Node] { nodes(w).filter { $0.role == kAXButtonRole && $0.texts.contains { $0.hasPrefix("Unpin ") } } }
    func undoButton() -> Node? { find(w, role: kAXButtonRole, where: { $0 == "Undo" }) }
    func order() -> [String] { buttons().compactMap { n in n.texts.first { $0.hasPrefix("Unpin ") }.map { String($0.dropFirst(6)) } } }
    func focusText() -> String {
        guard let f = attr(app.ax, kAXFocusedUIElementAttribute) else { return "" }
        let e = f as! AXUIElement
        return [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].map { str(e, $0) }.joined(separator: " ")
    }
    _ = until(8, { text().contains(packed("Your Typing Data")) ? true : nil })
    check(text().contains(packed("Your Typing Data")), "Settings has loaded")
    if none {
        check(!text().contains(packed("Words Jordan learned")), "no learned words: no “Words Jordan learned” group, and no placeholder")
        check(buttons().isEmpty && undoButton() == nil, "...and no pins and no Undo")
        print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))"); finish(failures == 0 ? 0 : 1)
    }
    func unpinnedLine(_ word: String) -> String { "Unpinned “\(word)”. I’ll offer fixes for it again, and I won’t learn it again." }
    func restoredLine(_ word: String) -> String { "Put “\(word)” back. I won’t correct it." }
    func gone(_ word: String) -> Bool { until(5, { button(word) == nil ? true : nil }) != nil }
    func back(_ word: String) -> Bool { until(5, { button(word) != nil ? true : nil }) != nil }
    func said(_ line: String) -> Bool { until(5, { text().contains(packed(line)) ? true : nil }) != nil }
    func file(_ dir: URL) -> (words: Set<String>, pinned: Set<String>, removed: Set<String>) {
        guard let d = try? Data(contentsOf: dir.appendingPathComponent("learned_lexicon.json")),
              let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return ([], [], []) }
        let ws = (o["words"] as? [[String: Any]] ?? []).compactMap { $0["word"] as? String }
        return (Set(ws), Set(o["pinned"] as? [String] ?? []), Set(o["removed"] as? [String] ?? []))
    }
    func fileIs(_ words: Set<String>, pinned: Set<String>? = nil, removed: Set<String>) -> Bool {
        until(5, { () -> Bool? in
            let f = file(dataDir)
            return f.words == words && f.removed == removed && (pinned == nil || f.pinned == pinned!) ? true : nil
        }) != nil
    }
    let all = Set(madeUpWords)

    // ---- the list ----
    check(until(6, { text().contains(packed("Words Jordan learned")) ? true : nil }) != nil, "Settings has a “Words Jordan learned” group")
    check(text().contains(packed("Words I’ve learned from your typing and no longer correct. Unpin one to drop it.")), "...with the sub-line", text())
    check(order() == madeUpWords, "six rows, sorted, each with its own pin", "\(order())")
    let sizes = buttons().compactMap { frame($0.element) }
    check(sizes.count == 6 && sizes.allSatisfy { $0.height >= 44 && $0.width >= 44 }, "every pin is at least 44 × 44", "\(sizes.map { "\(Int($0.width))×\(Int($0.height))" })")
    check(nodes(w).filter { $0.role == kAXButtonRole && $0.texts.contains { $0.hasPrefix("Remove ") } }.isEmpty, "no “Remove” text buttons any more")
    check(undoButton() == nil, "no Undo until something is unpinned")
    let windowsBefore = app.windows.count

    // ---- unpin by click: quillby leaves the list and the file; Undo appears ----
    guard let q = button("quillby") else { check(false, "quillby has a pin"); print("UI LOCK: RED (\(failures))"); finish(1) }
    _ = app.press(q)
    check(gone("quillby"), "unpinning “quillby”: its row goes")
    check(said(unpinnedLine("quillby")), "...and one quiet line says what happened", text())
    let u = until(3, { undoButton() })
    check(u != nil && (u.flatMap { frame($0.element) }.map { $0.height >= 44 && $0.width >= 44 } ?? false), "...with an Undo button at least 44 × 44")
    check(fileIs(all.subtracting(["quillby"]), removed: ["quillby"]), "...the file no longer holds it, it is tombstoned, and the other five are untouched", "\(file(dataDir))")
    check(until(3, { focusText().contains("Unpin vantor") ? true : nil }) != nil, "...focus lands on the next row's pin", focusText())
    check(app.windows.count == windowsBefore && find(w, role: kAXButtonRole, where: { $0 == "Cancel" }) == nil, "...with no dialog, no confirm step")

    // ---- Undo: it comes back, pinned, and NOBODY ELSE leaves ----
    if let u = undoButton() { _ = app.press(u) } else { check(false, "Undo is there to press") }
    check(back("quillby"), "Undo: “quillby” is back")
    check(order() == madeUpWords, "...in its sorted place, and all six rows are still listed", "\(order())")
    check(said(restoredLine("quillby")), "...with one quiet line", text())
    check(fileIs(all, pinned: ["quillby"], removed: []), "...the file holds all six, quillby is pinned and its tombstone is gone — no other word left", "\(file(dataDir))")
    check(until(3, { undoButton() == nil ? true : nil }) != nil, "...and Undo is gone")
    check(until(3, { focusText().contains("Unpin quillby") ? true : nil }) != nil, "...focus lands on its pin", focusText())

    // ---- the keyboard: Space unpins; Shift+Tab from the first row reaches Undo; Return undoes ----
    app.key(49, " ")
    check(gone("quillby"), "Space on the focused pin unpins it")
    if let first = button("brinkle") { AXUIElementSetAttributeValue(first.element, kAXFocusedAttribute as CFString, kCFBooleanTrue) }
    wait(0.4)
    app.key(48, "\t", shift: true)
    check(until(3, { focusText().contains("Undo") ? true : nil }) != nil, "Shift+Tab from the first row reaches Undo", focusText())
    app.key(36, "\r")
    check(back("quillby"), "Return on Undo puts it back")
    check(fileIs(all, pinned: ["quillby"], removed: []), "...and again no other word left", "\(file(dataDir))")

    // ---- the window: Undo is up for a while, then gone; the word stays unpinned ----
    if let z = button("zorbo") { _ = app.press(z) } else { check(false, "zorbo has a pin") }
    check(gone("zorbo"), "unpinning “zorbo”")
    wait(3)
    check(undoButton() != nil, "Undo is still there a few seconds later")
    check(until(12, { undoButton() == nil ? true : nil }) != nil, "...and gone after about ten seconds")
    check(button("zorbo") == nil && fileIs(all.subtracting(["zorbo"]), removed: ["zorbo"]), "...the word stays unpinned", "\(file(dataDir))")

    // ---- down to none: the group stays only for Undo ----
    for word in ["brinkle", "krutrimish", "mopsy", "quillby"] {
        if let b = button(word) { _ = app.press(b) } else { check(false, "\(word) still has its pin") }
        check(gone(word), "unpinning “\(word)”")
    }
    if let b = button("vantor") { _ = app.press(b) } else { check(false, "vantor still has its pin") }
    check(gone("vantor"), "unpinning the last word, “vantor”")
    check(buttons().isEmpty && undoButton() != nil && text().contains(packed("Words Jordan learned")), "with none left the group stays only to offer Undo")
    check(until(3, { focusText().contains("Undo") ? true : nil }) != nil, "...and focus is on Undo", focusText())
    check(fileIs([], removed: all), "the file holds none and all six are tombstoned", "\(file(dataDir))")
    if let u = undoButton() { _ = app.press(u) }
    check(back("vantor"), "Undo brings the last word back")
    check(fileIs(["vantor"], pinned: ["vantor"], removed: all.subtracting(["vantor"])), "...pinned, with its tombstone cleared", "\(file(dataDir))")
    check(until(8, { text().contains(packed("Put “vantor” back")) ? nil : true }) != nil, "...and the note goes by itself")
    check(!app.logText.contains("LEXICON_SAVE_FAILED"), "no save of the words file failed")
    check(macDictionaryStamp() == dictionaryBefore, "the macOS dictionary was never touched", "\(dictionaryBefore) → \(macDictionaryStamp())")
    if failures > 0 { for l in app.logText.components(separatedBy: "\n") where l.contains("LEXICON") { print("  log: \(l.prefix(200))") } }
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}

/// One word in two cases on disk (a file from before case forms were merged) is ONE row
/// in Settings, before and after the engine has rewritten the file, and one unpin takes it.
func wordsCaseLock() -> Never {
    guard app.menu("Open the App"), let w = until(8, { app.window(width: 760...800) }) else {
        check(false, "Open the App opens the app window"); print("UI LOCK: RED (\(failures))"); finish(1)
    }
    AXUIElementPerformAction(w, kAXRaiseAction as CFString)
    wait(1)
    if let t = until(6, { find(w, role: kAXRadioButtonRole, where: { $0 == "Settings" }) }) { _ = app.press(t) }
    wait(1.5)
    func text() -> String { packed(screenText(w)) }
    func button(_ word: String) -> Node? { find(w, role: kAXButtonRole, where: { $0 == "Unpin \(word)" }) }
    func buttons() -> [Node] { nodes(w).filter { $0.role == kAXButtonRole && $0.texts.contains { $0.hasPrefix("Unpin ") } } }
    func order() -> [String] { buttons().compactMap { n in n.texts.first { $0.hasPrefix("Unpin ") }.map { String($0.dropFirst(6)) } } }
    func file() -> (words: [String], removed: Set<String>) {
        guard let d = try? Data(contentsOf: dataDir.appendingPathComponent("learned_lexicon.json")),
              let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return ([], []) }
        let ws = (o["words"] as? [[String: Any]] ?? []).compactMap { $0["word"] as? String }
        return (ws, Set(o["removed"] as? [String] ?? []))
    }
    _ = until(8, { text().contains(packed("Your Typing Data")) ? true : nil })
    check(text().contains(packed("Your Typing Data")), "Settings has loaded")
    check(until(6, { order().count == 2 ? true : nil }) != nil, "two rows, not three: one word in two cases is one row", "\(order())")
    check(order() == ["Glorptix", "krutrimish"], "...and the shown form is the one with the higher tally", "\(order())")
    check(until(10, { file().words.count == 2 ? true : nil }) != nil, "the engine rewrote the file with one entry for the word", "\(file())")
    check(order() == ["Glorptix", "krutrimish"], "...and the list is the same after the rewrite", "\(order())")
    check(app.logText.contains("merged=1"), "the load log says one entry was merged")
    if let b = button("Glorptix") { _ = app.press(b) } else { check(false, "Glorptix has a pin") }
    check(until(5, { button("Glorptix") == nil ? true : nil }) != nil, "unpinning it takes the one row")
    check(until(5, { let f = file(); return f.words == ["krutrimish"] && f.removed == ["glorptix"] ? true : nil }) != nil,
          "...both case forms leave the file, with one lowercase tombstone", "\(file())")
    check(!app.logText.contains("LEXICON_SAVE_FAILED"), "no save of the words file failed")
    print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
    finish(failures == 0 ? 0 : 1)
}
if mode == "words_case" { wordsCaseLock() }
if mode.hasPrefix("words") { wordsLock(none: mode == "words_none") }
if mode == "clean" || mode == "s_carry" { try cleanLock(carry: mode == "s_carry") }
if let plan = speedPlan[mode] { speedLock(plan) }
if mode == "demo_real" {
    guard app.menu("Progress"), until(8, { app.window(width: 380...420) }) != nil else { check(false, "the dropdown opens"); finish(1) }
    print("READY: the dropdown is open on a COPY of your real data. Use the menu-bar icon ▸ Progress. This copy closes itself in 25 minutes.")
    wait(1500); finish(0)
}
if mode == "real" { realLock() }
if mode.hasPrefix("demo_view_") {
    guard app.menu("Progress"), until(8, { app.window(width: 380...420) }) != nil else { check(false, "the dropdown opens"); finish(1) }
    print("READY: the dropdown is open on a made-up \(mode == "demo_view_both" ? "earned" : "new") history. Use the menu-bar icon ▸ Progress. This copy closes itself in 25 minutes.")
    wait(1500); finish(0)
}
if mode.hasPrefix("view_") { viewLock() }
if mode.hasPrefix("rich") || mode.hasPrefix("s_rich") || mode == "demo_rich" { richLock() }
if mode == "quiet" || mode == "q_over" || mode.hasPrefix("story") || mode.hasPrefix("s_") { storyLock() }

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
/// The Coordination and Precision rows are buttons, which read as one name
/// ("Coordination 99.0% words with no letter-order slip").
func rowPlace(_ name: String) -> CGRect? { find(panel, role: kAXButtonRole, where: { $0.hasPrefix("\(name) ") }).flatMap { frame($0.element) } }
let dates = DateFormatter(); dates.dateFormat = "EEEE, d MMMM"
check(says("Progress") && says(dates.string(from: Date())), "header: Progress and today's date", screenText(panel))
if mode == "steady" || mode == "noisy" {
    check(says("Here’s your week") && says("Your last seven days of typing, just as they went."),
          "two alike weeks: the plain headline", screenText(panel))
    check(!text(panel).contains(packed("coming back")) && !text(panel).contains("Fewer"),
          "...and nothing is compared", screenText(panel))
} else {
    check(says("Your hands are coming back") && says("Fewer of your words needed a correction than the week before."),
          "a clearly better week: the headline and its comparison", screenText(panel))
}
check(says("Accuracy") && place("94%") != nil, "hero: accuracy 94%", screenText(panel))
/// The hero's number, for comparing with the app screen's header.
let heroLabel = nodes(panel).first { $0.role == kAXStaticTextRole && $0.texts.contains { $0.range(of: "^\\d+%$", options: .regularExpression) != nil } }?.texts.first ?? ""
check(says("words with no corrected slip · last 7 days"), "the hero says what it counts")
check(says("Coordination 99.0% words with no letter-order slip"), "coordination as accuracy, with what it counts", screenText(panel))
check(says("Precision 94.9% words with no wrong, extra or missing letter"), "precision as accuracy, with what it counts", screenText(panel))
check(says("1,101") && says("words so far today"), "today's words", screenText(panel))
check(says("See your full progress →") && says("your keys, and the words behind them, in the app."), "the doorway and its line", screenText(panel))

let gone = ["Statistics", "Impact", "Slip rate", "Words — last 7 days", "per-key", "top 5", "press 1 / 2"]
let still = gone.filter { text(panel).contains(packed($0)) }
check(still.isEmpty && !nodes(panel).contains { ["AXTabGroup", "AXRadioButton", "AXCheckBox"].contains($0.role) },
      "tabs, bars, sparklines, keyboard and top-5 list are gone", "\(still)")
let early = ["insight", "speed", "words a minute", "WPM"]
check(early.allSatisfy { !screenText(panel).localizedCaseInsensitiveContains($0) }, "nothing from later sub-builds", screenText(panel))

// Silence: nothing earned, so nothing anywhere.
wait(2)
check(app.statusItem().contains("TenCalmDigits") && !dotLit(), "silent: the menu-bar icon says its name and nothing new", app.statusItem())
check(marker(panel) == nil, "silent: no \"new\" marker", screenText(panel))
check(!dotLines().isEmpty && !dotLines().contains { $0.contains("lit=true") }, "silent: the icon never held a dot", dotLines().joined(separator: " / "))
if let counted = place("words with no corrected slip · last 7 days"), let c = rowPlace("Coordination") {
    let between = nodes(panel).filter { n in !n.texts.isEmpty && (frame(n.element).map { $0.height > 0 && $0.minY >= counted.maxY && $0.maxY <= c.minY } ?? false) }
    check(between.isEmpty, "silent: the space under the hero is empty", "\(between.map { $0.texts })")
} else { check(false, "silent: the space under the hero can be located", screenText(panel)) }
check(shownRules(dataDir).isEmpty, "silent: nothing is marked shown", "\(shownRules(dataDir))")
check(!menuDotLines().isEmpty && !menuDotLines().contains { $0.contains("lit=true") }, "silent: no menu entry ever held a dot", menuDotLines().joined(separator: " / "))
check(until(8, { gutter(progressLit: false, correctionsOn: false).0 ? true : nil }) != nil,
      "every menu entry's text is in line; the status dot is drawn in the gutter", gutter(progressLit: false, correctionsOn: false).1)

let window = frame(panel)!
let outside = nodes(panel).filter { n in !n.texts.isEmpty && (frame(n.element).map { !window.insetBy(dx: -1, dy: -1).contains($0) } ?? false) }
check(outside.isEmpty, "everything is inside the window — nothing to scroll", "\(outside.map { $0.texts })")
check(!nodes(panel).contains { $0.role == "AXScrollBar" }, "no scroll bar")
if let h = place("Accuracy"), let big = place("94%"), let counted = place("words with no corrected slip · last 7 days"),
   let c = rowPlace("Coordination"), let pr = rowPlace("Precision"),
   let t = find(panel, role: kAXStaticTextRole, where: { $0.hasPrefix("1,101") }).flatMap({ frame($0.element) }),
   let door = find(panel, role: kAXButtonRole, where: { $0.contains("See your full progress") }).flatMap({ frame($0.element) }) {
    check(h.minY < big.minY && big.minY < c.minY && c.minY < pr.minY && pr.minY < t.minY && t.maxY <= door.minY,
          "top to bottom: accuracy, coordination, precision, words, doorway")
    check(c.minY - counted.maxY >= 80, "room is kept under the hero for the insight sentence", "\(c.minY - counted.maxY)")
    check(big.height >= 60, "the hero number is large", "\(big)")
    check(window.maxY - door.maxY <= 30 && door.height >= 44, "the doorway sits at the bottom and is a large target", "\(door)")
} else {
    let missing = ["Accuracy", "94%", "words with no corrected slip · last 7 days"].filter { place($0) == nil } + ["Coordination", "Precision"].filter { rowPlace($0) == nil }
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
check(nodes(panel).filter { $0.role == kAXButtonRole }.count == 5, "five controls: close, the toggle to the full report, the two rows, the doorway")
let rowFrames = ["Coordination", "Precision"].compactMap { n in find(panel, role: kAXButtonRole, where: { $0.hasPrefix(n) }).flatMap { frame($0.element) } }
check(rowFrames.count == 2 && rowFrames.allSatisfy { $0.height >= 44 && window.contains($0) }, "the Coordination and Precision rows are large buttons", "\(rowFrames)")
check(focusIs("See your full progress"), "on open, focus is on the doorway", focused())
app.key(48)
check(focusIs("Close progress"), "Tab moves to close", focused())
app.key(48)
check(focusIs("Show full report"), "Tab reaches the toggle", focused())
app.key(48)
check(focusIs("Coordination"), "Tab reaches the Coordination row", focused())
app.key(48)
check(focusIs("Precision"), "Tab reaches the Precision row", focused())
app.key(48)
check(focusIs("See your full progress"), "Tab returns to the doorway: focus stays inside", focused())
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
let coordLine = "Keys in letter-order slips, where two neighbouring letters swapped. Shaded by your recent typing."
let precLine = "Keys that came out as another key. Shaded by your recent typing."
let different = "The keys sentence in the menu-bar view counts the last 28 complete days evenly, so it may name different keys."
/// The header reads as one piece of text: "94% words with no corrected slip · last 7 days".
func mainText(_ s: String) -> Node? { find(main, role: kAXStaticTextRole, where: { $0 == s || $0.hasPrefix("\(s) ") || $0.hasSuffix(" \(s)") }) }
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
let mainWindow = frame(main)!
/// Where the page title sits in the window on arrival: the top of the screen.
/// (The title, not a key: the two lenses' captions differ in length, so the keys
/// sit a line higher on one.)
func titleTop(_ w: AXUIElement) -> CGFloat? {
    nodes(w).filter { $0.role == kAXStaticTextRole && $0.texts.contains("Progress") }
        .compactMap { frame($0.element) }
        .first { f in frame(w).map { f.minX > $0.minX + 200 && f.height < 60 } ?? false }
        .flatMap { t in frame(w).map { t.minY - $0.minY } }
}
let topY = titleTop(main) ?? 0
let counts = "words with no corrected slip · last 7 days"
check(!heroLabel.isEmpty && find(main, role: kAXStaticTextRole, where: { $0 == "\(heroLabel) \(counts)" }) != nil,
      "the header's accuracy is the menu-bar view's: same number, same window (\(heroLabel))", screenText(main))
let titles = nodes(main).filter { $0.texts.contains("Progress") && (frame($0.element).map { $0.minX > mainWindow.minX + 200 && $0.height < 60 } ?? false) }.compactMap { frame($0.element) }
if let title = titles.first, let acc = find(main, role: kAXStaticTextRole, where: { $0 == "\(heroLabel) \(counts)" }).flatMap({ frame($0.element) }), frames.count == 26,
   let space = find(main, role: kAXCheckBoxRole, where: { $0.hasPrefix("Space bar — ") }).flatMap({ frame($0.element) }) {
    check(acc.maxX > mainWindow.midX && acc.minY < frames[0].minY, "the accuracy sits quietly in the header, right-aligned above the map", "\(acc)")
    let board = frames.reduce(space) { $0.union($1) }
    let content = (title.minX + acc.maxX) / 2
    check(abs(board.midX - content) <= 8, "the keyboard is centred in the screen", "keyboard \(board.midX) content \(content)")
    check(board.maxY <= mainWindow.maxY - 8, "the whole keyboard is above the fold", "\(board.maxY) vs \(mainWindow.maxY)")
} else { check(false, "the header, keyboard and space bar can be located", "\(titles) \(frames.count)") }
check(shows(coordLine) && shows(different), "the Coordination lens says what it counts, and that the keys sentence may differ", screenText(main))
check(shows("tehcorrectedtothe") && shows("freindcorrectedtofriend"), "both letter-order words are listed at first", screenText(main))
if let k = mapKey("h") {
    check(app.press(k), "a key can be pressed")
    check(shows("The h key"), "pressing h picks the h key", screenText(main))
    check(mainText("The h key").flatMap { frame($0.element) }.map { $0.maxY <= mainWindow.maxY } == true, "the words behind the key start above the fold", "\(String(describing: mainText("The h key").flatMap { frame($0.element) }))")
    check(shows("tehcorrectedtothe") && !rows().contains("freind"), "only the words behind h are listed", screenText(main))
} else { check(false, "the h key is found", screenText(main)) }
if let lens = find(main, role: kAXRadioButtonRole, where: { $0 == "Precision" }), app.press(lens), let k = mapKey("o") {
    _ = app.press(k)
    check(shows("wprdcorrectedtoword") && !rows().contains("tehcorrected"), "the Precision lens lists the made-up wrong-key word under o", screenText(main))
    check(shows(precLine) && !rows().contains(packed(coordLine)) && shows(different), "the Precision lens says what it counts instead", screenText(main))
} else { check(false, "the Precision lens and the o key can be pressed", screenText(main)) }

// -- the dropdown's rows open the app on their lens ----------------------------
func lensOn(_ w: AXUIElement) -> String {
    ["Coordination", "Precision"].first { name in
        find(w, role: kAXRadioButtonRole, where: { $0 == name }).flatMap { attr($0.element, kAXValueAttribute) as? NSNumber }?.intValue == 1
    } ?? "none"
}
func closeMain(_ w: AXUIElement) {
    if let b = attr(w, kAXCloseButtonAttribute) { AXUIElementPerformAction(b as! AXUIElement, kAXPressAction as CFString) }
    check(until(4, { app.window(width: 760...800) == nil ? true : nil }) != nil, "the app window closes")
}
func tapRow(_ name: String) -> AXUIElement? {
    guard let p = reopen(), let row = find(p, role: kAXButtonRole, where: { $0.hasPrefix(name) }) else { check(false, "the \(name) row is found"); return nil }
    _ = until(4, { frame(row.element) })
    AXUIElementPerformAction(row.element, kAXPressAction as CFString)
    return until(8, { app.window(width: 760...800) })
}
closeMain(main)
if let w = tapRow("Precision") {
    check(until(4, { lensOn(w) == "Precision" ? true : nil }) != nil, "tapping the Precision row opens the app on the Precision lens", lensOn(w))
    check(until(4, { screenText(w).contains("wprd") ? true : nil }) != nil && !screenText(w).contains("tehcorrected"), "...with the Precision words listed", screenText(w))
    check(closed(), "...and the dropdown closes")
} else { check(false, "tapping the Precision row opens the app window") }
closeMain(until(2, { app.window(width: 760...800) }) ?? main)
if let w = tapRow("Coordination") {
    check(until(4, { lensOn(w) == "Coordination" ? true : nil }) != nil, "tapping the Coordination row opens the app on the Coordination lens, even after Precision", lensOn(w))
    check(until(4, { screenText(w).contains("teh") ? true : nil }) != nil && !screenText(w).contains("wprd"), "...with the letter-order words listed", screenText(w))
} else { check(false, "tapping the Coordination row opens the app window") }

// -- arriving, landing and changing lens all show the keyboard first -----------
func keyTop(_ w: AXUIElement) -> CGFloat? { titleTop(w) }
func atTop(_ w: AXUIElement) -> Bool { until(4, { keyTop(w).map { abs($0 - topY) <= 3 } == true ? true : nil }) != nil }
func scrolled(_ w: AXUIElement) -> Bool { until(4, { keyTop(w).map { $0 < topY - 40 } == true ? true : nil }) != nil }
/// Read down the word list: bring a word near its end into view; if that does
/// nothing, turn the mouse wheel over the window.
func scrollDown(_ w: AXUIElement, to word: String) -> Bool {
    if let row = find(w, where: { $0.contains(word) }) { AXUIElementPerformAction(row.element, "AXScrollToVisible" as CFString) }
    if scrolled(w) { return true }
    if let f = frame(w), let e = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: -500, wheel2: 0, wheel3: 0) {
        e.location = CGPoint(x: f.midX + 100, y: f.midY)
        e.postToPid(app.pid)
    }
    return scrolled(w)
}
/// The preview shows five words; reading down needs the whole list.
func expandAll(_ w: AXUIElement) {
    if let b = find(w, role: kAXButtonRole, where: { $0.hasPrefix("See all") }) { _ = app.press(b) }
}
func press(_ w: AXUIElement, _ role: String, _ text: String) -> Bool {
    guard let n = find(w, role: role, where: { $0 == text }) else { return false }
    return app.press(n)
}
if var cur = until(2, { app.window(width: 760...800) }) {
    expandAll(cur)
    check(scrollDown(cur, to: "jsut"), "reading down the Coordination word list scrolls the screen", "\(String(describing: keyTop(cur))) vs \(topY)")
    check(press(cur, kAXRadioButtonRole, "Precision") && atTop(cur), "switching the lens snaps back to the keyboard", "\(String(describing: keyTop(cur))) vs \(topY)")
    expandAll(cur)
    check(scrollDown(cur, to: "amd"), "reading down the Precision word list scrolls the screen", "\(String(describing: keyTop(cur))) vs \(topY)")
    closeMain(cur)
    if let w = tapRow("Coordination") {
        cur = w
        check(until(4, { lensOn(w) == "Coordination" ? true : nil }) != nil && atTop(w), "tapping a dropdown row lands on its lens at the keyboard", "\(lensOn(w)) \(String(describing: keyTop(w))) vs \(topY)")
        expandAll(w)
        check(scrollDown(w, to: "jsut"), "reading down again scrolls the screen", "\(String(describing: keyTop(w))) vs \(topY)")
        closeMain(w)
        if reopen() != nil {
            _ = focusIs("See your full progress")
            app.key(36, "\r")
            if let w2 = until(8, { app.window(width: 760...800) }) {
                cur = w2
                check(atTop(w2), "opening Progress from the dropdown's doorway lands at the keyboard", "\(String(describing: keyTop(w2))) vs \(topY)")
                expandAll(w2)
                check(scrollDown(w2, to: "jsut"), "reading down once more scrolls the screen", "\(String(describing: keyTop(w2))) vs \(topY)")
                // Settings is taller than Today, so it keeps the panel's scroll position.
                _ = press(w2, kAXRadioButtonRole, "Settings"); wait(0.8)
                check(press(w2, kAXRadioButtonRole, "Progress") && atTop(w2), "going to Progress from the sidebar lands at the keyboard", "\(String(describing: keyTop(w2))) vs \(topY)")
            } else { check(false, "the doorway opens the app window") }
        } else { check(false, "the dropdown reopens") }
    } else { check(false, "tapping the Coordination row opens the app window") }
} else { check(false, "the app window is still open for the scroll checks") }

print(failures == 0 ? "UI LOCK: GREEN" : "UI LOCK: RED (\(failures))")
finish(failures == 0 ? 0 : 1)
