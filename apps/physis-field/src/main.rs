//! CLI for the semantic field: activate, inhibit, map, two-stream, benchmark.

use anyhow::Result;
use clap::{Parser, Subcommand};
use physis_field::{bench, demo, field::Field, mapping::map_structure};

#[derive(Parser, Debug)]
#[command(
    name = "physis-field",
    version,
    about = "Sparse relational cognition over a typed concept graph"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Activate the bottle-cap world and print candidates with support paths.
    Cap {
        /// Inhibit this concept during the run (default: sun).
        #[arg(long, default_value = "sun")]
        inhibit: String,
        #[arg(long)]
        json: bool,
    },
    /// Structural mapping between two roots in the demo worlds.
    Map {
        source: String,
        target: String,
        #[arg(long)]
        json: bool,
    },
    /// Arbitrary text over the bundled commonsense graph (ConceptNet, NextKB, or both).
    Commonsense {
        /// Input phrase, e.g. "a round yellow tennis ball".
        text: String,
        /// conceptnet | nextkb | both | demo
        #[arg(long, default_value = "both")]
        source: String,
        /// Suppress this concept after the first activation.
        #[arg(long)]
        inhibit: Option<String>,
        #[arg(long, default_value_t = 12)]
        budget: usize,
        #[arg(long)]
        json: bool,
    },
    /// Map the philosophy stream onto the Rust state-transition stream.
    TwoStream {
        #[arg(long)]
        json: bool,
    },
    /// Run the reproducible benchmark.
    Bench {
        #[arg(long)]
        json: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Cap { inhibit, json } => cap(&inhibit, json),
        Cmd::Commonsense {
            text,
            source,
            inhibit,
            budget,
            json,
        } => commonsense(&text, &source, inhibit.as_deref(), budget, json),
        Cmd::Map {
            source,
            target,
            json,
        } => map(&source, &target, json),
        Cmd::TwoStream { json } => two_stream(json),
        Cmd::Bench { json } => {
            let report = bench::run();
            let commonsense = bench::run_commonsense();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "fixture": report,
                        "commonsense": commonsense,
                    }))?
                );
            } else {
                print!("{}", report.render());
                println!();
                print!("{}", commonsense.render());
            }
            Ok(())
        }
    }
}

fn cap(inhibit: &str, json: bool) -> Result<()> {
    let mut field = Field::new(demo::yellow_cap());
    let input = "A small, round, yellow plastic bottle cap.";
    let before = field.activate_text(input, &[], 12);
    field.inhibit(inhibit, 2.0);
    let during = field.activate_text(input, &[], 12);
    field.release(inhibit);
    let after = field.activate_text(input, &[], 12);

    if json {
        let out = serde_json::json!({
            "input": "A small, round, yellow plastic bottle cap.",
            "before": before,
            "inhibited": inhibit,
            "during": during,
            "released": after,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("input: A small, round, yellow plastic bottle cap.\n");
    print_report("before", &before);
    println!("\ninhibit `{inhibit}` at strength 2.0:\n");
    print_report("during", &during);
    println!("\nrelease `{inhibit}`; the same input again:\n");
    print_report("after", &after);
    Ok(())
}

fn commonsense(
    text: &str,
    source: &str,
    inhibit: Option<&str>,
    budget: usize,
    json: bool,
) -> Result<()> {
    let graph = match source {
        "conceptnet" => demo::conceptnet(),
        "nextkb" => demo::nextkb(),
        "nextkb-full" => demo::nextkb_extended(),
        "demo" => demo::yellow_cap(),
        _ => demo::combined(),
    };
    let mut field = Field::new(graph);
    field.config.top_k = budget.max(1);
    let before = field.activate_text(text, &[], budget);
    let during = if let Some(id) = inhibit {
        field.inhibit(id, 2.0);
        let r = field.activate_text(text, &[], budget);
        field.release(id);
        Some(r)
    } else {
        None
    };
    if json {
        let out = serde_json::json!({
            "source": source,
            "input": text,
            "interpretations": before.interpretations,
            "before": before,
            "inhibited": inhibit,
            "during": during,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    println!("source: {source}");
    println!("input: {text}\ninterpretations:");
    for i in before.interpretations.iter().take(10) {
        println!(
            "  {:<24} {:.2}  {}  matched {:?}",
            i.label, i.score, i.source, i.matched
        );
    }
    println!();
    print_report("active", &before);
    if let (Some(id), Some(during)) = (inhibit, during) {
        println!("\ninhibit `{id}`:\n");
        print_report("during", &during);
    }
    Ok(())
}

fn print_report(label: &str, r: &physis_field::ActivationReport) {
    println!(
        "[{label}] {} active · {} steps · converged {} · {:.2} ms",
        r.active.len(),
        r.steps,
        r.converged,
        r.elapsed_ms
    );
    for a in r.active.iter().take(20) {
        let why = a
            .support
            .first()
            .map(|p| p.summary())
            .unwrap_or_else(|| "(seed)".into());
        println!(
            "  {:<26} {:<12} {:.3}  conf {:.2}  {:<10} {}",
            a.id,
            a.kind,
            a.strength,
            a.confidence,
            a.origins
                .iter()
                .map(|o| o.as_str())
                .collect::<Vec<_>>()
                .join("/")
                + if a.source.is_empty() {
                    ""
                } else {
                    a.source.as_str()
                },
            why
        );
    }
}

fn map(source: &str, target: &str, json: bool) -> Result<()> {
    // Keep the worlds separate unless a root spans both; merging the cap world
    // into the atom/solar world added a `moon` that inverted the orbit mapping.
    let cs = demo::cell_solar();
    let yc = demo::yellow_cap();
    let graph = if cs.has(source) && cs.has(target) {
        cs
    } else if yc.has(source) && yc.has(target) {
        yc
    } else {
        demo::merge(&yc, &cs)
    };
    let m = map_structure(&graph, source, target, 2, 24);
    if json {
        println!("{}", serde_json::to_string_pretty(&m)?);
    } else {
        print!("{}", m.explain());
    }
    Ok(())
}

fn two_stream(json: bool) -> Result<()> {
    let (phil, rust) = demo::two_streams();
    let graph = demo::merge(&phil, &rust);
    let m = map_structure(&graph, "change", "mutation", 2, 24);

    let (confirmed, speculative) = demo::two_stream_labels();
    let proposed = |s: &str, t: &str| {
        m.correspondences
            .iter()
            .any(|c| c.source == s && c.target == t && c.supported)
    };

    if json {
        let out = serde_json::json!({
            "philosophy": phil,
            "rust": rust,
            "mapping": m,
            "confirmed": confirmed,
            "speculative": speculative,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!(
        "stream A — philosophy: identity, difference, change, becoming, contradiction, persistence"
    );
    println!("stream B — Rust: state, mutation, transition, dependency, ownership, borrow\n");
    print!("{}", m.explain());
    println!("\nlabeled correspondences:");
    for (s, t, why) in confirmed {
        println!(
            "  CONFIRMED  {s} ↔ {t}  — {why}  (proposed {})",
            proposed(s, t)
        );
    }
    for (s, t, why) in speculative {
        println!(
            "  SPECULATIVE {s} ↔ {t}  — {why}  (proposed {})",
            proposed(s, t)
        );
    }
    Ok(())
}
