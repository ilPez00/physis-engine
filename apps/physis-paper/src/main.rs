//! CLI for a saved Living Paper page: recognize, review, OCR, research.
use anyhow::Result;
use physis_config::env;
use physis_paper::{load_page, ocr, recognize, research, save_page};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args.next().unwrap_or_else(|| ".".into());
    match first.as_str() {
        "demo" => {
            let root = args.next().unwrap_or_else(|| ".".into());
            let page = physis_paper::demo_page();
            let path = save_page(std::path::Path::new(&root), &page)?;
            println!("wrote {}", path.display());
            return Ok(());
        }
        "ocr" => {
            let root = args.next().unwrap_or_else(|| ".".into());
            let id = args.next().unwrap_or_else(|| "page-1".into());
            let mut page = load_page(std::path::Path::new(&root), &id)?;
            match ocr::transcribe(&page, &env::system()) {
                Ok(t) => {
                    println!("engine: {}", t.engine);
                    println!("text: {}", t.text);
                    for w in &t.words {
                        println!(
                            "  {:<24} conf {:.2} bbox ({:.1},{:.1})-({:.1},{:.1})",
                            w.text,
                            w.confidence,
                            w.bbox.min_x,
                            w.bbox.min_y,
                            w.bbox.max_x,
                            w.bbox.max_y
                        );
                    }
                    page.transcription = Some(t);
                    let path = save_page(std::path::Path::new(&root), &page)?;
                    println!("saved {}", path.display());
                }
                Err(e) => println!("abstained: {e}"),
            }
            return Ok(());
        }
        "scan" => {
            let root = args.next().unwrap_or_else(|| ".".into());
            let id = args.next().unwrap_or_else(|| "page-1".into());
            let root = std::path::Path::new(&root);
            let started = std::time::Instant::now();
            let mut page = load_page(root, &id)?;
            let review = recognize(&page.strokes);
            page.annotations = review.annotation.clone().into_iter().collect();
            let transcript = match ocr::transcribe(&page, &env::system()) {
                Ok(t) => {
                    page.transcription = Some(t.clone());
                    format!("{} — {}", t.engine, t.text)
                }
                Err(e) => format!("abstained: {e}"),
            };
            let path = save_page(root, &page)?;
            println!("page: {} · {} strokes", page.id, page.strokes.len());
            println!(
                "expression: {} · {}",
                review.expression,
                review.verdict.status()
            );
            if let Some(a) = &review.annotation {
                println!("review: {} — {}", a.status, a.text);
            }
            println!("ocr: {transcript}");
            println!(
                "scanned in {:.2} s · saved {}",
                started.elapsed().as_secs_f64(),
                path.display()
            );
            return Ok(());
        }
        "claim" => {
            let root = args.next().unwrap_or_else(|| ".".into());
            let rest: Vec<String> = args.collect();
            let online = rest.iter().any(|a| a == "--online");
            let text = rest
                .iter()
                .filter(|a| a.as_str() != "--online")
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let root = std::path::Path::new(&root);
            let mut page = load_page(root, "page-1")?;
            let citations = match research::search(root, &text, online) {
                Ok(r) => {
                    println!("{} source(s) for `{}`", r.sources.len(), r.query);
                    for s in &r.sources {
                        println!("  {} — {} ({}, {})", s.title, s.url, s.provider, s.license);
                    }
                    r.sources
                }
                Err(e) => {
                    println!("no sources: {e}");
                    Vec::new()
                }
            };
            page.claims
                .push(physis_paper::ClaimNote { text, citations });
            let path = save_page(root, &page)?;
            println!("saved {}", path.display());
            return Ok(());
        }
        "research" => {
            let root = args.next().unwrap_or_else(|| ".".into());
            let rest: Vec<String> = args.collect();
            let online = rest.iter().any(|a| a == "--online");
            let query = rest
                .iter()
                .filter(|a| a.as_str() != "--online")
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let root = std::path::Path::new(&root);
            match research::search(root, &query, online) {
                Ok(r) => {
                    println!("query: {}", r.query);
                    println!(
                        "retrieved_at: {}{}",
                        r.retrieved_at,
                        if r.from_cache { " (cache)" } else { "" }
                    );
                    for s in &r.sources {
                        println!(
                            "\n{}\n  {}\n  {}\n  {}",
                            s.title, s.url, s.provider, s.license
                        );
                        if !s.snippet.is_empty() {
                            println!("  {}", s.snippet);
                        }
                    }
                }
                Err(e) => println!("abstained: {e}"),
            }
            return Ok(());
        }
        _ => {}
    }

    let root = first;
    let id = args.next().unwrap_or_else(|| "page-1".into());
    let page = load_page(std::path::Path::new(&root), &id)?;
    let r = recognize(&page.strokes);
    println!("page: {} · {} strokes", page.id, page.strokes.len());
    println!("expression: {}", r.expression);
    println!("verdict: {}", r.verdict.status());
    for g in &r.glyphs {
        println!(
            "  {:<2} conf {:.2} bbox ({:.1},{:.1})-({:.1},{:.1})",
            g.label, g.confidence, g.bbox.min_x, g.bbox.min_y, g.bbox.max_x, g.bbox.max_y
        );
    }
    if let Some(a) = r.annotation {
        println!("annotation: {} — {}", a.status, a.text);
        if let Some(c) = a.correction {
            println!("correction: {c}");
        }
    }
    if let Some(t) = &page.transcription {
        println!("ocr: {} — {}", t.engine, t.text);
    }
    Ok(())
}
