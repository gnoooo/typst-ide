//! A Typst [`World`](typst::World) for editors and other programs that
//! compile a project again at every change.
//!
//! A [`ProjectWorld`] compiles one project folder and stays alive between
//! compilations, so that comemo can reuse its work at every keystroke:
//!
//! - the main file, and another file open in the editor, come from unsaved
//!   content ([`ProjectWorld::set_main`], [`ProjectWorld::set_overlay`]),
//! - every other project file is read from disk, cached, and checked against
//!   the disk once per compilation ([`ProjectWorld::begin_compile`]). Paths
//!   and symlinks cannot lead out of the project,
//! - packages are found where the Typst CLI puts them, and `@preview` ones are
//!   downloaded from Typst Universe, with progress events
//!   ([`set_download_observer`], [`WorldBuilder::on_download`]),
//! - fonts are the embedded and system ones, plus chosen folders and the
//!   project's own font files ([`WorldBuilder`]),
//! - as a [`typst_ide::IdeWorld`], it lists the project files and the
//!   packages for completion (see [`universe`]).
//!
//! ```no_run
//! use typst_ide_world::ProjectWorld;
//! use typst_layout::PagedDocument;
//!
//! let mut world = ProjectWorld::new("/path/to/project", "");
//!
//! // At every change of the editor content:
//! world.set_main("main.typ", "= Hello").unwrap();
//! let document = typst::compile::<PagedDocument>(&world).output;
//! world.evict_unused_files();
//! ```

#![warn(missing_docs)]

mod files;
mod fonts;
mod packages;
pub mod universe;
mod world;

#[cfg(test)]
mod tests;

pub use files::{project_file_id, project_path_of};
pub use packages::{
    BODY_TIMEOUT, CONNECT_TIMEOUT, DownloadEvent, PROGRESS_STEP, RESPONSE_TIMEOUT,
    RETRY_FAILED_AFTER, http_agent, package_cache_dir, package_data_dir, set_download_observer,
};
pub use universe::PackageEntry;
pub use world::{DEFAULT_REGISTRY, ProjectWorld, WorldBuilder};
