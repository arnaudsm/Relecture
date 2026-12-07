use anyhow::{Result, ensure};
use relecture::{
    config::{Compute, Config},
    edits::Draft,
    model::{self, Engine},
};

fn main() -> Result<()> {
    let mut engine = Engine::default();
    let mut args = std::env::args().skip(1);
    let requested = args.next().unwrap_or_else(|| "cpu".into());
    if requested == "download" {
        model::download(|progress| eprintln!("{progress}"))?;
    }
    ensure!(model::locally_present(), "{}", model::MODEL_MISSING);
    let modes = match requested.as_str() {
        "all" => vec![Compute::Cpu, Compute::Intel, Compute::Gpu, Compute::Auto],
        "intel" => vec![Compute::Intel],
        _ => vec![Compute::Cpu],
    };
    let mut samples: Vec<String> = args.collect();
    if samples.is_empty() {
        samples.push("She dont want to leav yet.".into());
    }
    for compute in modes {
        let config = Config {
            compute,
            ..Default::default()
        };
        for source in &samples {
            let (corrected, device) = engine.correct(source.clone(), &config)?;
            ensure!(
                !corrected.edits.is_empty(),
                "No correction returned for {source}"
            );
            let flags = vec![true; corrected.edits.len()];
            ensure!(
                Draft::new(&corrected.original, &corrected.edits, &flags).text
                    == corrected.corrected,
                "The edits do not reproduce the full suggestion"
            );
            println!("{compute:?} [{device}] {source} → {}", corrected.corrected);
        }
    }
    Ok(())
}
