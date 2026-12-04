// Delete-and-retype recovery on the REAL Claude app's message box. Run via
// ./claude-recovery.sh — never directly.
//
// Needs: the Claude app in front, a NEW EMPTY message box focused, hands off the
// keyboard while it runs. It never types if the box is not empty, never presses
// Return, clears only what it typed, and saves/restores the clipboard.
//
// Only a box that ANSWERS caret reads can prove anything here (a blind box
// applies on the engine's count either way): otherwise it says NOT PROVEN.
//
// Keys are posted straight to the Claude process, so they never pass the session
// event tap (an installed Jordan cannot see or learn from them).
import AppKit

setvbuf(stdout, nil, _IONBF, 0)
let bid = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "com.anthropic.claudefordesktop"
guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first else {
    print("PRECONDITION: \(bid) is not running"); exit(2)
}
let pid = app.processIdentifier
/// Spoken cue so nobody has to stare at the screen (the lock needs hands off).
func say(_ s: String) {
    print("SAY: \(s)")
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/bin/say"); p.arguments = [s]
    try? p.run()
}
func wait(_ s: Double) { let end = CFAbsoluteTimeGetCurrent() + s; while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.005, false) } }

// ---- preconditions -------------------------------------------------------------
// Fixed, announced steps — no silent waiting. It says what it needs, and keeps
// checking (up to 3 minutes) until Claude is in front with an EMPTY, FOCUSED box.


let pb = NSPasteboard.general
let saved: [[(NSPasteboard.PasteboardType, Data)]] = (pb.pasteboardItems ?? []).map { it in
    it.types.compactMap { t in it.data(forType: t).map { (t, $0) } } }
func restoreClipboard() {
    pb.clearContents()
    for item in saved { let n = NSPasteboardItem(); for (t, d) in item { n.setData(d, forType: t) }; pb.writeObjects([n]) }
}
let source = CGEventSource(stateID: .privateState)
var lastKey = 0.0
let guardUnderTest = AcceptGuard(
    readCaret: { AcceptGuard.caret(ofApp: pid) },
    secondsSinceKeyDown: { CFAbsoluteTimeGetCurrent() - lastKey },
    frontPid: { NSWorkspace.shared.frontmostApplication?.processIdentifier })

/// The box the run started in. Once known, nothing is typed or cleared anywhere
/// else: losing it stops the run (a later Select-All + Delete could hit a draft).
var box: AXUIElement?
func focusedElement() -> AXUIElement? {
    var f: CFTypeRef?
    guard AXUIElementCopyAttributeValue(AXUIElementCreateApplication(pid), kAXFocusedUIElementAttribute as CFString, &f) == .success,
          let v = f, CFGetTypeID(v) == AXUIElementGetTypeID() else { return nil }
    return (v as! AXUIElement)
}
var step = "setup"
func stopIfLeft() {
    guard let box = box else { return }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
    if front, let now = focusedElement(), CFEqual(now, box) { return }
    restoreClipboard()
    say("Stopped. The message box lost focus.")
    print("INTERRUPTED during \(step): \(front ? "focus left the message box" : "Claude is no longer in front") — this pass proves nothing")
    exit(2)
}
func post(_ code: CGKeyCode, flags: CGEventFlags = [], ch: Character? = nil, checked: Bool = true) {
    if checked { stopIfLeft() }
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        e.flags = flags
        if let ch = ch { var u = Array(String(ch).utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u) }
        e.postToPid(pid)
    }
}
/// One key, reported to the guard as the event tap would.
func key(_ code: CGKeyCode, _ ch: Character? = nil, option: Bool = false, checked: Bool = true) {
    if checked { stopIfLeft() }
    lastKey = CFAbsoluteTimeGetCurrent()
    guardUnderTest.hardwareKey(ch == " " ? 49 : Int64(code), shortcut: false, option: option)
    post(code, flags: option ? .maskAlternate : [], ch: ch, checked: false)
}
func type(_ s: String, gap: Double = 0.11) { for c in s { key(0, c); wait(gap) } }
func back(_ n: Int) { for _ in 0..<n { key(51); wait(0.12) } }
func readBox() -> String? {
    pb.clearContents(); pb.setString("\u{1}marker", forType: .string)
    let before = pb.changeCount
    post(0, flags: .maskCommand); wait(0.15); post(8, flags: .maskCommand); wait(0.5)
    return pb.changeCount == before ? nil : pb.string(forType: .string)
}
func clearBox() { post(0, flags: .maskCommand); wait(0.15); post(51); wait(0.4) }   // only ever after we typed into an empty box
func fresh() { clearBox(); guardUnderTest.caretRelocated(); wait(0.3) }

say("Switch to the Claude app. Click inside a new, empty message box. Then hands off.")
var ready = false
var lastNag = 0.0
let deadline = CFAbsoluteTimeGetCurrent() + 180
var inFrontFor = 0.0
while CFAbsoluteTimeGetCurrent() < deadline {
    if NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
        inFrontFor = 0
        wait(0.5); continue
    }
    inFrontFor += 0.5
    if inFrontFor < 2.5 { wait(0.5); continue }            // let the click settle
    let seen = readBox()
    if seen == nil || seen == "\u{1}marker" || seen!.isEmpty { ready = true; break }
    print("not ready: Select-All copied \(seen!.count) characters (focus is not in an empty message box)")
    if CFAbsoluteTimeGetCurrent() - lastNag > 10 { say("Click inside the empty message box."); lastNag = CFAbsoluteTimeGetCurrent() }
    wait(2.5)
}
guard ready else {
    restoreClipboard()
    say("Giving up. I never saw an empty, focused message box. Nothing was typed.")
    print("PRECONDITION: never saw Claude in front with an empty, focused message box in 3 minutes — nothing was typed")
    exit(2)
}
let axApp = AXUIElementCreateApplication(pid)
var manual: CFTypeRef?
AXUIElementCopyAttributeValue(axApp, "AXManualAccessibility" as CFString, &manual)
print("AXManualAccessibility = \((manual as? Bool).map(String.init) ?? "not reported")")
step = "precondition"; fresh(); type("go "); wait(0.4)
guard AcceptGuard.caret(ofApp: pid) != nil else {
    clearBox(); restoreClipboard()
    say("The box is not answering caret reads, so this proves nothing.")
    print("CLAUDE RECOVERY LOCK: NOT PROVEN — the message box is caret-blind right now")
    exit(3)
}
print("precondition ok: the message box answers caret reads (measured path)")
box = focusedElement()
guard box != nil else { restoreClipboard(); print("PRECONDITION: no focused element"); exit(2) }
say("Box is ready. Typing now. Hands off.")

var failures = 0
func verdict(_ ok: Bool, _ what: String, _ detail: String) {
    print("\(ok ? "PASS" : "FAIL")  \(what) — \(detail)")
    if !ok { failures += 1 }
}
/// Shift on the newest sealed word, then do what the helper would do.
@discardableResult
func shift(_ typed: String, _ fixed: String) -> AcceptGuard.Decision {
    wait(0.5)
    let d = guardUnderTest.checkAccept(delete: typed.count + 1, expected: typed.count + 1, alternate: fixed.count + 1)
    switch d {
    case .inject(let n, _), .unverified(let n, _):
        guardUnderTest.willInject(delete: n, replacement: fixed + " ")
        // One unpaced burst, as `Accessibility.injectCorrection` posts it: the guard
        // reads the next word's start 250 ms later and the burst must be done.
        stopIfLeft()
        for _ in 0..<n { key(51, checked: false) }
        for c in fixed + " " { key(0, c, checked: false) }
        wait(0.6)
    case .abort: break
    }
    return d
}
func expectBox(_ name: String, _ want: String, _ d: AcceptGuard.Decision) {
    let got = readBox()
    let measured: Bool = { if case .inject = d { return true } else { return false } }()
    verdict(got == want && measured, name, "\(d) → box [\(got ?? "<nil>")]")
}

step = "typed straight through"; fresh(); type("go bacj "); expectBox("typed straight through", "go back ", shift("bacj", "back"))
step = "typed past, Backspace x5, retype"; fresh(); type("go bacj abc"); back(5); type("j "); expectBox("typed past, Backspace x5, retype", "go back ", shift("bacj", "back"))
step = "retried twice"; fresh(); type("go bacj "); back(2); type("j "); back(2); type("j "); expectBox("retried twice", "go back ", shift("bacj", "back"))
step = "two typos: first, then second"; fresh(); type("go bacj thw "); back(6); type("j "); shift("bacj", "back"); type("thw "); expectBox("two typos: first, then second", "go back the ", shift("thw", "the"))
step = "missing space repaired, then recovery"; fresh(); type("go thequick "); back(6); type(" quick "); type("bacj abc"); back(5); type("j "); expectBox("missing space repaired, then recovery", "go the quick back ", shift("bacj", "back"))
step = "extra space repaired"; fresh(); type("go qu icj "); back(5); type("icj "); expectBox("extra space repaired", "go quick ", shift("quicj", "quick"))
step = "double space"; fresh(); type("go bacj  "); back(3); type("j "); expectBox("double space", "go back ", shift("bacj", "back"))
step = "after Option+Delete"; fresh(); type("go bac xy"); key(51, option: true); wait(0.5); type("bacj ")
let d = shift("bacj", "back")
let left = readBox()
verdict({ if case .abort = d { return true } else { return false } }() && left == "go bac bacj ",
        "after Option+Delete: refused, nothing deleted", "\(d) → box [\(left ?? "<nil>")]")

clearBox(); restoreClipboard()
say(failures == 0 ? "Pass finished. Passed." : "Pass finished. Failed.")
print(failures == 0 ? "CLAUDE RECOVERY LOCK: GREEN" : "CLAUDE RECOVERY LOCK: RED (\(failures))")
exit(failures == 0 ? 0 : 1)
