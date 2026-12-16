// Break-it lock for the accept check: the shipped `AcceptGuard` against a real
// TextEdit with REAL macOS autocorrect. Run via ./run.sh — never directly.
//
// Keys are posted straight to the throwaway TextEdit process, so they never pass
// the session event tap (an installed Jordan cannot see or learn from them).
import AppKit

let pid = pid_t(CommandLine.arguments[1])!
let autocorrect = CommandLine.arguments[2] == "on"
let app = AXUIElementCreateApplication(pid)
func attr(_ e: AXUIElement, _ a: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, a as CFString, &v) == .success ? v : nil
}
let titles = (attr(app, kAXWindowsAttribute as String) as? [AXUIElement] ?? [])
    .map { attr($0, kAXTitleAttribute as String) as? String ?? "?" }
precondition(titles == ["accept-lock.txt"], "not the throwaway instance: \(titles)")
let field = attr(app, kAXFocusedUIElementAttribute as String) as! AXUIElement
func text() -> String { attr(field, kAXValueAttribute as String) as? String ?? "<nil>" }
func wait(_ s: Double) {
    let end = CFAbsoluteTimeGetCurrent() + s
    while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.005, false) }
}

var lastKey = 0.0
let guardUnderTest = AcceptGuard(
    readCaret: { AcceptGuard.caret(ofApp: pid) },
    secondsSinceKeyDown: { CFAbsoluteTimeGetCurrent() - lastKey })

let source = CGEventSource(stateID: .privateState)
/// Post one key and report it to the guard, as the event tap would.
func key(_ code: CGKeyCode, _ ch: Character? = nil, option: Bool = false) {
    lastKey = CFAbsoluteTimeGetCurrent()
    guardUnderTest.hardwareKey(ch == " " ? 49 : Int64(code), shortcut: false, option: option)
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        // Always set: the source otherwise carries Option into later keys.
        e.flags = option ? .maskAlternate : []
        if let ch = ch {
            var u = Array(String(ch).utf16)
            e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u)
        }
        e.postToPid(pid)
    }
}
func type(_ s: String, gap: Double = 0.1) { for c in s { key(0, c); wait(gap) } }
func fresh() {
    AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, "" as CFString)
    wait(0.2)
    guardUnderTest.caretRelocated()
    wait(0.2)
}
/// A host rewrite with no keystroke, made deterministically through AX.
func hostRewrite(_ location: Int, _ length: Int, _ with: String, caret: Int) {
    func select(_ l: Int, _ n: Int) {
        var r = CFRange(location: l, length: n)
        AXUIElementSetAttributeValue(field, kAXSelectedTextRangeAttribute as CFString, AXValueCreate(.cfRange, &r)!)
    }
    select(location, length)
    AXUIElementSetAttributeValue(field, kAXSelectedTextAttribute as CFString, with as CFString)
    select(caret, 0)
    wait(0.2)
}
func perform(_ d: AcceptGuard.Decision, _ replacement: String) {
    guard case .inject(let delete, _) = d else { return }
    guardUnderTest.willInject(delete: delete, replacement: replacement)
    for _ in 0..<delete { key(51) }
    for c in replacement { key(0, c) }
    wait(0.6)
}

var failures = 0
func expect(_ name: String, _ ok: Bool, _ detail: String) {
    print("\(ok ? "PASS" : "FAIL")  [autocorrect \(autocorrect ? "on" : "off")] \(name) — \(detail)")
    if !ok { failures += 1 }
}

// The re-split, as the engine sends it for `No tthink `.
func drift() -> AcceptGuard.Decision { guardUnderTest.checkAccept(delete: 8, expected: 7, alternate: 6) }

if autocorrect {
    // REAL macOS autocorrect — a bonus check. macOS decides when it fires (and
    // stops after a correction is rejected), so an unfired context is skipped,
    // and nothing here reverts a correction.
    var exercised = 0
    for left in ["No", "So", "Go", "On", "Do", "To"] {
        fresh(); type("\(left) tthink "); wait(0.6)
        guard text() == "\(left) think " else { continue }
        let d = drift(); perform(d, "t think ")
        expect("REAL autocorrect, re-split", text() == "\(left)t think ", "\(d) → \(text().debugDescription)")
        exercised += 1
        break
    }
    for (typed, fixed, delete, alternate) in [("tthink", "think", 7, 6), ("becaus", "because", 7, 8),
                                              ("woould", "would", 7, 6), ("libary", "library", 7, 8)] {
        fresh(); type("I \(typed) "); wait(0.6)
        guard text() == "I \(fixed) " else { continue }
        let d = guardUnderTest.checkAccept(delete: delete, expected: delete, alternate: alternate)
        perform(d, "\(fixed) ")
        expect("REAL autocorrect, single word \(typed)", text() == "I \(fixed) ", "\(d) → \(text().debugDescription)")
        exercised += 1
    }
    print("REAL autocorrect cases exercised: \(exercised)")
    fresh()
    exit(failures == 0 ? 0 : 1)
}

// ---- Deterministic cases (autocorrect off; the host rewrite is simulated) ----

fresh(); type("No tthink ")
var d = drift(); perform(d, "t think ")
expect("re-split accept, field untouched", text() == "Not think ", "\(d) → \(text().debugDescription)")
d = guardUnderTest.checkRevert(delete: 8); perform(d, " tthink ")
expect("Esc revert restores the typed words", text() == "No tthink ", "\(d) → \(text().debugDescription)")

fresh(); type("No tthink "); hostRewrite(3, 6, "think", caret: 9)
d = drift(); perform(d, "t think ")
expect("re-split accept, host shortened the word", text() == "Not think ", "\(d) → \(text().debugDescription)")

fresh(); type("I tthink "); hostRewrite(2, 6, "think", caret: 8)
d = guardUnderTest.checkAccept(delete: 7, expected: 7, alternate: 6); perform(d, "think ")
expect("single word, host shortened", text() == "I think ", "\(d) → \(text().debugDescription)")

fresh(); type("No becaus "); hostRewrite(3, 6, "because", caret: 11)
d = guardUnderTest.checkAccept(delete: 7, expected: 7, alternate: 8); perform(d, "because ")
expect("single word, host lengthened", text() == "No because ", "\(d) → \(text().debugDescription)")

// Sealed by punctuation, not a space.
fresh(); type("No zzqx."); wait(0.6)
d = guardUnderTest.checkAccept(delete: 5, expected: 5, alternate: 5); perform(d, "word.")
expect("sealed by punctuation", text() == "No word.", "\(d) → \(text().debugDescription)")

// An unexplained length must abort and leave the field alone.
fresh(); type("No zzqxv "); hostRewrite(3, 5, "zz", caret: 6)
let before = text(); d = guardUnderTest.checkAccept(delete: 6, expected: 6, alternate: 7); perform(d, "word ")
expect("length mismatch aborts", d == .abort(reason: "length_changed") && text() == before,
       "\(d) → \(text().debugDescription)")

// Revert after the field moved on must abort.
fresh(); type("No zzqxv "); perform(guardUnderTest.checkAccept(delete: 6, expected: 6, alternate: 6), "zzqxw ")
hostRewrite(0, 2, "Nope", caret: (text() as NSString).length + 2)
let edited = text(); d = guardUnderTest.checkRevert(delete: 6); perform(d, "zzqxv ")
expect("revert after a change aborts", d == .abort(reason: "length_changed") && text() == edited,
       "\(d) → \(text().debugDescription)")

// The next letter beats the baseline read: the start is worked out from the
// earlier measured one and the keys counted since, and the live caret must still
// agree exactly (no host-rewrite adjustment is allowed on a worked-out start).
fresh(); type("No zzqxv ", gap: 0.005); wait(0.3)
d = guardUnderTest.checkAccept(delete: 6, expected: 6, alternate: 6)
expect("fast typing is worked out from the earlier start", d == .inject(delete: 6, adjusted: false), "\(d)")

// Nothing earlier measured either (typing starts before any start can be read):
// no baseline, never a wrong one.
AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, "" as CFString); wait(0.2)
guardUnderTest.caretRelocated()
type("No zzqxv ", gap: 0.005); wait(0.3)
d = guardUnderTest.checkAccept(delete: 6, expected: 6, alternate: 6)
expect("fast typing with nothing earlier measured aborts", d == .abort(reason: "no_baseline"), "\(d)")

// A selection must abort.
fresh(); type("No zzqxv "); hostRewrite(3, 0, "", caret: 9)
var sel = CFRange(location: 3, length: 2)
AXUIElementSetAttributeValue(field, kAXSelectedTextRangeAttribute as CFString, AXValueCreate(.cfRange, &sel)!)
wait(0.2); d = guardUnderTest.checkAccept(delete: 6, expected: 6, alternate: 6)
expect("selection aborts", d == .abort(reason: "selection"), "\(d)")

// ---- Delete-and-retype recovery, on a real caret ---------------------------

func back(_ n: Int) { for _ in 0..<n { key(51); wait(0.1) } }
/// Accept the newest sealed word, `typed` → `fixed`, and compare the field.
func recover(_ name: String, _ typed: String, _ fixed: String, _ want: String) {
    wait(0.3)
    let d = guardUnderTest.checkAccept(delete: typed.count + 1, expected: typed.count + 1, alternate: fixed.count + 1)
    perform(d, "\(fixed) ")
    expect(name, text() == want, "\(d) → \(text().debugDescription)")
}
fresh(); type("go bacj abc"); back(5); type("j ")
recover("typed past, Backspace x5, retype", "bacj", "back", "go back ")
fresh(); type("go bacj "); back(2); type("j "); back(2); type("j ")
recover("retried twice", "bacj", "back", "go back ")
fresh(); type("go bacj thw "); back(6); type("j ")
recover("two typos, back to the first", "bacj", "back", "go back ")
type("thw "); recover("  ...then the second", "thw", "the", "go back the ")
type("bacj "); back(2); type("j "); recover("  ...recovery after two accepts", "bacj", "back", "go back the back ")
fresh(); type("go thequick "); back(6); type(" quicj ")
recover("missing space repaired", "quicj", "quick", "go the quick ")
fresh(); type("go thequick "); back(6); type(" quick "); type("bacj abc"); back(5); type("j ")
recover("missing space repaired, then delete-and-retype", "bacj", "back", "go the quick back ")
fresh(); type("go qu icj "); back(5); type("icj ")
recover("extra space repaired", "quicj", "quick", "go quick ")
fresh(); type("go bacj  "); back(3); type("j ")
recover("double space", "bacj", "back", "go back ")

fresh(); type("go bac xy"); key(51, option: true); wait(0.3); type("bacj ")
let kept = text(); d = guardUnderTest.checkAccept(delete: 5, expected: 5, alternate: 5); perform(d, "back ")
expect("after Option+Delete: refused, nothing deleted", { if case .abort = d { return true } else { return false } }() && text() == kept,
       "\(d) → \(text().debugDescription)")
type("ok bacj "); recover("  ...and the next typo applies", "bacj", "back", String(kept) + "ok back ")

fresh()
exit(failures == 0 ? 0 : 1)
