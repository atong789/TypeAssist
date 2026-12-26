// Shadow-reach lock driver — types REAL key events at the session level into a
// throwaway TextEdit so the real helper's event tap sees them, and counts the
// app's visible bubble-sized windows. Run via ./run.sh — never directly.
//
// Safety: before EVERY key it checks that TextEdit (the throwaway instance) is
// the frontmost app and aborts if not, so a stray focus change can never send
// these keys into another app. No screen recording: window frames only.
//
//   driver <textedit-pid> <app-pid> <step>...
//   steps:  type:<letters and spaces>   del:<n>   wait:<seconds>   cues
import AppKit

setvbuf(stdout, nil, _IONBF, 0)
let editPid = pid_t(CommandLine.arguments[1])!
let appPid = pid_t(CommandLine.arguments[2])!
func wait(_ s: Double) {
    let end = CFAbsoluteTimeGetCurrent() + s
    while CFAbsoluteTimeGetCurrent() < end { CFRunLoopRunInMode(.defaultMode, 0.01, false) }
}
let codes: [Character: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "o": 31, "u": 32,
    "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46, " ": 49,
]
let source = CGEventSource(stateID: .hidSystemState)

func requireFront() {
    if let app = NSRunningApplication(processIdentifier: editPid), !app.isActive {
        app.activate(options: [.activateIgnoringOtherApps])
        wait(0.4)
    }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    guard front == editPid else {
        print("ABORT: the throwaway TextEdit is not frontmost (\(front.map(String.init) ?? "none")) — no key sent")
        exit(3)
    }
}
func press(_ code: CGKeyCode) {
    requireFront()
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        e.flags = []
        e.post(tap: .cgSessionEventTap)
        if down { wait(0.06) } // a real dwell, so the capture sees motor evidence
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

for step in CommandLine.arguments.dropFirst(3) {
    let (name, arg) = step.contains(":") ? (String(step.split(separator: ":", maxSplits: 1)[0]), String(step.split(separator: ":", maxSplits: 1).last ?? "")) : (step, "")
    switch name {
    case "type":
        for c in arg { guard let k = codes[c] else { print("ABORT: no key for \(c)"); exit(2) }; press(k) }
    case "del":
        for _ in 0..<(Int(arg) ?? 0) { press(51) }
    case "wait":
        wait(Double(arg) ?? 1)
    case "cues":
        print("CUES \(cueWindows())")
    default:
        print("ABORT: unknown step \(step)"); exit(2)
    }
}
