// Break-it lock for the Shift-tap detector: scripted event sequences against the
// shipped `ShiftTapDetector`. Run via ./run.sh. Needs no permissions.
import Foundation

var failures = 0
func check(_ name: String, _ ok: Bool) {
    if !ok { failures += 1 }
    print("\(ok ? "ok  " : "FAIL") \(name)")
}

typealias D = ShiftTapDetector
func down(_ d: inout D, _ t: UInt64, other: Bool = false, secure: Bool = false) {
    _ = d.flagsChanged(shiftDown: true, otherModifiers: other, secure: secure, atMs: t)
}
func up(_ d: inout D, _ t: UInt64, other: Bool = false, secure: Bool = false) -> (tap: Bool, press: D.Press?) {
    d.flagsChanged(shiftDown: false, otherModifiers: other, secure: secure, atMs: t)
}

var d = D()
down(&d, 1000)
var r = up(&d, 1090)
check("a clean tap accepts and is reported",
      r.tap && r.press == D.Press(seq: 1, heldMs: 90, result: .tap, cancelledAfterMs: nil))

down(&d, 2000)
r = up(&d, 4500)
check("a long hold still accepts, with its length", r.tap && r.press?.heldMs == 2500)

down(&d, 5000); d.keyDown(isRepeat: false, secure: false, atMs: 5060)
r = up(&d, 5200)
check("an overlapping key cancels and says so",
      !r.tap && r.press?.result == .key && r.press?.cancelledAfterMs == 60)

down(&d, 6000); d.keyDown(isRepeat: true, secure: false, atMs: 6030)
r = up(&d, 6100)
check("a held key repeating cancels", !r.tap && r.press?.result == .keyRepeat)

down(&d, 7000); d.click(atMs: 7040)
r = up(&d, 7100)
check("a click cancels", !r.tap && r.press?.result == .click)

down(&d, 8000, other: true)
r = up(&d, 8100)
check("another modifier at the start cancels", !r.tap && r.press?.result == .modifier)

down(&d, 9000)
r = up(&d, 9100, other: true)
check("another modifier at release cancels", !r.tap && r.press?.result == .modifier)

down(&d, 10_000); d.click(atMs: 10_010); d.keyDown(isRepeat: false, secure: false, atMs: 10_050)
r = up(&d, 10_100)
check("the first cause is the one reported", r.press?.result == .click)

// Unchanged behaviour: a second Shift-down while held re-arms.
down(&d, 11_000); d.keyDown(isRepeat: false, secure: false, atMs: 11_020); down(&d, 11_040)
r = up(&d, 11_100)
check("a re-armed press accepts and reports a tap", r.tap && r.press?.result == .tap)

var seqBefore = D()
down(&seqBefore, 100); let first = up(&seqBefore, 150).press!.seq
down(&seqBefore, 200, secure: true); let hidden = up(&seqBefore, 250, secure: true)
check("a secure-field press is not reported, and the accept rule is untouched",
      hidden.press == nil && hidden.tap)
down(&seqBefore, 300); seqBefore.keyDown(isRepeat: false, secure: true, atMs: 320)
check("a secure key during a press hides it", up(&seqBefore, 350).press == nil)
down(&seqBefore, 400, secure: true)
check("secure at the start only still hides it", up(&seqBefore, 450).press == nil)
down(&seqBefore, 500)
check("secure at the end only still hides it", up(&seqBefore, 550, secure: true).press == nil)
down(&seqBefore, 600)
check("hidden presses leave no gap in the count", up(&seqBefore, 650).press?.seq == first + 1)

var idle = D()
idle.keyDown(isRepeat: false, secure: false, atMs: 1)
let stray = up(&idle, 2)
check("a release with no press reports nothing", !stray.tap && stray.press == nil)

print(failures == 0 ? "SHIFT LOCK: GREEN" : "SHIFT LOCK: RED (\(failures))")
exit(failures == 0 ? 0 : 1)
