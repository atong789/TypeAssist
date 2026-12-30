//! Layer 4 — correction engine.
//!
//! Consumes the tokenizer's sealed Word tokens (Component 1), the L4
//! lexicon (Component 3a), edit-1 candidate generation (3b), the
//! per-candidate confidence score (3c-1), and the active-tier decision
//! policy (3c-2) to **propose** a correction. Still observe-only — the
//! engine decides but does not inject.
//!
//! See CLAUDE.md for the four-state outcome model (`CleanHit`,
//! `SelfCorrected`, `UncorrectedMiss`, `TwoKeysTogether`) and the three
//! space-error types. Outcome resolution + space handling are Component 5
//! and 3c-3 respectively — both still stubbed.

use serde::{Deserialize, Serialize};
use volatility_map::VolatilityMap;

pub mod anchor;
pub mod candidates;
pub mod decision;
pub mod guess_ledger;
pub mod guesser;
pub mod reach;
pub mod insights;
pub mod insights_copy;
pub mod insights_seen;
pub mod keyboard;
pub mod kill_switch;
pub mod lexicon;
pub mod lexicon_proposal;
pub mod linguistic;
pub mod log;
pub mod motor_ledger;
pub mod motor_map;
pub mod motor_signal;
pub mod pair_drift;
pub mod persist;
pub mod proper_forms;
pub mod resolver;
pub mod score;
pub mod slip_class;
pub mod space_drift;
pub mod stats_ledger;
pub mod spelling_variant;
pub mod tokenizer;
pub mod trigram;
pub mod unique_reach;
pub mod word_freq;
pub mod word_pattern;
pub use anchor::{AnchorState, AnchorTracker, AnchorsSnapshot, SpanAnchor, VoidReason};
pub use candidates::{edit1, ranked_known_candidates, KnownCandidate, CANDIDATES_VERSION};
pub use decision::{
    decide, mode_min_confidence, DecisionOutcome, LeaveAloneReason, ACTIVE_TIER, DECISION_VERSION,
    SEPARATION_MARGIN,
};
pub use guess_ledger::{
    GuessLedger, OverallTally, PatternAccuracy, TauBucket, GUESS_LEDGER_VERSION,
    GUESS_PERSIST_EVERY,
};
pub use guesser::{build_model, guess, ErrorModel, Guess, TAU_BUCKETS};
pub use kill_switch::{
    classify, classify_explained, classify_explained_scaled, classify_pattern,
    classify_pattern_explained, classify_pattern_explained_scaled, is_host_redundant,
    shadow_convergence_scan, shadow_motor_budget_for_len, shadow_nonword_bar_for_len,
    ClassifyExplain, ConvergenceScan, ObserveReason, PatternFacts, PatternReadiness, SuggestTier,
    AFFECTED_BAR_FLOOR, COMMON_FREQ_THRESHOLD, KILL_SWITCH_VERSION, NONWORD_SOURCE_EVIDENCE_BAR,
    REALWORD_SOURCE_EVIDENCE_BAR, SHADOW_BOLD_MOTOR_BUDGET, SHADOW_NONWORD_BAR_LONG,
    SHADOW_NONWORD_BAR_MID, SHADOW_NONWORD_BAR_SHORT, STALE_AFTER_MS, STRONG_AFFECTEDNESS,
};
pub use lexicon::{Lexicon, LEXICON_VERSION};
pub use proper_forms::{capital_fix, recase_target, CAPITAL_ONLY};
pub use lexicon_proposal::{
    clean_learned_word, load_learned_lexicon, load_learned_state, persist_if_dirty as lexicon_persist_if_dirty, read_learned_words,
    save_learned_lexicon, save_learned_state, LearnedState, TeachError, HoldReason, Lane, LexiconProposal, LexiconProposer,
    MotorVerdict, ProposalTier, ProposalUpdate, RestoreReport, LEARNED_LEXICON_FILE_VERSION,
    LEXICON_PROPOSAL_VERSION,
};
pub use linguistic::{
    is_well_formed, linguistic_signal, plausibility, proximity_verdict, LinguisticSignal,
    ProximityVerdict, MAX_PROXIMITY_LEN, PLAUSIBILITY_FLOOR,
};
pub use log::{
    has_motor_evidence, should_log, DecisionLedger, LogConfidence, LogRecord, Outcome,
    DEFAULT_LEDGER_CAPACITY, LOG_VERSION,
};
pub use motor_ledger::{MotorLedger, MotorRecord, DEFAULT_MOTOR_LEDGER_CAPACITY};
pub use motor_map::{
    KeyStat, MotorMap, ObserveReport, SlipDistribution, StabilityReport, Timestamp, HALF_LIFE_MS,
    MAX_SLIP_EDIT_DISTANCE, MAX_SLIP_LENGTH_DIFF, MIN_SAMPLES, MOTOR_MAP_VERSION, PERSIST_EVERY,
};
pub use motor_signal::{
    measure_token_motor, TokenMotorSignal, TokenMotorVerdict, GRAZE_DWELL_MS, MIN_SAMPLE_CHARS,
};
pub use resolver::{
    OutcomeResolver, ResolvableRecord, ABANDONED_CARET_MARGIN, ABANDONED_IDLE_THRESHOLD_MS,
    KEPT_IDLE_THRESHOLD_MS, RESOLVER_VERSION,
};
pub use score::{
    confidence_for, score_candidates, Confidence, ConfidenceReport, EditType, ScoredCandidate,
    CONFIDENCE_HIGH_FLOOR, CONFIDENCE_LOW_FLOOR, CONFIDENCE_MEDIUM_FLOOR, SCORE_VERSION,
};
pub use pair_drift::{
    detect_pair as detect_pair_drift, PairDrift, PairReject, PairVerdict, Slide as PairSlide,
};
pub use space_drift::{
    detect_early as detect_early_space_drift, load_stats as load_space_drift_stats,
    save_stats as save_space_drift_stats, Bar as DriftBar, DriftReject, DriftStats, EarlyDrift,
    SPACE_DRIFT_FILE,
};
pub use spelling_variant::{localize as localize_spelling, SpellingVariant};
pub use slip_class::{
    classify_slip, corrected_target_indices, involved_keys, motor_edit_within_budget,
    single_motor_edit, transposition_keys, MotorEdit, SlipClass, SLIP_CLASS_VERSION,
};
pub use tokenizer::{Token, TokenKind, Tokenizer, TOKENIZER_VERSION};
pub use trigram::{target_is_recordable, TrigramModel};
pub use unique_reach::{
    precheck as two_drift_precheck, unique_two_edit_target, would_offer as two_drift_would_offer,
    FireReject, MAX_FIRE_LEN, MIN_FIRE_LEN,
};
pub use word_freq::{WordFreq, WORD_FREQ_VERSION};
pub use word_pattern::{
    is_blocked_word,
    edit_distance, normalize_word, OutcomeEvent, OutcomeReading, PatternObserveReport, PatternOutcomes,
    OutcomeLedger, PatternOutcomeRow, PatternSnapshot, PatternStat,
    WordPatternStore, MAX_PATTERN_EDIT_DISTANCE, MAX_PATTERN_LENGTH_DIFF, PATTERN_PERSIST_EVERY,
    UNDO_BRAKE_STRIKES, WORD_PATTERN_VERSION,
};

/// **Engine MODE.** Names how aggressive the user wants the engine to be.
/// The mode gates whether a candidate's confidence is high enough to fire
/// a correction — **not** a label for any specific candidate.
///
/// * `Cautious` — strictest threshold. Engine acts only on High-confidence
///   candidates. Quiet-by-default.
/// * `Balanced` — middle threshold. Acts on Medium-or-higher confidence.
/// * `Eager` — laxest threshold. Acts on Low-or-higher confidence; most
///   frequent corrections.
///
/// Modes and candidate-confidences use **separate vocabularies** — see
/// [`crate::score::Confidence`] for the per-candidate label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceTier {
    Cautious,
    Balanced,
    Eager,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceError {
    MissingSpace,
    ExtraSpace,
    ModifierDrift,
}

/// Per-word outcome. All four variants are load-bearing — do not collapse.
/// **Reserved for Component 5** (outcome resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordOutcome {
    CleanHit,
    SelfCorrected,
    UncorrectedMiss,
    TwoKeysTogether,
}

/// A specific correction proposal. Currently a thin packaging of the
/// `WouldCorrect` arm of [`DecisionOutcome`]; richer shape (e.g.
/// space-error attachment, paste handling) lands with the matching
/// components.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorrectionProposal {
    pub original: String,
    pub suggested: String,
    pub tier: ConfidenceTier,
    pub space_error: Option<SpaceError>,
}

/// Top-level library handle. Composes lexicon + candidates + scoring +
/// decision into a single `propose` call — what an external L1 host
/// would use if it didn't want to wire the stages itself. The Tauri
/// engine instead calls the lower-level modules directly so it can
/// emit panel events at each stage.
pub struct CorrectionEngine {
    active_tier: ConfidenceTier,
    lexicon: &'static Lexicon,
}

/// Cap on candidates the library considers when deciding. The Tauri
/// panel uses its own (lower) limit for the per-line display; this is
/// the headroom the decision policy needs to compute the separation
/// check (top vs runner-up).
const DECISION_CANDIDATE_LIMIT: usize = 5;

impl CorrectionEngine {
    pub fn new(active_tier: ConfidenceTier) -> Self {
        Self {
            active_tier,
            lexicon: Lexicon::shared(),
        }
    }

    /// The active tier the policy is gating on. The Tauri host exposes
    /// this via [`ACTIVE_TIER`] today; per-user setting comes later.
    pub fn active_tier(&self) -> ConfidenceTier {
        self.active_tier
    }

    /// Apply the full pipeline to one Word token's core text and return
    /// the decision. **Observe-only** — the caller renders / logs the
    /// outcome but does not inject (injection is Component 3c-3).
    pub fn propose(&self, word: &str, map: &VolatilityMap) -> DecisionOutcome {
        let is_known = self.lexicon.is_known(word);
        let candidates = ranked_known_candidates(word, self.lexicon, DECISION_CANDIDATE_LIMIT);
        let report = score_candidates(word, &candidates, map);
        decide(word, is_known, &report, self.active_tier)
    }

    pub fn record_outcome(&mut self, _word: &str, _outcome: WordOutcome) {
        todo!("Component 5 — outcome resolution not implemented yet")
    }
}

/// A single printable, non-whitespace, non-control character belongs to a word.
/// Used by the Tauri host to filter the raw `key` field on input events
/// down to characters the tokenizer can stream.
pub fn is_word_char(key: &str) -> bool {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => !c.is_control() && !c.is_whitespace(),
        _ => false,
    }
}

// ---- Tests ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use volatility_map::{ProfileContext, TimeOfDay};

    fn empty_map() -> VolatilityMap {
        VolatilityMap::empty(
            0,
            ProfileContext {
                time_of_day: TimeOfDay::Morning,
                session_fatigue: 0.0,
            },
        )
    }

    #[test]
    fn engine_propose_leaves_known_word_alone() {
        let engine = CorrectionEngine::new(ConfidenceTier::Eager);
        let out = engine.propose("the", &empty_map());
        match out {
            DecisionOutcome::LeaveAlone { reason, .. } => {
                assert_eq!(reason, LeaveAloneReason::Known);
            }
            other => panic!("expected LeaveAlone(Known), got {other:?}"),
        }
    }

    #[test]
    fn engine_propose_returns_no_candidates_for_nonsense() {
        let engine = CorrectionEngine::new(ConfidenceTier::Eager);
        let out = engine.propose("qzxjvk", &empty_map());
        match out {
            DecisionOutcome::LeaveAlone { reason, .. } => {
                assert_eq!(reason, LeaveAloneReason::NoCandidates);
            }
            other => panic!("expected LeaveAlone(NoCandidates), got {other:?}"),
        }
    }

    #[test]
    fn engine_propose_returns_correction_when_winner_is_unambiguous() {
        // `recieve` → `receive` (transposition, ~10M Norvig count) clearly
        // beats `relieve` (replace c→l, far-apart sub, ~few M). Top score
        // ~0.47, runner-up ~0.09 — well above SEPARATION_MARGIN.
        let engine = CorrectionEngine::new(ConfidenceTier::Eager);
        let out = engine.propose("recieve", &empty_map());
        match out {
            DecisionOutcome::WouldCorrect { suggested, .. } => {
                assert_eq!(suggested, "receive");
            }
            other => panic!("expected WouldCorrect(receive), got {other:?}"),
        }
    }

    #[test]
    fn engine_propose_returns_ambiguous_for_near_tie() {
        // `teh` is a known near-tie under the placeholder scoring:
        //   - `ten` via h→n adjacent fat-finger sub  ≈ 0.72
        //   - `the` via h↔e transposition            ≈ 0.70
        // Below SEPARATION_MARGIN (0.10) → Ambiguous, exactly the
        // behaviour the brief asked for ("don't confidently pick a
        // near-tie"). Pinned so a scorer tuning change can't silently
        // start picking a confident loser.
        let engine = CorrectionEngine::new(ConfidenceTier::Eager);
        let out = engine.propose("teh", &empty_map());
        match out {
            DecisionOutcome::LeaveAlone { reason, .. } => {
                assert_eq!(reason, LeaveAloneReason::Ambiguous);
            }
            other => panic!("expected LeaveAlone(Ambiguous), got {other:?}"),
        }
    }

    #[test]
    fn engine_propose_at_cautious_active_leaves_unambiguous_winner_alone_too() {
        // `recieve` → `receive` score ~0.47 — clears the Low floor (0.25)
        // and would fire under Eager mode, but below the Medium (0.50)
        // and High (0.75) floors. At Cautious mode (strictest) the
        // decision is BelowActiveTier. Flipping `ACTIVE_TIER` is the
        // verification surface exposed by Component 3c-3.
        let engine = CorrectionEngine::new(ConfidenceTier::Cautious);
        let out = engine.propose("recieve", &empty_map());
        match out {
            DecisionOutcome::LeaveAlone { reason, .. } => {
                assert_eq!(reason, LeaveAloneReason::BelowActiveTier);
            }
            other => panic!("expected LeaveAlone(BelowActiveTier), got {other:?}"),
        }
    }
}
