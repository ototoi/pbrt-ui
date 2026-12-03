use clap::Parser;
use scene_parse::{ParseOptions, parse_scene};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("pbrt-ui-preview: {error}");
        std::process::exit(2);
    }
}

#[derive(Parser)]
#[command(name = "pbrt-ui-preview", version)]
struct Args {
    scene: PathBuf,
    #[arg(default_value = "pbrt-ui-preview")]
    output: PathBuf,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Args { scene, output } = Args::parse();
    let preview = parse_scene(&scene, ParseOptions::default())?;
    preview.write_to(&output)?;
    let mut diagnostic_counts = BTreeMap::new();
    for diagnostic in &preview.diagnostics {
        *diagnostic_counts
            .entry(diagnostic.code.clone())
            .or_insert(0usize) += 1;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "scene": protocol::path::canonicalize(scene)?.display().to_string(),
            "output": protocol::path::canonicalize(output)?.display().to_string(),
            "mesh_count": preview.manifest.meshes.len(),
            "draw_count": preview.manifest.draws.len(),
        "unsupported_count": preview.diagnostics.iter().filter(|d| d.code.contains("unsupported")).count(),
        "diagnostic_counts": diagnostic_counts,
        "diagnostics_sample": preview.diagnostics.iter().take(20).collect::<Vec<_>>(),
        }))?
    );
    Ok(())
}
