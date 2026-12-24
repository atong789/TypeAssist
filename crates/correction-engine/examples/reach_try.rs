//! Read-only hand-test surface for the shadow reach. Nothing is fired, written or
//! sent anywhere; it only prints what the reach WOULD have said for words you give
//! it, against a COPY of your own data.
//!
//!     cargo run --release -p correction-engine --example reach_try -- \
//!         <word_patterns.json copy> [<stats_ledger.json copy>] -- govrnmnet teh somthnig
//!
//! The first path is the learned error model; the optional second one gives the
//! per-person weak keys (without it the weak set is empty). Words appear only in
//! this terminal output.

use correction_engine::guesser::build_model;
use correction_engine::reach::{derive_weak_keys, shadow, two_drift, KeyCount, WeakKeys};
use correction_engine::Lexicon;
use serde::Deserialize;

#[derive(Deserialize)]
struct Store {
    patterns: Vec<Pattern>,
}
#[derive(Deserialize)]
struct Pattern {
    typed: String,
    target: String,
    count: f32,
}

fn weak_from_ledger(path: &str) -> WeakKeys {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).expect("read ledger")).expect("parse ledger");
    let shapes = [
        "adjacent_substitution",
        "dropped_letter",
        "extra_letter",
        "transposition",
    ];
    let mut counts: std::collections::BTreeMap<char, (u64, u64)> = Default::default();
    for row in v["rows"].as_array().expect("rows") {
        for (k, e) in row["keys"].as_object().expect("keys") {
            let Some(c) = k
                .chars()
                .next()
                .filter(|c| c.is_ascii_lowercase() && k.len() == 1)
            else {
                continue;
            };
            let slot = counts.entry(c).or_default();
            slot.0 += e["correct"].as_u64().unwrap_or(0);
            slot.1 += shapes
                .iter()
                .map(|s| e[s].as_u64().unwrap_or(0))
                .sum::<u64>();
        }
    }
    let kc: Vec<KeyCount> = counts
        .into_iter()
        .map(|(key, (correct, slips))| KeyCount {
            key,
            correct,
            slips,
        })
        .collect();
    derive_weak_keys(&kc)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let (paths, words) = (&args[..split], &args[(split + 1).min(args.len())..]);
    let store: Store = serde_json::from_slice(&std::fs::read(&paths[0]).expect("read patterns"))
        .expect("parse patterns");
    let model = build_model(
        store
            .patterns
            .iter()
            .map(|p| (p.target.as_str(), p.typed.as_str(), p.count as f64)),
    );
    let weak = paths
        .get(1)
        .map(|p| weak_from_ledger(p))
        .unwrap_or_default();
    let lex = Lexicon::shared();
    println!(
        "weak keys for this person: {:?} (set id {:x})",
        weak.keys().collect::<String>(),
        weak.version()
    );
    for w in words {
        // "typed=target" also classifies the slip
        let (typed, target) = w
            .split_once('=')
            .map(|(a, b)| (a, Some(b)))
            .unwrap_or((w.as_str(), None));
        match shadow(typed, &model, lex, &weak) {
            Err(skip) => println!("{typed}: skipped ({skip:?})"),
            Ok(s) => {
                println!(
                    "{typed}: real word {} | real one-edit neighbour {} | pool {} one-edit + {} two-step",
                    s.typed_known, s.has_one_edit_neighbour, s.n_edit1, s.n_two_step
                );
                println!("   gated pool holds {} candidate(s); a pool of one always reads confidence 1.00", s.n_gated);
                for (label, t) in [("ungated", &s.top), ("gated  ", &s.gated)] {
                    match t {
                        None => println!("   {label}: no suggestion"),
                        Some(t) => println!(
                            "   {label}: {} (confidence {:.2}, {}-edit; edit keys all weak {}, any weak {}, all right hand {})",
                            t.word, t.confidence, if t.two_step { "two" } else { "one" }, t.gate.all_weak, t.gate.any_weak, t.gate.all_right_hand
                        ),
                    }
                }
            }
        }
        if let Some(target) = target {
            match two_drift(typed, target) {
                Some(d) => println!(
                    "   truth: {} two-drift, positions {:?}, keys {:?}, motor-class {}",
                    d.pattern.name(),
                    d.positions,
                    d.keys,
                    d.motor_class
                ),
                None => println!("   truth: not a two-drift pair"),
            }
        }
    }
}
