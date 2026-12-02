// Unit lock for the caret-blind rules in AcceptGuard, with a fake caret. Run via
// ./blind-unit.sh — never directly. No app, no keys, no permissions needed.
import ApplicationServices
import Foundation

var failures = 0
func check(_ ok: Bool, _ what: String) {
    print("\(ok ? "ok  " : "FAIL") \(what)")
    if !ok { failures += 1 }
}
func wait(_ s: Double) {
    let end = CFAbsoluteTimeGetCurrent() + s
    while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.005, false) }
}
let el = AXUIElementCreateSystemWide()
func caret(_ at: Int) -> AcceptGuard.Caret { .init(element: el, location: at, selectionLength: 0) }
func desc(_ d: AcceptGuard.Decision) -> String { String(describing: d) }

/// A guard whose caret reads come from `script` (nil = unreadable) and whose pid is `pid`.
func make(_ script: @escaping () -> AcceptGuard.Caret?, pid: pid_t = 100) -> AcceptGuard {
    AcceptGuard(readCaret: script, secondsSinceKeyDown: { 10 }, frontPid: { pid })
}
/// Click, then type a word and a space (each seals a baseline attempt), then settle.
func typeWordAndSpace(_ g: AcceptGuard) {
    g.caretRelocated(); wait(0.15)
    for _ in 0..<7 { g.keyDown(isSpace: false); wait(0.01) }
    g.keyDown(isSpace: true); wait(0.2)
}

// 1. A surface that never answers: the one-word fix applies on the engine's count.
do {
    let g = make { nil }
    typeWordAndSpace(g)
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 8)
    check(d == .unverified(delete: 8, reason: "caret_blind"), "never-readable surface -> unverified (\(desc(d)))")
}
// 2. ...but a re-split is never applied unmeasured.
do {
    let g = make { nil }
    typeWordAndSpace(g)
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 7, spanEdit: true)
    check(d == .abort(reason: "caret_blind_span"), "never-readable surface, re-split -> abort (\(desc(d)))")
}
// 3. One empty read is a busy app, not a blind surface.
do {
    let g = make { nil }
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 8)
    check(d == .abort(reason: "no_baseline"), "a single empty read does not make a surface blind (\(desc(d)))")
}
// 4. A caret that has EVER been read is never blind: later silence aborts.
do {
    var calls = 0
    let g = make { calls += 1; return calls == 1 ? caret(0) : nil }
    _ = g.checkAccept(delete: 8, expected: 8, alternate: 8)   // consumes the one good read
    typeWordAndSpace(g)
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 8)
    check({ if case .unverified = d { return false } else { return true } }(), "readable once, then silent -> never unverified (\(desc(d)))")
}
// 5. Readable but no baseline: still an abort.
do {
    let g = make { caret(40) }
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 8)
    check(d == .abort(reason: "no_baseline"), "readable caret, no baseline -> abort (\(desc(d)))")
}
// 6. A stuck caret (the page's constant answer) is readable-but-wrong: abort, never inject.
do {
    let g = make { caret(0) }
    typeWordAndSpace(g)
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 8)
    check({ if case .abort = d { return true } else { return false } }(), "stuck caret -> abort (\(desc(d)))")
}
// 7. Blindness is per app and forgotten on a switch: B is judged on its own reads.
do {
    var pid: pid_t = 100
    var readable = true
    let g = AcceptGuard(readCaret: { readable ? caret(5) : nil }, secondsSinceKeyDown: { 10 }, frontPid: { pid })
    typeWordAndSpace(g)                    // app 100: readable
    pid = 200; readable = false            // a blind app comes to the front
    typeWordAndSpace(g)
    let d = g.checkAccept(delete: 8, expected: 8, alternate: 8)
    check(d == .unverified(delete: 8, reason: "caret_blind"), "a different app is judged on its own reads (\(desc(d)))")
}
// 8. The Esc revert is never offered an unmeasured pass.
do {
    let g = make { nil }
    typeWordAndSpace(g)
    let d = g.checkRevert(delete: 8)
    check({ if case .inject = d { return false } else { return true } }(), "revert on a blind surface -> abort (\(desc(d)))")
}
print(failures == 0 ? "BLIND UNIT: GREEN" : "BLIND UNIT: RED (\(failures))")
exit(failures == 0 ? 0 : 1)
