// Break-it lock on a REAL caret-blind Electron app (the Claude app, or Slack with CLAUDE_BUNDLE_ID) (Electron, accessibility tree OFF — the way
// every user has it). Run via ./claude-lock.sh — never directly.
//
// Needs: the Claude app in front, a NEW EMPTY message box focused, hands off the
// keyboard while it runs (~15 s). It never types if the box is not empty, clears
// only what it typed, and saves/restores the clipboard it reads through.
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
let appName = app.localizedName ?? bid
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
    frontPid: { NSWorkspace.shared.frontmostApplication?.processIdentifier }, frontBundle: { NSWorkspace.shared.frontmostApplication?.bundleIdentifier })
// The same real caret reads, judged as if the frontmost app were NOT the proven one:
// what every other caret-blind surface (untested Electron apps) must keep getting.
let otherSurfaceGuard = AcceptGuard(
    readCaret: { AcceptGuard.caret(ofApp: pid) },
    secondsSinceKeyDown: { CFAbsoluteTimeGetCurrent() - lastKey },
    frontPid: { NSWorkspace.shared.frontmostApplication?.processIdentifier }, frontBundle: { "com.example.untested-electron-app" })

func post(_ code: CGKeyCode, flags: CGEventFlags = [], ch: Character? = nil) {
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        e.flags = flags
        if let ch = ch { var u = Array(String(ch).utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u) }
        e.postToPid(pid)
    }
}
/// A typed key, reported to the guard as the event tap would.
func typeKey(_ c: Character) {
    lastKey = CFAbsoluteTimeGetCurrent()
    guardUnderTest.keyDown(isSpace: c == " ")
    otherSurfaceGuard.keyDown(isSpace: c == " ")
    post(0, ch: c)
}
func type(_ s: String, gap: Double = 0.09) { for c in s { typeKey(c); wait(gap) } }
func readBox() -> String? {
    pb.clearContents(); pb.setString("\u{1}marker", forType: .string)
    let before = pb.changeCount
    post(0, flags: .maskCommand); wait(0.15); post(8, flags: .maskCommand); wait(0.5)
    let r = pb.changeCount == before ? nil : pb.string(forType: .string)
    post(124); wait(0.2)   // Right arrow: collapse the Select-All so a later Backspace is ONE delete
    return r
}
func clearBox() { post(0, flags: .maskCommand); wait(0.15); post(51); wait(0.4) }   // only ever after we typed into an empty box
func fresh() { clearBox(); guardUnderTest.caretRelocated(); otherSurfaceGuard.caretRelocated(); wait(0.3) }

say("Switch to \(appName). Click inside a new, empty message box. Then hands off.")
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
    print("PRECONDITION: never saw \(appName) in front with an empty, focused message box in 3 minutes — nothing was typed")
    exit(2)
}
let axApp = AXUIElementCreateApplication(pid)
var manual: CFTypeRef?
AXUIElementCopyAttributeValue(axApp, "AXManualAccessibility" as CFString, &manual)
guard (manual as? Bool) != true else { restoreClipboard(); print("PRECONDITION: the accessibility tree is ON for \(appName) — this lock is for tree OFF"); exit(2) }
guard AcceptGuard.caret(ofApp: pid) == nil else { restoreClipboard(); print("PRECONDITION: \(appName) exposes a readable caret here — this lock is for the caret-blind case"); exit(2) }
print("precondition ok: tree off, caret unreadable")
say("Box is empty and focused. Typing now. Hands off.")

var failures = 0
func verdict(_ ok: Bool, _ what: String, _ detail: String) {
    print("\(ok ? "PASS" : "FAIL")  \(what) — \(detail)")
    if !ok { failures += 1 }
}
func deleteCount(_ d: AcceptGuard.Decision) -> Int? {
    let s = String(describing: d)
    guard !s.hasPrefix("abort"), let r = s.range(of: #"delete: (\d+)"#, options: .regularExpression) else { return nil }
    return Int(s[r].dropFirst("delete: ".count))
}

// 0. VERIFY, DON'T ASSUME — the unverified path rests on the host not rewriting words.
let bait = "teh adn thier recieve definately wierd tthink "
type(bait); wait(0.5)
let baitBack = readBox()
verdict(baitBack == bait, "\(appName) does not autocorrect or rewrite typed words", "typed [\(bait)] read back [\(baitBack ?? "<nil>")]")
fresh()

// 1. One-word fix: the accept must APPLY (the bug was an abort, no_baseline).
type("opitmal "); wait(0.4)
let d1 = guardUnderTest.checkAccept(delete: 8, expected: 8, alternate: 8)
if let n = deleteCount(d1) {
    for _ in 0..<n { post(51); wait(0.03) }
    for c in "optimal " { post(0, ch: c); wait(0.03) }
    wait(0.5)
}
let after1 = readBox()
verdict(after1 == "optimal ", "one-word accept lands in the real \(appName) box", "\(d1) → box [\(after1 ?? "<nil>")]")
fresh()

// 2. A re-split on the PROVEN blind surface (this app) is PLACED BY COUNT, on the real box.
//    Leading text ("xyz ") is typed first so an over-delete would show. This is the case the
//    old rule refused ("Couldn't place that fix"); the box must END as `xyz that that `.
type("xyz tha tthat "); wait(0.4)
let d2 = guardUnderTest.checkAccept(delete: 7, expected: 5, alternate: 4, spanEdit: true)
if let n = deleteCount(d2) {
    for _ in 0..<n { post(51); wait(0.03) }
    for c in "t that " { post(0, ch: c); wait(0.03) }
    wait(0.6)
}
let after2 = readBox()
verdict(after2 == "xyz that that ",
        "a re-split is placed by count in the real \(appName) box", "\(d2) → box [\(after2 ?? "<nil>")]")
// The offer signal for this surface: NOT withheld (the engine may offer here).
verdict(guardUnderTest.resplitWithheld() == false, "the engine is not told to withhold re-split offers here", "withheld=\(guardUnderTest.resplitWithheld())")
fresh()

// 3. The SAME real blind surface judged as an UNPROVEN one (any other Electron app): the
//    re-split is refused, the box is untouched, and the offer would be withheld.
type("xyz no tthink "); wait(0.4)
let d3 = otherSurfaceGuard.checkAccept(delete: 8, expected: 7, alternate: 6, spanEdit: true)
let after3 = readBox()
verdict(String(describing: d3) == "abort(reason: \"caret_blind_span\")" && after3 == "xyz no tthink ",
        "an unproven blind surface still refuses a re-split and nothing is deleted", "\(d3) → box [\(after3 ?? "<nil>")]")
verdict(otherSurfaceGuard.resplitWithheld() == true, "the engine is told to withhold re-split offers on an unproven blind surface", "withheld=\(otherSurfaceGuard.resplitWithheld())")

clearBox(); restoreClipboard()
say(failures == 0 ? "Done. Passed." : "Done. Failed.")
print(failures == 0 ? "CLAUDE LOCK: GREEN" : "CLAUDE LOCK: RED (\(failures))")
exit(failures == 0 ? 0 : 1)
