// Throwaway repro: does the PRODUCTION injector (Accessibility.injectCorrection,
// delivery changed to postToPid so no installed Jordan can see it) turn
// `word ` into `Word ` in a real TextEdit? Case-only words vs a control.
import AppKit
let pid = pid_t(CommandLine.arguments[1])!
Accessibility.targetPid = pid
let app = AXUIElementCreateApplication(pid)
func attr(_ e: AXUIElement, _ a: String) -> CFTypeRef? { var v: CFTypeRef?; return AXUIElementCopyAttributeValue(e, a as CFString, &v) == .success ? v : nil }
let titles = (attr(app, kAXWindowsAttribute as String) as? [AXUIElement] ?? []).map { attr($0, kAXTitleAttribute as String) as? String ?? "?" }
precondition(titles == ["case-lock.txt"], "not the throwaway instance: \(titles)")
let field = attr(app, kAXFocusedUIElementAttribute as String) as! AXUIElement
func text() -> String { attr(field, kAXValueAttribute as String) as? String ?? "<nil>" }
func wait(_ s: Double) { let end = CFAbsoluteTimeGetCurrent() + s; while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.005, false) } }
let src = CGEventSource(stateID: .privateState)
func typeText(_ s: String) {
    for ch in s {
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: down)!
            e.flags = []
            var u = Array(String(ch).utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: &u)
            e.postToPid(pid)
        }
        wait(0.05)
    }
}
var failed = false
let cases: [(String, String)] = [("jewish","Jewish"),("chinese","Chinese"),("british","British"),("scottish","Scottish"),("muslim","Muslim"),("swiss","Swiss"),("teh","the"),("teh","The")]
for (typed, target) in cases {
    AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, "" as CFString); wait(0.3)
    typeText(typed + " "); wait(0.2)
    let before = text()
    // Exactly what the engine sends for an immediate accept: word_len + 1 deletes, target + boundary.
    Accessibility.injectCorrection(deleteCount: typed.count + 1, replacement: target + " ")
    wait(0.6)
    let after = text()
    let ok = after == target + " "
    if !ok { failed = true }
    print("CASE \(typed) -> \(target): before=\(before.debugDescription) after=\(after.debugDescription) \(ok ? "OK" : "FAIL")")
}
print(failed ? "CASE LOCK: RED" : "CASE LOCK: GREEN")
exit(failed ? 1 : 0)
