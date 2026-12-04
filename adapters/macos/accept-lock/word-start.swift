// Simulated-caret lock for word-start tracking through Backspace. Run via
// ./word-start.sh — never directly. No app, no keys, no permissions needed.
//
// The field keeps two strings: what is really on screen, and what the engine
// believes was typed. Every accept is judged on the exact text it leaves behind.
import ApplicationServices
import Foundation

var failures = 0
var passes = 0
func check(_ ok: Bool, _ what: String, _ detail: String = "") {
    print("\(ok ? "ok  " : "FAIL") \(what)\(ok ? "" : " — \(detail)")")
    if ok { passes += 1 } else { failures += 1 }
}
func wait(_ s: Double) {
    let end = CFAbsoluteTimeGetCurrent() + s
    while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.005, false) }
}
let element = AXUIElementCreateSystemWide()

final class Field {
    var screen = ""
    var engine = ""
    let blind: Bool
    var g: AcceptGuard!

    init(blind: Bool = false) {
        self.blind = blind
        g = AcceptGuard(
            readCaret: { [unowned self] in
                self.blind ? nil : .init(element: element, location: self.screen.count, selectionLength: 0)
            },
            secondsSinceKeyDown: { 10 }, frontPid: { 1 })
        g.caretRelocated(); wait(0.1)
        type("go ")
    }
    func key(_ code: Int64, option: Bool = false) { g.hardwareKey(code, shortcut: false, option: option) }
    func type(_ s: String, gap: Double = 0.09) {
        for c in s { screen.append(c); engine.append(c); key(c == " " ? 49 : 0); wait(gap) }
    }
    func back(_ n: Int) {
        for _ in 0..<n { _ = screen.popLast(); _ = engine.popLast(); key(51); wait(0.09) }
    }
    /// Option+Delete: the app erases a word; the engine only sees one Backspace.
    func optionDelete() {
        while screen.last == " " { _ = screen.popLast() }
        while let c = screen.last, c != " " { _ = screen.popLast() }
        _ = engine.popLast(); key(51, option: true); wait(0.09)
    }
    func forwardDelete() { key(117); wait(0.09) }
    func returnKey() { screen.append("\n"); engine = ""; key(36); wait(0.09) }
    func click() { engine = ""; g.caretRelocated(); wait(0.1) }

    /// Shift on the bubble for the word just sealed, exactly as the engine asks.
    @discardableResult
    func accept(_ target: String) -> AcceptGuard.Decision {
        precondition(engine.hasSuffix(" "), "no sealed word")
        let word = engine.dropLast().split(separator: " ", omittingEmptySubsequences: false).last!
        let delete = word.count + 1
        let d = g.checkAccept(delete: delete, expected: delete, alternate: target.count + 1)
        let n: Int
        switch d {
        case .inject(let k, _), .unverified(let k, _): n = k
        case .abort: return d
        }
        g.willInject(delete: n, replacement: target + " ")
        screen.removeLast(n); screen += target + " "
        engine.removeLast(delete); engine += target + " "
        for _ in 0..<n { key(51) }                       // our own echo
        for c in target + " " { key(c == " " ? 49 : 0) }
        wait(0.35)
        return d
    }
}

func applies(_ f: Field, _ target: String, _ want: String, _ what: String) {
    let d = f.accept(target)
    check(f.screen == want, what, "\(d), screen \(f.screen.debugDescription)")
}
/// Must refuse, leave the screen alone, and leave nothing stuck behind.
func refuses(_ f: Field, _ what: String) {
    let before = f.screen
    let d = f.accept("zzzzz")
    let aborted: Bool = { if case .abort = d { return true } else { return false } }()
    check(aborted && f.screen == before, what, "\(d), screen \(f.screen.debugDescription)")
    f.type(" ok bacj ")
    let want = String(f.screen.dropLast(5)) + "back "
    applies(f, "back", want, "    ...and the next typo still applies")
}

print("-- controls")
do { let f = Field(); f.type("bacj "); applies(f, "back", "go back ", "typed straight through") }
do { let f = Field(); f.type("bacn"); f.back(1); f.type("j "); applies(f, "back", "go back ", "Backspace inside the word") }
do { let f = Field(); f.type("bacj bacj "); applies(f, "back", "go bacj back ", "two typos in a row: only the newest is replaced") }

print("-- delete-and-retype recovery")
do { let f = Field(); f.type("bacj "); f.back(2); f.type("j "); applies(f, "back", "go back ", "erase space + last letter, retype") }
do { let f = Field(); f.type("bacj abc"); f.back(5); f.type("j "); applies(f, "back", "go back ", "typed 3 past, Backspace x5, retype (the real workflow)") }
do { let f = Field(); f.type("bacj abc"); f.back(5); f.type("j "); f.back(2); f.type("j "); applies(f, "back", "go back ", "the same, then retried once more") }
do { let f = Field(); f.type("bacj thw "); f.back(6); f.type("j "); applies(f, "back", "go back ", "two typos: back to the first")
     f.type("thw "); applies(f, "the", "go back the ", "    ...then the second, retyped") }
do { let f = Field(); f.type("bacj "); applies(f, "back", "go back ", "accept, then")
     f.type("bacj "); f.back(2); f.type("j "); applies(f, "back", "go back back ", "    ...recovery on the next typo") }

print("-- missing space (two words run together)")
do { let f = Field(); f.type("thequicj "); applies(f, "thequick", "go thequick ", "before repair: only that run can be replaced") }
do { let f = Field(); f.type("thequick "); f.back(6); f.type(" quicj "); applies(f, "quick", "go the quick ", "repair the missing space, accept the next word") }
do { let f = Field(); f.type("thequick "); f.back(6); f.type(" quick "); f.type("bacj abc"); f.back(5); f.type("j ")
     applies(f, "back", "go the quick back ", "repair, then delete-and-retype recovery") }

print("-- extra space inside a word")
do { let f = Field(); f.type("qu icj "); applies(f, "icky", "go qu icky ", "before repair: only the last fragment is measured") }
do { let f = Field(); f.type("qu icj "); f.back(5); f.type("icj "); applies(f, "quick", "go quick ", "erase the stray space, retype, accept") }
do { let f = Field(); f.type("qu ick "); f.back(5); f.type("icj "); f.back(2); f.type("k "); f.back(2); f.type("j ")
     applies(f, "quick", "go quick ", "repair, then delete-and-retype recovery") }
do { let f = Field(); f.type("bacj  "); f.back(3); f.type("j "); applies(f, "back", "go back ", "double space: erase both, retype") }

print("-- must refuse")
do { let f = Field(); f.type("bac xy"); f.optionDelete(); f.type("bacj "); refuses(f, "after Option+Delete") }
do { let f = Field(); f.type("bac"); f.click(); f.back(2); f.type("acj "); refuses(f, "erased back past a click") }
do { let f = Field(); f.type("bacj"); f.returnKey(); f.back(1); f.type("k "); refuses(f, "erased back across Return") }
do { let f = Field(); f.type("bac"); f.forwardDelete(); f.type("j "); refuses(f, "after forward delete") }
do { let f = Field(); f.type("bacn "); f.back(2); f.type("n "); f.screen.removeLast(5); f.screen += "bacon "
     refuses(f, "rewound start, app rewrote the word longer: exact match only") }
do { let f = Field(); f.type("bacj "); f.back(2); f.screen = "X" + f.screen; f.type("j "); refuses(f, "earlier text changed length under a rewound start") }
do { let f = Field(); f.type("im bacj ", gap: 0.004); wait(0.3); f.back(2); f.type("j "); refuses(f, "word start never measured (typed too fast)") }

print("-- caret-blind field (unchanged)")
do { let f = Field(blind: true); f.type("bacj abc"); f.back(5); f.type("j "); applies(f, "back", "go back ", "the real workflow, unmeasured") }

print("\(passes) ok, \(failures) failed")
print(failures == 0 ? "WORD-START LOCK: GREEN" : "WORD-START LOCK: RED (\(failures))")
exit(failures == 0 ? 0 : 1)
