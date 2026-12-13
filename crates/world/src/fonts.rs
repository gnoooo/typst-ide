//! Fonts: the ones of the system, of Typst and of chosen folders, searched
//! once per process for each set of options, then the font files of the
//! project folder, which come first.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use typst::text::{Font, FontBook, FontInfo};
use typst::utils::LazyHash;
use typst_kit::fonts::{FontPath, FontStore};

use crate::files::walk_project;

/// Which fonts a world uses besides the project's own (see
/// [`WorldBuilder`](crate::WorldBuilder)).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FontOptions {
    /// The fonts installed on the system.
    pub(crate) system: bool,
    /// The fonts that come with Typst (`embedded-fonts` feature).
    #[cfg_attr(not(feature = "embedded-fonts"), allow(dead_code))]
    pub(crate) embedded: bool,
    /// Folders searched for font files, first.
    pub(crate) dirs: Vec<PathBuf>,
}

impl Default for FontOptions {
    fn default() -> Self {
        Self {
            system: true,
            embedded: true,
            dirs: Vec::new(),
        }
    }
}

/// The fonts already searched, per set of options. Searching the system
/// fonts can take hundreds of milliseconds on Linux, so worlds with the same
/// options share them.
static FONT_STORES: LazyLock<Mutex<HashMap<FontOptions, Arc<FontStore>>>> =
    LazyLock::new(Default::default);

impl FontOptions {
    /// The fonts of these options: the folders first, then the embedded and
    /// the system ones. Searched at the first call, then shared.
    pub(crate) fn store(&self) -> Arc<FontStore> {
        let mut stores = FONT_STORES.lock().unwrap_or_else(|p| p.into_inner());
        stores
            .entry(self.clone())
            .or_insert_with(|| {
                let mut store = FontStore::new();
                for dir in &self.dirs {
                    store.extend(typst_kit::fonts::scan(dir));
                }
                #[cfg(feature = "embedded-fonts")]
                if self.embedded {
                    store.extend(typst_kit::fonts::embedded());
                }
                if self.system {
                    store.extend(typst_kit::fonts::system());
                }
                Arc::new(store)
            })
            .clone()
    }
}

/// Fonts of a world: the project's own font files first, so that they win
/// over a system font of the same family, then the shared system and embedded
/// fonts. Indices of the combined book follow that order.
pub(crate) struct Fonts {
    pub(crate) shared: Arc<FontStore>,
    pub(crate) project: FontStore,
    /// Project fonts followed by the shared ones. `None` while the project
    /// has no font, the shared book being served as it is.
    pub(crate) book: Option<LazyHash<FontBook>>,
    /// [`ProjectWorld::load_project_fonts`] was called.
    pub(crate) project_enabled: bool,
    /// The project folder must be scanned again before the next compilation.
    pub(crate) project_dirty: bool,
}

impl Fonts {
    pub(crate) fn new(shared: Arc<FontStore>) -> Self {
        Self {
            shared,
            project: FontStore::new(),
            book: None,
            project_enabled: false,
            project_dirty: false,
        }
    }

    pub(crate) fn load_project(&mut self, root: &Path) {
        self.project_dirty = false;
        let mut project = FontStore::new();
        project.extend(scan_project_fonts(root));
        self.book = (project_len(&project) > 0).then(|| {
            let mut book = FontBook::new();
            for store in [&project, &*self.shared] {
                let infos = (0..).map_while(|index| store.book().info(index));
                for info in infos {
                    book.push(info.clone());
                }
            }
            LazyHash::new(book)
        });
        self.project = project;
    }

    pub(crate) fn book(&self) -> &LazyHash<FontBook> {
        self.book.as_ref().unwrap_or_else(|| self.shared.book())
    }

    pub(crate) fn font(&self, index: usize) -> Option<Font> {
        if self.book.is_none() {
            return self.shared.font(index);
        }
        let project = project_len(&self.project);
        if index < project {
            self.project.font(index)
        } else {
            self.shared.font(index - project)
        }
    }
}

/// Number of fonts in a store.
pub(crate) fn project_len(store: &FontStore) -> usize {
    (0..)
        .take_while(|&index| store.book().info(index).is_some())
        .count()
}

/// Extensions of the font files picked up in a project folder.
pub(crate) const FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Folders under this depth below the project root are not searched for fonts.
pub(crate) const PROJECT_FONT_MAX_DEPTH: usize = 4;

pub(crate) fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            FONT_EXTENSIONS
                .iter()
                .any(|font| ext.eq_ignore_ascii_case(font))
        })
}

/// Font files of a project folder, in a stable (sorted) order (see
/// [`walk_project`]).
pub(crate) fn scan_project_fonts(root: &Path) -> Vec<(FontPath, FontInfo)> {
    let mut fonts = Vec::new();
    walk_project(root, PROJECT_FONT_MAX_DEPTH, |path| {
        if !is_font_file(path) {
            return;
        }
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        for (index, info) in FontInfo::iter(&data).enumerate() {
            let index = index as u32;
            fonts.push((
                FontPath {
                    path: path.to_path_buf(),
                    index,
                },
                info,
            ));
        }
    });
    fonts
}
