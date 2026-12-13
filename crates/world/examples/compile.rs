//! Compiles a project folder to PDF, showing package downloads.
//!
//! ```text
//! cargo run --example compile -- <project folder> [main file] [output.pdf]
//! ```
//!
//! The main file is `main.typ` by default, the PDF is written next to it.

use std::path::PathBuf;

use typst::diag::SourceDiagnostic;
use typst_ide_world::{DownloadEvent, ProjectWorld};
use typst_layout::PagedDocument;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(root) = args.next().map(PathBuf::from) else {
        eprintln!("usage: compile <project folder> [main file] [output.pdf]");
        std::process::exit(2);
    };
    let main = args.next().unwrap_or_else(|| "main.typ".to_owned());
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(&main).with_extension("pdf"));

    let mut world = ProjectWorld::builder(&root)
        .project_fonts(true)
        .on_download(|event| match event {
            DownloadEvent::Started { package } => eprintln!("downloading {package}"),
            DownloadEvent::Finished { package, ok: false } => eprintln!("{package} failed"),
            _ => {}
        })
        .build();

    let content = std::fs::read_to_string(root.join(&main)).unwrap_or_else(|error| {
        eprintln!("cannot read {main}: {error}");
        std::process::exit(1);
    });
    if let Err(error) = world.set_main(&main, &content) {
        eprintln!("{main}: {error}");
        std::process::exit(1);
    }

    let started = std::time::Instant::now();
    let result = typst::compile::<PagedDocument>(&world);
    print_diagnostics(&result.warnings);
    let document = result.output.unwrap_or_else(|errors| {
        print_diagnostics(&errors);
        std::process::exit(1);
    });
    let pdf =
        typst_pdf::pdf(&document, &typst_pdf::PdfOptions::default()).unwrap_or_else(|errors| {
            print_diagnostics(&errors);
            std::process::exit(1);
        });
    std::fs::write(&output, pdf).unwrap_or_else(|error| {
        eprintln!("cannot write {}: {error}", output.display());
        std::process::exit(1);
    });
    println!(
        "{} pages in {:.0?}, written to {}",
        document.pages().len(),
        started.elapsed(),
        output.display()
    );

    // A second compilation reuses the work of the first one, as an editor
    // does at every keystroke.
    world.begin_compile();
    let started = std::time::Instant::now();
    let _ = typst::compile::<PagedDocument>(&world);
    println!("compiled again in {:.0?}", started.elapsed());
}

fn print_diagnostics(diagnostics: &[SourceDiagnostic]) {
    for diagnostic in diagnostics {
        eprintln!("{:?}: {}", diagnostic.severity, diagnostic.message);
        for hint in &diagnostic.hints {
            eprintln!("  hint: {}", hint.v);
        }
    }
}
