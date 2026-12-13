//! The Typst Universe package index, from `typst-ide-world`, and the
//! versions of a package already on this computer.

pub use typst_ide_world::universe::{
    INDEX_URL, MAX_AGE, PackageIndex, PackageSummary, enable_completion, fetch_index, load_index,
    publish, summarize,
};

/// Versions of `name` already on this computer: downloaded to Typst's
/// package cache or installed in its data directory (`@preview` only).
pub fn local_versions(name: &str) -> Vec<String> {
    // Package names are simple identifiers: anything else is no package.
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Vec::new();
    }
    let dirs = [
        Some(typst_ide_world::package_cache_dir()),
        typst_ide_world::package_data_dir(),
    ];
    let mut found: Vec<String> = dirs
        .into_iter()
        .flatten()
        .filter_map(|dir| std::fs::read_dir(dir.join("preview").join(name)).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|e| e.path().join("typst.toml").is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    found.sort();
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_versions_rejects_paths() {
        assert!(local_versions("../..").is_empty());
        assert!(local_versions("").is_empty());
    }
}
