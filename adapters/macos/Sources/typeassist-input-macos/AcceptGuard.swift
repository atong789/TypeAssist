import ApplicationServices
import CoreGraphics
import Foundation

/// **Accept check (caret length).** The engine dead-reckons from keystrokes, so a
/// host rewrite that emits none (macOS autocorrect: `tthink` → `think`) leaves its
/// delete count wrong and an accept eats the neighbouring text (`Nt think`).
///
/// This measures how long the word *really* is on screen: the caret position is
/// noted where the word starts (after whitespace, a click or a caret key), read
/// again at accept, and the difference is compared with what the engine believes.
///
/// Backspace is followed: erasing back over a space returns to the earlier word
/// start, so a word that was erased and retyped is measured from where it really
/// begins. This only chooses which recorded start is compared — never how much
/// is deleted — and anything the guard can't follow forgets the start (abort).
///
/// **Content-blind:** reads `AXSelectedTextRange` (two integers) and element
/// identity only — never `AXValue`, never a character. In memory only.
///
/// Anything unprovable aborts. A missed accept is fine; a wrong delete is not.
final class AcceptGuard {
    struct Caret {
        let element: AXUIElement
        let location: Int
        let selectionLength: Int
    }

    enum Decision: Equatable {
        /// Delete exactly this many. `adjusted` = the host had already rewritten
        /// the word to the target's length, so the count moved with it.
        case inject(delete: Int, adjusted: Bool)
        /// **Caret-blind surface** (an Electron/Chromium field with its accessibility
        /// tree off: the focused element never answers). Nothing can be measured, so
        /// the engine's own count is used, exactly as for web fields. Reported
        /// `unverified` with `reason`; the engine withholds the Esc undo for it.
        case unverified(delete: Int, reason: String)
        case abort(reason: String)
    }

    /// Why an accept was applied without a measurement.
    static let blindReason = "caret_blind"
    /// A re-split replaces a span and Chromium contenteditables are where it came out
    /// one character too long (QA-15), so it is never applied unmeasured — EXCEPT on a
    /// surface in `provenBlindSurfaces`, where it was measured and found exact.
    static let blindSpanAbort = "caret_blind_span"
    /// **The only caret-blind surfaces where a re-split may be placed by count**, by
    /// bundle id. A surface is added here one at a time, only after the placement probe
    /// (type a pair, inject the re-split by count with the production injector, read the
    /// box back, with leading text so an over-delete shows) came out exact on it. The
    /// Claude app was measured 2026-12-30: delete 7 for `xyz tha tthat ` gave
    /// `xyz that that `, and each Backspace fewer left exactly one more character.
    /// Slack was measured the same day with the same probe (caret-blind, 13 of 13 exact,
    /// both phrases `tha tthat` and `wes tpoint`, deliberately short deletes leaving
    /// exactly the expected extra characters).
    /// Every other blind surface (untested Electron apps, every web surface) stays
    /// refused here AND withheld at the offer (`resplitWithheld`). The bundle id is
    /// used for this one decision and never stored or sent.
    static let provenBlindSurfaces: Set<String> = [
        "com.anthropic.claudefordesktop",   // the Claude app
        "com.tinyspeck.slackmacgap",        // Slack
    ]
    /// Baseline reads in a row that returned nothing before a surface counts as
    /// blind. One miss can be a busy app; the accept-time read adds one more.
    static let blindSamplesNeeded = 2

    /// First baseline read, this long after the boundary. A caret read straight
    /// after a key is stale; TextEdit was measured settling within 31 ms.
    static let settleSeconds = 0.040
    /// Second read; both must agree or the baseline is discarded.
    static let confirmSeconds = 0.015

    private let rawReadCaret: () -> Caret?
    /// The frontmost app's pid, to scope blindness to one running app. Memory only.
    private let frontPid: () -> pid_t?
    /// Seconds since the session last saw a keyDown — catches a key that reached
    /// the app before our tap callback ran.
    private let secondsSinceKeyDown: () -> Double
    /// The frontmost app's bundle id, asked only to test `provenBlindSurfaces`.
    private let frontBundle: () -> String?
    /// Called whenever the blindness evidence may have changed (every caret read).
    var onEvidence: (() -> Void)?

    /// One remembered word start and what has been typed since. Positions and
    /// counts only.
    private struct WordStart {
        /// Where the word begins; nil = never measured.
        var caret: Caret?
        /// Keys typed since, not counting the space that ends the word.
        var typed = 0
        /// Backspace can't be followed past this one (click, Return, injection).
        var floor = false
        /// Reached again by erasing back to it: it must then match exactly.
        var rewound = false
    }
    static let wordStartsKept = 32

    private static let spaceKeycode: Int64 = 49
    private static let backspaceKeycode: Int64 = 51
    private static let forwardDeleteKeycode: Int64 = 117
    private static let escapeKeycode: Int64 = 53
    /// Return, keypad Enter, Tab: they end a word and can't be erased back over.
    private static let breakKeycodes: Set<Int64> = [36, 76, 48]
    /// Home / PageUp / End / PageDown / arrows — the caret moves.
    private static let caretKeycodes: Set<Int64> = [115, 116, 119, 121, 123, 124, 125, 126]

    /// Oldest first; the last one is the word being typed. Never empty.
    private var words = [WordStart(floor: true)]
    private var lastKeyWasSpace = false
    /// Bumped by anything that invalidates a sample in flight.
    private var generation = 0
    /// Where our own last injection left the caret (verifies the Esc revert).
    private var afterInjection: Caret?
    /// Our own injected keyDowns still to be ignored, and until when.
    private var echoLeft = 0
    private var echoDeadline = 0.0

    /// Caret-blindness evidence for ONE running app (in memory, never stored, and
    /// forgotten when the frontmost app changes): has a caret ever been read there,
    /// and how many reads in a row came back empty.
    private var evidencePid: pid_t?
    private var everReadable = false
    private var emptyReads = 0

    init(readCaret: @escaping () -> Caret?,
         secondsSinceKeyDown: @escaping () -> Double,
         frontPid: @escaping () -> pid_t? = { nil },
         frontBundle: @escaping () -> String? = { nil }) {
        self.rawReadCaret = readCaret
        self.secondsSinceKeyDown = secondsSinceKeyDown
        self.frontPid = frontPid
        self.frontBundle = frontBundle
    }

    /// Every caret read goes through here so the blindness evidence stays honest.
    private func readCaret() -> Caret? {
        let pid = frontPid()
        if pid != evidencePid { evidencePid = pid; everReadable = false; emptyReads = 0 }
        let caret = rawReadCaret()
        if caret != nil { everReadable = true; emptyReads = 0 } else { emptyReads += 1 }
        onEvidence?()
        return caret
    }

    /// Is the frontmost app one where a re-split was measured to land by count?
    private var onProvenSurface: Bool { frontBundle().map { Self.provenBlindSurfaces.contains($0) } ?? false }

    /// **Should the engine withhold re-split offers right now?** True only on positive
    /// evidence of a surface that is blind AND not proven: this app has never answered a
    /// caret read and at least one read came back empty (one is enough here — it is the
    /// safe direction, and it lets the signal land before the second word of a pair is
    /// sealed). A readable surface, an unseen one and a proven blind one are all `false`.
    /// The accept-time rule below is still the net for anything this misses.
    func resplitWithheld() -> Bool {
        let pid = frontPid()
        if pid != evidencePid { evidencePid = pid; everReadable = false; emptyReads = 0 }
        return !everReadable && emptyReads >= 1 && !onProvenSurface
    }

    /// Blind = this app has NEVER answered a caret read and several reads in a row
    /// came back empty. An app that has answered once is never blind: from then on
    /// an empty or odd read means something changed, and the accept aborts.
    private var looksBlind: Bool { !everReadable && emptyReads >= Self.blindSamplesNeeded }

    // MARK: - What the tap reports

    /// Every real keyDown, by hardware key code and modifiers only — no character.
    /// `shortcut` = Command or Control held.
    func hardwareKey(_ code: Int64, shortcut: Bool, option: Bool) {
        if shortcut || Self.caretKeycodes.contains(code) {
            caretRelocated()
        } else if code == Self.escapeKeycode {
            return // Escape moves nothing
        } else if code == Self.backspaceKeycode {
            if option { unfollowedEdit() } else { backspace() }
        } else if code == Self.forwardDeleteKeycode {
            unfollowedEdit()
        } else if Self.breakKeycodes.contains(code) {
            wordBoundary(floor: true)
        } else if code == Self.spaceKeycode {
            wordBoundary(floor: false)
        } else {
            keyDown(isSpace: false)
        }
    }

    /// A key that types a character, or the space that ends a word.
    func keyDown(isSpace: Bool) {
        if isSpace { return wordBoundary(floor: false) }
        guard !isEcho() else { return }
        generation += 1
        lastKeyWasSpace = false
        words[words.count - 1].typed += 1
    }

    /// A key that starts a new word.
    private func wordBoundary(floor: Bool) {
        guard !isEcho() else { return }
        generation += 1
        lastKeyWasSpace = true
        words.append(WordStart(floor: floor))
        if words.count > Self.wordStartsKept {
            words.removeFirst()
            words[0].floor = true
        }
        scheduleBaseline()
    }

    private func backspace() {
        guard !isEcho() else { return }
        generation += 1
        lastKeyWasSpace = false
        let last = words[words.count - 1]
        if last.typed > 0 {
            words[words.count - 1].typed -= 1   // LOCK:count
        } else if words.count > 1 && !last.floor {
            // The space that opened this word is gone: back to the earlier start.
            words.removeLast()   // LOCK:rewind
            words[words.count - 1].rewound = true
        } else {
            forget()
        }
    }

    /// An edit whose size or place can't be known from the key.
    private func unfollowedEdit() {
        guard !isEcho() else { return }
        generation += 1
        lastKeyWasSpace = false
        forget()
    }

    private func forget() { words = [WordStart(floor: true)] }

    /// Our own injected keys come back through the tap.
    private func isEcho() -> Bool {
        if echoLeft > 0 && now() < echoDeadline {
            echoLeft -= 1
            return true
        }
        echoLeft = 0
        return false
    }

    /// A click, caret key, shortcut or app/focus change: old baselines are void.
    func caretRelocated() {
        generation += 1
        forget()
        afterInjection = nil
        lastKeyWasSpace = false
        scheduleBaseline()
    }

    private func scheduleBaseline() {
        let mine = generation
        let boundaryAt = now()
        after(Self.settleSeconds) { [weak self] in
            guard let self = self, mine == self.generation, let first = self.readCaret() else { return }
            self.after(Self.confirmSeconds) { [weak self] in
                guard let self = self, mine == self.generation,
                      self.secondsSinceKeyDown() >= (self.now() - boundaryAt) - 0.008,
                      let second = self.readCaret(),
                      second.selectionLength == 0,
                      second.location == first.location,
                      CFEqual(second.element, first.element) else { return }
                self.words[self.words.count - 1].caret = second
            }
        }
    }

    // MARK: - Decisions

    /// `expected` = characters from word start to caret if the screen still holds
    /// what was typed; `alternate` = the same if it already holds the target.
    func checkAccept(delete: Int, expected: Int, alternate: Int, spanEdit: Bool = false) -> Decision {
        // Sealed by a space ⇒ the word's baseline is the one before that space;
        // sealed by punctuation ⇒ no new word has started.
        let index = words.count - (lastKeyWasSpace ? 2 : 1)
        guard index >= 0, let start = startOf(index) else {
            // No baseline. If the surface has never shown a caret (this read is empty
            // too) there is nothing to measure: use the engine's count, but never for
            // a re-split. A readable caret with no baseline still aborts.
            if readCaret() == nil && looksBlind {
                // A re-split is placed by count ONLY on a proven surface; anywhere else
                // it is refused, exactly as before.
                return spanEdit && !onProvenSurface ? .abort(reason: Self.blindSpanAbort)
                                                    : .unverified(delete: delete, reason: Self.blindReason)   // LOCK:proven
            }
            return .abort(reason: "no_baseline")
        }
        let word = words[index]
        let base = start.caret
        guard let caret = readCaret() else { return .abort(reason: "caret_unreadable") }
        guard CFEqual(caret.element, base.element) else { return .abort(reason: "field_changed") }
        guard caret.selectionLength == 0 else { return .abort(reason: "selection") }
        let onScreen = caret.location - base.location
        if onScreen == expected { return .inject(delete: delete, adjusted: false) }
        let adjusted = delete + (alternate - expected)
        // A worked-out start (below) has not been measured, so it never takes a
        // host-rewrite adjustment: the length must match exactly or nothing is deleted.
        let exactOnly = word.rewound || start.derived   // LOCK:strict
        if !exactOnly && onScreen == alternate && adjusted >= 0 { return .inject(delete: adjusted, adjusted: true) }
        return .abort(reason: "length_changed")
    }

    /// Earlier starts this far back can stand in for a missed one.
    static let maxFallbackHops = 4

    /// Where `words[index]` begins. Normally the caret measured there. When that
    /// read was missed (the sample is dropped if a key lands within ~55 ms of the
    /// space, or if the two reads disagree) it is worked out from the nearest
    /// measured earlier start plus the keys counted in each word since, plus one
    /// space each. Never across a Return, Tab or click, an erased-back word, or
    /// more than `maxFallbackHops` words. The live caret still has to agree at
    /// accept time, and a worked-out start allows no adjustment (see `exactOnly`),
    /// so a wrong sum can only refuse, never delete.
    private func startOf(_ index: Int) -> (caret: Caret, derived: Bool)? {
        guard index >= 0, index < words.count else { return nil }
        if let c = words[index].caret { return (c, false) }
        var offset = 0
        var j = index - 1
        var hops = 0
        while j >= 0 && hops < Self.maxFallbackHops {
            if words[j + 1].floor { return nil }          // LOCK:break
            if words[j].rewound { return nil }
            offset += words[j].typed + 1
            if let c = words[j].caret {
                return (Caret(element: c.element, location: c.location + offset, selectionLength: 0), true)
            }
            j -= 1
            hops += 1
        }
        return nil
    }

    /// Reads that fail or see another element can be a passing glitch (a busy app).
    static let retryableReasons: Set<String> = ["caret_unreadable", "field_changed"]
    /// Seconds before each further look. The decision itself is unchanged.
    static let acceptRetryDelays: [Double] = [0.04, 0.08]

    /// `checkAccept`, given a couple more looks when the only trouble is a read that
    /// failed. Anything else (length, selection, no baseline) is final at once, and a
    /// key typed while waiting ends it: the caret has moved on.
    func checkAcceptRetrying(
        delete: Int, expected: Int, alternate: Int, spanEdit: Bool = false,
        attempt: Int = 0, generationAtStart: Int? = nil,
        done: @escaping (Decision) -> Void
    ) {
        let started = generationAtStart ?? generation
        if generation != started { return done(.abort(reason: "typed_during_check")) }
        let d = checkAccept(delete: delete, expected: expected, alternate: alternate, spanEdit: spanEdit)
        if case .abort(let reason) = d, Self.retryableReasons.contains(reason),
           attempt < Self.acceptRetryDelays.count {   // LOCK:retry
            after(Self.acceptRetryDelays[attempt]) {
                self.checkAcceptRetrying(
                    delete: delete, expected: expected, alternate: alternate, spanEdit: spanEdit,
                    attempt: attempt + 1, generationAtStart: started, done: done)
            }
            return
        }
        done(d)
    }

    /// The Esc revert: the caret must still be exactly where our fix left it.
    func checkRevert(delete: Int) -> Decision {
        guard let left = afterInjection else { return .abort(reason: "no_baseline") }
        guard let caret = readCaret() else { return .abort(reason: "caret_unreadable") }
        guard CFEqual(caret.element, left.element) else { return .abort(reason: "field_changed") }
        guard caret.selectionLength == 0 else { return .abort(reason: "selection") }
        guard caret.location == left.location else { return .abort(reason: "length_changed") }
        return .inject(delete: delete, adjusted: false)
    }

    /// Call just before posting an injection: remembers where it will leave the
    /// caret and ignores its echo. Baselines are void afterwards.
    func willInject(delete: Int, replacement: String) {
        afterInjection = readCaret().map {
            Caret(element: $0.element,
                  location: $0.location - delete + replacement.utf16.count,
                  selectionLength: 0)
        }
        generation += 1
        forget()
        echoLeft = delete + replacement.count
        echoDeadline = now() + 1.0
        // The replacement ends in the boundary, so a new word starts there.
        let mine = generation
        after(0.25) { [weak self] in
            guard let self = self, mine == self.generation else { return }
            self.lastKeyWasSpace = false
            self.words[self.words.count - 1].caret = self.readCaret()
        }
    }

    // MARK: - Plumbing

    private func now() -> Double { CFAbsoluteTimeGetCurrent() }

    /// CFRunLoopTimer — the only timer that fires in this binary (see main.swift).
    private func after(_ seconds: Double, _ work: @escaping () -> Void) {
        let timer = CFRunLoopTimerCreateWithHandler(
            kCFAllocatorDefault, now() + seconds, 0, 0, 0) { _ in work() }
        CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, .commonModes)
    }

    // MARK: - Live caret read

    /// The caret of `pid`'s focused element (positions only).
    static func caret(ofApp pid: pid_t) -> Caret? {
        let app = AXUIElementCreateApplication(pid)
        var focused: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, kAXFocusedUIElementAttribute as CFString, &focused) == .success,
              let f = focused, CFGetTypeID(f) == AXUIElementGetTypeID() else { return nil }
        let element = f as! AXUIElement
        // A focused web area is the page, not a text field: with the accessibility
        // tree on it answers a constant (0,0). That is no caret, so it reads as blind
        // (measured on the Claude app with the tree on). Role only — no text.
        var role: CFTypeRef?
        if AXUIElementCopyAttributeValue(element, kAXRoleAttribute as CFString, &role) == .success,
           (role as? String) == "AXWebArea" { return nil }
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, kAXSelectedTextRangeAttribute as CFString, &value) == .success,
              let v = value, CFGetTypeID(v) == AXValueGetTypeID() else { return nil }
        var range = CFRange()
        guard AXValueGetValue(v as! AXValue, .cfRange, &range) else { return nil }
        return Caret(element: element, location: range.location, selectionLength: range.length)
    }
}
