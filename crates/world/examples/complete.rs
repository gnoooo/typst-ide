//! Shows what completion proposes in a piece of Typst code, at the `|`
//! (at the end without one), in a project folder: file paths and packages
//! come from the world.
//!
//! ```text
//! cargo run --example complete -- <project folder> '#image("|")'
//! cargo run --example complete -- <project folder> '#import "@preview/ce|"'
//! ```
//!
//! The Typst Universe index is kept in the system's temporary folder.

use std::path::PathBuf;

use typst::syntax::Source;
use typst_ide_world::{ProjectWorld, project_file_id, universe};
use typst_layout::PagedDocument;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(root), Some(code)) = (args.next().map(PathBuf::from), args.next()) else {
        eprintln!("usage: complete <project folder> <code>");
        std::process::exit(2);
    };

    // The list of Typst Universe packages, for `#import "@preview/`. An
    // editor calls `universe::enable_completion` once instead, which does
    // this in the background.
    let cache = std::env::temp_dir().join("typst-ide-world-index.json");
    match universe::load_index(&cache, universe::MAX_AGE, false, universe::fetch_index) {
        Ok(index) => universe::publish(&index),
        Err(error) => eprintln!("no package list: {error}"),
    }

    let cursor = code.find('|').unwrap_or(code.len());
    let code = code.replacen('|', "", 1);

    let mut world = ProjectWorld::new(&root, "");
    world.set_main("main.typ", &code).expect("a valid path");
    let source = Source::new(project_file_id("main.typ").unwrap(), code.clone());

    let Some((from, completions)) =
        typst_ide::autocomplete(&world, None::<&PagedDocument>, &source, cursor, true)
    else {
        println!("nothing to complete");
        return;
    };
    // typst-ide gives every candidate: an editor keeps the ones that match
    // what is typed, like this.
    let typed = code[from..cursor].trim_start_matches('"');
    let completions: Vec<_> = completions
        .into_iter()
        .filter(|completion| completion.label.contains(typed))
        .collect();
    if completions.is_empty() {
        println!("nothing to complete");
    }
    for completion in completions.iter().take(20) {
        let detail = completion.detail.as_deref().unwrap_or_default();
        println!("{:<40} {detail}", completion.label);
    }
    if completions.len() > 20 {
        println!("... and {} more", completions.len() - 20);
    }
}
