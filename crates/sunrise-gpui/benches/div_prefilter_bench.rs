//! Wall-clock benchmark for `GuiMutationEngine::take_rules_for_div` and
//! `Decorations::plan_div` across a batch of non-matching named divs.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench div_prefilter_bench`

use std::hint::black_box;
use std::time::Instant;

use sunrise_abi::{DecorationPlace, DecoratorSpec};
use sunrise_gpui::decorate::Decorations;
use sunrise_gpui::dom_mutations::{ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule};

fn median_ns(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn main() {
    let engine = GuiMutationEngine::new();
    for i in 0..16 {
        engine
            .register_rule(GuiMutationRule {
                rule_id: format!("rule-{i}"),
                plugin_id: "bench-plugin".to_owned(),
                selector: ElementSelector::parse(&format!("#target-slot-anchor-{i}")),
                op: GuiMutationOp::Hide,
                priority: 0,
                enabled: true,
            })
            .unwrap();
    }

    let decorations = Decorations::default();
    for i in 0..8 {
        decorations
            .add(DecoratorSpec {
                plugin_id: "bench-plugin".to_owned(),
                handler_id: i + 1,
                prefix: format!("message-username-{i}-"),
                place: DecorationPlace::End,
            })
            .unwrap();
    }
    decorations.flush();

    let non_matching_names: Vec<String> = (0..2_000)
        .map(|i| format!("layout-row-container-{i:04}"))
        .collect();

    // Warmup
    for (idx, name) in non_matching_names.iter().enumerate() {
        let _ = black_box(engine.take_rules_for_div_for_tests(name, 0x10_000 + idx));
        let _ = black_box(decorations.plan_div_for_tests(
            name,
            0x20_000 + idx,
            std::ptr::null_mut(),
        ));
    }

    const ITERATIONS: usize = 50;
    let mut take_rules_samples = Vec::with_capacity(ITERATIONS);
    let mut plan_div_samples = Vec::with_capacity(ITERATIONS);

    for _ in 0..ITERATIONS {
        let start = Instant::now();
        let mut hits = 0usize;
        for (idx, name) in non_matching_names.iter().enumerate() {
            hits += engine
                .take_rules_for_div_for_tests(black_box(name), black_box(0x10_000 + idx))
                .len();
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64;
        black_box(hits);
        take_rules_samples.push(elapsed_ns / non_matching_names.len() as f64);

        let start = Instant::now();
        let mut dec_hits = 0usize;
        for (idx, name) in non_matching_names.iter().enumerate() {
            dec_hits += decorations.plan_div_for_tests(
                black_box(name),
                black_box(0x20_000 + idx),
                std::ptr::null_mut(),
            );
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64;
        black_box(dec_hits);
        plan_div_samples.push(elapsed_ns / non_matching_names.len() as f64);
    }

    let take_rules_median = median_ns(&mut take_rules_samples);
    let plan_div_median = median_ns(&mut plan_div_samples);
    eprintln!(
        "div_prefilter_bench ({} non-matching divs x {ITERATIONS} iters): take_rules_for_div median {take_rules_median:.2} ns/div, plan_div median {plan_div_median:.2} ns/div",
        non_matching_names.len(),
    );
}
