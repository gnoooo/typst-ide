//! Tests of the whole crate (the Universe index has its own, in `universe`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tempfile::tempdir;
use typst::World;
use typst::diag::{EcoString, FileError, PackageError, PackageResult};
use typst::foundations::Datetime;
use typst::syntax::package::{PackageSpec, PackageVersion};
use typst::syntax::{FileId, RootedPath, VirtualPath, VirtualRoot};

use crate::files::*;
use crate::fonts::*;
use crate::packages::*;
use crate::universe;
use crate::world::*;

fn project_file_id(rel: &str) -> FileId {
    RootedPath::new(VirtualRoot::Project, VirtualPath::new(rel).unwrap()).intern()
}

/// A world whose package directories point into `dir`, so no test ever
/// reads (or downloads into) the real `~/.cache/typst` or `~/.local/share/typst`.
fn world_with_package_dirs(
    dir: &std::path::Path,
    package_cache: &std::path::Path,
    package_data: Option<&std::path::Path>,
) -> ProjectWorld {
    let mut world = ProjectWorld::new(dir, "= test");
    world.package_cache = package_cache.to_path_buf();
    world.package_data = package_data.map(Path::to_path_buf);
    world
}

/// A hermetic world plus the package cache/data directories it uses.
fn package_world(dir: &std::path::Path) -> (ProjectWorld, PathBuf, PathBuf) {
    let cache = dir.join("cache").join("typst").join("packages");
    let data = dir.join("data").join("typst").join("packages");
    let world = world_with_package_dirs(dir, &cache, Some(&data));
    (world, cache, data)
}

fn test_world(dir: &std::path::Path) -> (ProjectWorld, PathBuf) {
    let world = world_with_package_dirs(
        dir,
        &dir.join("cache").join("typst").join("packages"),
        Some(&dir.join("data").join("typst").join("packages")),
    );
    (world, dir.join("img.png"))
}

#[test]
fn today_is_the_local_date_not_the_utc_one() {
    use chrono::TimeZone;
    // 00:30 in Paris on 12 December is still 11 December in UTC.
    let paris = chrono::FixedOffset::east_opt(3600).unwrap();
    let now = paris.with_ymd_and_hms(2026, 12, 12, 0, 30, 0).unwrap();

    assert_eq!(today_at(now, None), Datetime::from_ymd(2026, 12, 12));
    let utc = typst::foundations::Duration::from(time::Duration::ZERO);
    assert_eq!(today_at(now, Some(utc)), Datetime::from_ymd(2026, 12, 11));
    let tokyo = typst::foundations::Duration::from(time::Duration::hours(9));
    assert_eq!(today_at(now, Some(tokyo)), Datetime::from_ymd(2026, 12, 12));
}

#[test]
fn file_entries_are_re_read_when_disk_content_changes() {
    let dir = tempdir().unwrap();
    let (mut world, img_path) = test_world(dir.path());
    std::fs::write(&img_path, b"v1").unwrap();
    let id = project_file_id("img.png");

    let first = world.file(id).unwrap();
    assert_eq!(&first[..], b"v1");

    // External rewrite, e.g. a script regenerating the image in place.
    // Use a different length so the (len, mtime) fingerprint always changes
    // even on filesystems with coarse mtime resolution (CI, tmpfs, NFS).
    std::fs::write(&img_path, b"version-2").unwrap();

    // Same world, cache NOT reset: the staleness check of the next
    // compilation must re-read it.
    world.begin_compile();
    let second = world.file(id).unwrap();
    assert_eq!(&second[..], b"version-2");
}

#[test]
fn unchanged_files_are_served_from_cache() {
    let dir = tempdir().unwrap();
    let (world, img_path) = test_world(dir.path());
    std::fs::write(&img_path, b"content").unwrap();
    let id = project_file_id("img.png");

    let first = world.file(id).unwrap();
    let second = world.file(id).unwrap();
    assert_eq!(&first[..], &second[..]);
}

#[test]
fn disk_is_checked_once_per_compilation() {
    let dir = tempdir().unwrap();
    let (mut world, img_path) = test_world(dir.path());
    std::fs::write(&img_path, b"v1").unwrap();
    let id = project_file_id("img.png");
    assert_eq!(&world.file(id).unwrap()[..], b"v1");

    // Within one compilation the snapshot stays consistent: no further
    // disk access, even though the file changed meanwhile.
    std::fs::write(&img_path, b"version-2").unwrap();
    assert_eq!(&world.file(id).unwrap()[..], b"v1");

    world.begin_compile();
    assert_eq!(&world.file(id).unwrap()[..], b"version-2");
}

#[test]
fn path_is_resolved_once_per_compilation() {
    let dir = tempdir().unwrap();
    let (mut world, img_path) = test_world(dir.path());
    std::fs::write(&img_path, b"v1").unwrap();
    std::fs::write(dir.path().join("chapter.typ"), "= One").unwrap();
    let img = project_file_id("img.png");
    let chapter = project_file_id("chapter.typ");
    let calls = |world: &ProjectWorld| world.resolve_calls.load(Ordering::Relaxed);

    for _ in 0..5 {
        world.file(img).unwrap();
        world.source(chapter).unwrap();
    }
    assert_eq!(calls(&world), 2, "one resolution per file and compilation");

    world.begin_compile();
    for _ in 0..5 {
        world.file(img).unwrap();
        world.source(chapter).unwrap();
    }
    assert_eq!(
        calls(&world),
        4,
        "the next compilation checks each file again"
    );
}

#[test]
fn files_unused_for_many_compilations_are_evicted() {
    let dir = tempdir().unwrap();
    let (mut world, img_path) = test_world(dir.path());
    std::fs::write(&img_path, b"image").unwrap();
    std::fs::write(dir.path().join("kept.typ"), "= Kept").unwrap();
    let img = project_file_id("img.png");
    let kept = project_file_id("kept.typ");
    let cached = |world: &ProjectWorld, id| world.files.lock().unwrap().contains_key(&id);

    // One compilation uses both files, the next ones only `kept.typ`.
    let compile = |world: &mut ProjectWorld, files: &[FileId]| {
        world.begin_compile();
        for &id in files {
            world.file(id).unwrap();
        }
        world.evict_unused_files();
    };
    compile(&mut world, &[img, kept]);
    for _ in 0..MAX_UNUSED_COMPILES {
        compile(&mut world, &[kept]);
    }
    assert!(cached(&world, img), "still within the limit");

    // Completions and tooltips load the sources without compiling: they
    // do not age the cache.
    for _ in 0..3 * MAX_UNUSED_COMPILES {
        world.begin_compile();
    }
    assert!(cached(&world, img), "hovers are not compilations");

    compile(&mut world, &[kept]);
    assert!(!cached(&world, img), "unused for too long");
    assert!(cached(&world, kept), "a file used at every compile stays");
    // An evicted file is simply read again.
    assert_eq!(&world.file(img).unwrap()[..], b"image");
}

/// Bytes of an embedded font, to write as a project font file.
fn font_file_bytes() -> (Vec<u8>, String) {
    let (font, info) = typst_kit::fonts::embedded().next().unwrap();
    (font.data().to_vec(), info.family)
}

#[test]
fn project_fonts_come_first_and_follow_the_folder() {
    let dir = tempdir().unwrap();
    let (mut world, _) = test_world(dir.path());
    let shared = FontOptions::default().store();
    let shared_len = project_len(&shared);

    // Not enabled: the shared book as it is.
    world.begin_compile();
    assert!(std::ptr::eq(world.book(), shared.book()));

    let (data, family) = font_file_bytes();
    std::fs::create_dir_all(dir.path().join("fonts")).unwrap();
    let font_path = dir.path().join("fonts").join("Mine.TTF");
    std::fs::write(&font_path, &data).unwrap();
    // Hidden folders and `node_modules` are skipped.
    for skipped in [".git", "node_modules"] {
        std::fs::create_dir_all(dir.path().join(skipped)).unwrap();
        std::fs::write(dir.path().join(skipped).join("x.ttf"), &data).unwrap();
    }

    world.load_project_fonts();
    world.begin_compile();
    assert_eq!(world.book().info(0).unwrap().family, family);
    assert!(world.book().info(shared_len).is_some());
    assert!(
        world.book().info(shared_len + 1).is_none(),
        "one project font only"
    );
    assert_eq!(world.font(0).unwrap().data().as_slice(), &data[..]);
    assert_eq!(
        world.font(1).unwrap().data().as_slice(),
        shared.font(0).unwrap().data().as_slice()
    );

    // A non-font file does not trigger a rescan, a font file does.
    std::fs::remove_file(&font_path).unwrap();
    world.reset_file(&dir.path().join("main.typ"));
    world.begin_compile();
    assert!(world.book().info(shared_len).is_some());
    world.reset_file(&font_path);
    world.begin_compile();
    assert!(std::ptr::eq(world.book(), shared.book()));
}

#[test]
fn progress_is_reported_by_steps_and_at_the_end() {
    let size = PROGRESS_STEP as usize * 3 + 100;
    let data = vec![7u8; size];
    let mut seen = Vec::new();
    let mut reader = ProgressReader::new(&data[..], |received| seen.push(received));
    let mut out = Vec::new();
    // Small reads, like a network body.
    let mut buf = [0u8; 1000];
    loop {
        let n = reader.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    assert_eq!(out, data);
    assert_eq!(seen.len(), 3, "two full steps, then the end: {seen:?}");
    assert!(seen[0] >= PROGRESS_STEP && seen[0] < PROGRESS_STEP + 1000);
    assert_eq!(*seen.last().unwrap(), size as u64);
}

#[test]
fn a_small_download_is_reported_once_at_the_end() {
    let data = [1u8; 10];
    let mut seen = Vec::new();
    let mut reader = ProgressReader::new(&data[..], |received| seen.push(received));
    std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
    assert_eq!(seen, vec![10]);
}

#[test]
fn only_transient_download_errors_are_retried() {
    assert!(is_transient(&ureq::Error::StatusCode(503)));
    assert!(is_transient(&ureq::Error::StatusCode(429)));
    assert!(is_transient(&ureq::Error::ConnectionFailed));
    assert!(!is_transient(&ureq::Error::StatusCode(404)));
    assert!(!is_transient(&ureq::Error::Timeout(ureq::Timeout::Global)));

    let mut calls = 0;
    let result: Result<(), u16> = retry(
        || {
            calls += 1;
            Err(404)
        },
        |status| *status >= 500,
    );
    assert_eq!((result, calls), (Err(404), 1));

    let mut calls = 0;
    let result = retry(
        || {
            calls += 1;
            if calls == 1 { Err(503) } else { Ok(()) }
        },
        |status| *status >= 500,
    );
    assert_eq!((result, calls), (Ok(()), 2));
}

#[test]
fn imported_sources_are_parsed_once_and_updated_in_place() {
    let dir = tempdir().unwrap();
    let (mut world, _) = test_world(dir.path());
    let path = dir.path().join("chapter.typ");
    std::fs::write(&path, "= One").unwrap();
    let id = project_file_id("chapter.typ");

    let first = world.source(id).unwrap();
    world.begin_compile();
    let second = world.source(id).unwrap();
    // Same parsed tree (Arc), not a fresh parse.
    assert!(std::ptr::eq(first.root(), second.root()));

    std::fs::write(&path, "= Two, longer").unwrap();
    world.begin_compile();
    let third = world.source(id).unwrap();
    assert_eq!(third.text(), "= Two, longer");
    assert_eq!(third.id(), id);
}

#[test]
fn deleted_files_are_not_served_from_cache() {
    let dir = tempdir().unwrap();
    let (mut world, img_path) = test_world(dir.path());
    std::fs::write(&img_path, b"content").unwrap();
    let id = project_file_id("img.png");
    assert!(world.file(id).is_ok());

    std::fs::remove_file(&img_path).unwrap();
    world.begin_compile();
    assert!(
        world.file(id).is_err(),
        "a file deleted on disk must not be served from the cache"
    );
}

#[test]
fn package_dir_without_ok_marker_is_not_trusted() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("package");
    std::fs::create_dir_all(&path).unwrap();

    assert!(
        !is_cached(&path),
        "a bare directory must not count as a cached package"
    );

    std::fs::write(path.join(".ok"), b"").unwrap();
    assert!(is_cached(&path));
}

#[test]
fn package_dir_with_typst_toml_is_trusted_without_ok_marker() {
    // The Typst CLI / typst-kit write no `.ok` marker, but a complete package
    // always contains a `typst.toml` manifest, so such a directory is reused.
    let dir = tempdir().unwrap();
    let path = dir.path().join("package");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("typst.toml"), b"[package]\nname = \"p\"\n").unwrap();

    assert!(!path.join(".ok").exists());
    assert!(
        is_cached(&path),
        "a Typst-downloaded package must be reused"
    );
    assert!(is_installed(&path));
}

#[test]
fn package_in_data_dir_is_used_without_network() {
    let dir = tempdir().unwrap();
    let (world, cache, data) = package_world(dir.path());
    let spec: PackageSpec = "@local/mypkg:1.0.0".parse().unwrap();
    let package_dir = data.join("local").join("mypkg").join("1.0.0");
    std::fs::create_dir_all(&package_dir).unwrap();
    std::fs::write(
        package_dir.join("typst.toml"),
        b"[package]\nname = \"mypkg\"\n",
    )
    .unwrap();

    let found = world.download_package(&spec).unwrap();
    assert_eq!(found, package_dir);
    assert!(
        !cache.exists(),
        "a package from the data directory must not touch the cache or the network"
    );
}

#[test]
fn preview_package_in_cache_without_ok_marker_is_reused() {
    let dir = tempdir().unwrap();
    let (world, cache, data) = package_world(dir.path());
    let spec: PackageSpec = "@preview/cetz:0.3.4".parse().unwrap();
    let package_dir = cache.join("preview").join("cetz").join("0.3.4");
    std::fs::create_dir_all(&package_dir).unwrap();
    std::fs::write(
        package_dir.join("typst.toml"),
        b"[package]\nname = \"cetz\"\n",
    )
    .unwrap();

    let found = world.download_package(&spec).unwrap();
    assert_eq!(found, package_dir);
    assert!(
        !package_dir.join(".ok").exists(),
        "reusing a package must not invent the `.ok` marker"
    );
    assert!(
        !data.exists(),
        "a cached package is not copied into the data directory"
    );
}

#[test]
fn absent_non_preview_package_is_not_found_without_network() {
    let dir = tempdir().unwrap();
    let (world, cache, _data) = package_world(dir.path());
    let spec: PackageSpec = "@local/absent:0.1.0".parse().unwrap();

    match world.download_package(&spec) {
        Err(PackageError::NotFound(missing)) => assert_eq!(missing, spec),
        other => panic!("expected PackageError::NotFound, got {other:?}"),
    }
    assert!(
        !cache.exists(),
        "a missing `local` package must not create a cache entry or hit the network"
    );
}

#[test]
fn package_downloads_are_bounded_in_time() {
    let dir = tempdir().unwrap();
    let (world, _, _) = package_world(dir.path());
    let timeouts = world.http.config().timeouts();
    assert_eq!(
        (timeouts.connect, timeouts.recv_body),
        (Some(CONNECT_TIMEOUT), Some(BODY_TIMEOUT)),
        "a stalled package download must time out instead of freezing the app"
    );
}

#[test]
fn package_dirs_use_the_typst_standard_layout() {
    let suffix = Path::new("typst").join("packages");
    assert!(package_cache_dir().ends_with(&suffix));
    if let Some(data) = package_data_dir() {
        assert!(data.ends_with(&suffix));
    }
}

#[test]
fn package_download_lock_recovers_from_poisoning() {
    // A panicking download poisons the process-wide lock; later downloads must
    // still run instead of propagating the poison to unrelated compilations.
    let _ = std::panic::catch_unwind(|| {
        let _guard = PACKAGE_DOWNLOAD_LOCK.lock().unwrap();
        panic!("poison the download lock");
    });
    assert!(PACKAGE_DOWNLOAD_LOCK.is_poisoned());
    let _guard = PACKAGE_DOWNLOAD_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
}

/// Builds an in-memory (uncompressed) tar archive laid out like a Typst
/// Universe package tarball: the package contents at the archive root.
fn test_archive(version: &str) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, content) in [
        (
            "typst.toml",
            format!("[package]\nname = \"mypkg\"\nversion = \"{version}\"\n"),
        ),
        ("lib.typ", "#let hello = 1\n".to_string()),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, name, content.as_bytes())
            .unwrap();
    }
    builder.into_inner().unwrap()
}

/// Names of the entries in `parent` (empty if the directory does not exist).
fn entries(parent: &Path) -> Vec<String> {
    std::fs::read_dir(parent)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn install_archive_extracts_atomically_and_leaves_no_temp_dir() {
    let dir = tempdir().unwrap();
    let (world, cache, _data) = package_world(dir.path());
    let spec: PackageSpec = "@preview/mypkg:1.0.0".parse().unwrap();

    let installed = world
        .install_archive(&spec, &test_archive("1.0.0"))
        .unwrap();

    assert_eq!(installed, cache.join("preview").join("mypkg").join("1.0.0"));
    assert_eq!(
        std::fs::read(installed.join("lib.typ")).unwrap(),
        b"#let hello = 1\n"
    );
    assert!(
        installed.join(".ok").is_file(),
        "our own downloads must keep writing the marker"
    );
    assert!(is_cached(&installed));
    assert_eq!(
        entries(installed.parent().unwrap()),
        vec!["1.0.0".to_string()],
        "no temporary directory may survive a successful install"
    );
    // The installed package is then served from the cache, without network.
    assert_eq!(world.download_package(&spec).unwrap(), installed);
}

#[test]
fn install_archive_replaces_an_untrusted_package_dir() {
    let dir = tempdir().unwrap();
    let (world, cache, _data) = package_world(dir.path());
    let spec: PackageSpec = "@preview/stale:1.0.0".parse().unwrap();
    let package_dir = cache.join("preview").join("stale").join("1.0.0");
    // Half-extracted leftover from an older version: no `typst.toml`, no `.ok`.
    std::fs::create_dir_all(&package_dir).unwrap();
    std::fs::write(package_dir.join("junk.txt"), b"junk").unwrap();
    assert!(!is_cached(&package_dir));

    let installed = world
        .install_archive(&spec, &test_archive("1.0.0"))
        .unwrap();

    assert_eq!(installed, package_dir);
    assert!(installed.join("typst.toml").is_file());
    assert!(
        !installed.join("junk.txt").exists(),
        "an untrusted directory must be replaced, not merged"
    );
}

#[test]
fn install_archive_keeps_a_concurrently_installed_package() {
    let dir = tempdir().unwrap();
    let (world, cache, _data) = package_world(dir.path());
    let spec: PackageSpec = "@preview/raced:1.0.0".parse().unwrap();
    let package_dir = cache.join("preview").join("raced").join("1.0.0");
    // Another process (e.g. the Typst CLI) won the race and installed first.
    std::fs::create_dir_all(&package_dir).unwrap();
    std::fs::write(
        package_dir.join("typst.toml"),
        b"[package]\nname = \"raced\"\n",
    )
    .unwrap();
    std::fs::write(package_dir.join("marker"), b"winner").unwrap();

    let installed = world
        .install_archive(&spec, &test_archive("1.0.0"))
        .unwrap();

    assert_eq!(installed, package_dir);
    assert_eq!(std::fs::read(installed.join("marker")).unwrap(), b"winner");
    assert!(
        !installed.join("lib.typ").exists(),
        "our losing copy must not be merged into theirs"
    );
    assert_eq!(
        entries(package_dir.parent().unwrap()),
        vec!["1.0.0".to_string()],
        "our temporary directory must be removed"
    );
}

#[test]
fn failed_install_cleans_up_the_temp_dir() {
    let dir = tempdir().unwrap();
    let (world, cache, _data) = package_world(dir.path());
    let spec: PackageSpec = "@preview/broken:0.1.0".parse().unwrap();

    // Corrupt the first header: tar rejects it with a checksum mismatch.
    let mut broken = test_archive("0.1.0");
    broken[0] ^= 0xFF;

    let error = world.install_archive(&spec, &broken).unwrap_err();
    assert!(
        matches!(error, PackageError::MalformedArchive(_)),
        "got {error:?}"
    );

    let package_dir = cache.join("preview").join("broken").join("0.1.0");
    assert!(
        !package_dir.exists(),
        "a failed install must not publish anything"
    );
    assert_eq!(
        entries(package_dir.parent().unwrap()),
        Vec::<String>::new(),
        "a failed install must remove its temporary directory"
    );
}

#[test]
fn existing_package_dir_is_reused_without_creating_temp_dirs() {
    let dir = tempdir().unwrap();
    let (world, cache, _data) = package_world(dir.path());
    let spec: PackageSpec = "@preview/mypkg:1.0.0".parse().unwrap();
    let package_dir = cache.join("preview").join("mypkg").join("1.0.0");
    std::fs::create_dir_all(&package_dir).unwrap();
    std::fs::write(
        package_dir.join("typst.toml"),
        b"[package]\nname = \"mypkg\"\n",
    )
    .unwrap();

    assert_eq!(world.download_package(&spec).unwrap(), package_dir);
    assert_eq!(
        entries(package_dir.parent().unwrap()),
        vec!["1.0.0".to_string()],
        "an already installed package must not create a temporary directory"
    );
}

#[test]
fn temp_dirs_are_unique_siblings_and_removed_on_drop() {
    let dir = tempdir().unwrap();
    let parent = dir.path().join("preview").join("mypkg");
    std::fs::create_dir_all(&parent).unwrap();
    let version: PackageVersion = "1.2.3".parse().unwrap();

    let first = TempPackageDir::create(&parent, &version).unwrap();
    let second = TempPackageDir::create(&parent, &version).unwrap();

    for temp in [first.path(), second.path()] {
        assert_eq!(temp.parent(), Some(parent.as_path()));
        let name = temp.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".1.2.3."), "unexpected temp name {name}");
        assert!(
            name.contains(&std::process::id().to_string()),
            "unexpected temp name {name}"
        );
        assert!(name.ends_with(".tmp"), "unexpected temp name {name}");
        assert!(temp.is_dir());
    }
    assert_ne!(
        first.path(),
        second.path(),
        "concurrent downloads must not share a temporary directory"
    );

    let first_path = first.path().to_path_buf();
    let second_path = second.path().to_path_buf();
    drop(first);
    drop(second);
    assert!(
        !first_path.exists(),
        "dropping the guard must remove the temp dir"
    );
    assert!(
        !second_path.exists(),
        "dropping the guard must remove the temp dir"
    );
}

#[test]
fn edge_sample_changes_when_content_changes() {
    // Up to 2 x SAMPLE_EDGE bytes the two edge samples cover the whole
    // content, so a same-length in-place rewrite is caught deterministically.
    // Above that the gap between the two samples stays invisible (known
    // limit of the cheap edge approach)
    let old: Vec<u8> = (0..8 * 1024usize).map(|i| (i % 251) as u8).collect();
    let mut new = old.clone();
    new[4096] ^= 0xFF;
    assert_eq!(old.len(), new.len());
    assert_ne!(sample_from_bytes(&old), sample_from_bytes(&new));
}

#[test]
fn edge_sample_is_stable_for_identical_content() {
    let content: Vec<u8> = (0..2048usize).map(|i| (i % 251) as u8).collect();
    assert_eq!(
        sample_from_bytes(&content.clone()),
        sample_from_bytes(&content)
    );
}

#[test]
fn edge_sample_covers_small_files_entirely() {
    let a = b"v1".to_vec();
    let b = b"v2".to_vec();
    assert_eq!(a.len(), b.len());
    assert_ne!(sample_from_bytes(&a), sample_from_bytes(&b));
}

#[test]
fn edge_sample_matches_between_bytes_and_disk() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("img.png");
    let content: Vec<u8> = (0..16 * 1024usize).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &content).unwrap();
    let len = std::fs::metadata(&path).unwrap().len();
    assert_eq!(
        sample_from_file(&path, len).unwrap(),
        sample_from_bytes(&content)
    );
}

#[cfg(unix)]
#[test]
fn symlink_escape_outside_project_or_package_root_is_rejected() {
    use std::os::unix::fs::symlink;

    let outer = tempdir().unwrap();
    let secret = outer.path().join("secret.txt");
    std::fs::write(&secret, b"top-secret").unwrap();

    let project = outer.path().join("project");
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::write(project.join("normal.txt"), b"ok").unwrap();
    std::fs::write(project.join("sub").join("nested.txt"), b"nested").unwrap();
    symlink(&secret, project.join("escape_file.txt")).unwrap();
    symlink(outer.path(), project.join("escape_dir")).unwrap();
    symlink(
        project.join("sub").join("nested.txt"),
        project.join("in_root_link.txt"),
    )
    .unwrap();

    // Reach the project root itself through a symlink.
    let project_link = outer.path().join("project_link");
    symlink(&project, &project_link).unwrap();

    let (world, _cache, data) = package_world(&project_link);

    // Normal file, file in subdirectory, and in-project symlink all work,
    // even when the project root is reached via a symlink.
    assert_eq!(
        &world.file(project_file_id("normal.txt")).unwrap()[..],
        b"ok"
    );
    assert_eq!(
        &world.file(project_file_id("sub/nested.txt")).unwrap()[..],
        b"nested"
    );
    assert_eq!(
        &world.file(project_file_id("in_root_link.txt")).unwrap()[..],
        b"nested"
    );

    // Missing file still reports NotFound rather than AccessDenied.
    assert!(matches!(
        world.file(project_file_id("does_not_exist.txt")),
        Err(FileError::NotFound(_))
    ));

    // Symlinks escaping the project root are denied.
    assert_eq!(
        world.file(project_file_id("escape_file.txt")),
        Err(FileError::AccessDenied)
    );
    assert_eq!(
        world.file(project_file_id("escape_dir/secret.txt")),
        Err(FileError::AccessDenied)
    );

    // Same containment for package directories.
    let spec: PackageSpec = "@local/pkg:1.0.0".parse().unwrap();
    let pkg_dir = data.join("local").join("pkg").join("1.0.0");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::write(pkg_dir.join("typst.toml"), b"[package]\nname = \"pkg\"\n").unwrap();
    std::fs::write(pkg_dir.join("lib.typ"), b"#let x = 1").unwrap();
    symlink(&secret, pkg_dir.join("leak.txt")).unwrap();

    let pkg_file = |rel: &str| {
        RootedPath::new(
            VirtualRoot::Package(spec.clone()),
            VirtualPath::new(rel).unwrap(),
        )
        .intern()
    };
    assert_eq!(&world.file(pkg_file("lib.typ")).unwrap()[..], b"#let x = 1");
    assert_eq!(
        world.file(pkg_file("leak.txt")),
        Err(FileError::AccessDenied)
    );
}

#[test]
fn decode_package_archive_enforces_compressed_and_decompressed_caps() {
    let valid_tar = test_archive("1.0.0");
    // Wrap valid_tar in a minimal RFC 1952 stored-deflate gzip stream.
    let gzip_store = |payload: &[u8]| -> Vec<u8> {
        assert!(payload.len() <= u16::MAX as usize);
        let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 0xff];
        out.push(0x01); // BFINAL=1, BTYPE=00 (stored)
        let len = payload.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(payload);
        // CRC32 + ISIZE
        let mut crc: u32 = 0xffff_ffff;
        for &b in payload {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out
    };

    let gz = gzip_store(&valid_tar);
    let decoded = decode_package_archive(
        std::io::Cursor::new(&gz),
        MAX_COMPRESSED_ARCHIVE_SIZE,
        MAX_DECOMPRESSED_ARCHIVE_SIZE,
    )
    .unwrap();
    assert_eq!(decoded, valid_tar);

    // Compressed cap exceeded.
    let err =
        decode_package_archive(std::io::Cursor::new(&gz), gz.len() - 1, 1024 * 1024).unwrap_err();
    assert!(
        matches!(err, PackageError::MalformedArchive(_)),
        "got {err:?}"
    );

    // Decompressed cap exceeded (gzip bomb).
    let err = decode_package_archive(
        std::io::Cursor::new(&gz),
        MAX_COMPRESSED_ARCHIVE_SIZE,
        valid_tar.len() - 1,
    )
    .unwrap_err();
    assert!(
        matches!(err, PackageError::MalformedArchive(_)),
        "got {err:?}"
    );
}

#[test]
fn same_length_middle_edit_with_unchanged_mtime_is_re_read() {
    let dir = tempdir().unwrap();
    let (mut world, path) = test_world(dir.path());
    // 32 KB file: well above 2 * SAMPLE_EDGE (8 KB), so the middle is
    // outside the 4 KB head/tail edges.
    let mut content = vec![b'a'; 32 * 1024];
    std::fs::write(&path, &content).unwrap();
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    let id = project_file_id("img.png");

    let first = world.file(id).unwrap();
    assert_eq!(first[16 * 1024], b'a');

    // Edit in the middle while keeping the exact same length and mtime.
    content[16 * 1024] = b'Z';
    std::fs::write(&path, &content).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();

    world.begin_compile();
    let second = world.file(id).unwrap();
    assert_eq!(
        second[16 * 1024],
        b'Z',
        "same-length middle edit with unchanged mtime must not be served stale"
    );
}

#[test]
fn the_http_client_times_each_step_and_trusts_the_system_certificates() {
    let agent = http_agent();
    let timeouts = agent.config().timeouts();
    assert_eq!(timeouts.connect, Some(CONNECT_TIMEOUT));
    assert_eq!(timeouts.recv_response, Some(RESPONSE_TIMEOUT));
    assert_eq!(timeouts.recv_body, Some(BODY_TIMEOUT));
    // No budget for the whole request: a slow download may take long.
    assert_eq!(timeouts.global, None);
    assert!(matches!(
        agent.config().tls_config().root_certs(),
        ureq::tls::RootCerts::PlatformVerifier
    ));
}

fn spec(text: &str) -> PackageSpec {
    text.parse().unwrap()
}

#[test]
fn a_failed_download_is_remembered_for_a_while() {
    let package = spec("@preview/remembered-failure:1.0.0");
    let start = Instant::now();
    let failed: PackageResult<()> = Err(PackageError::NotFound(package.clone()));
    remember_download(&package, &failed, start);
    let later = |secs| start + Duration::from_secs(secs);
    assert_eq!(
        recent_failure(&package, later(30)),
        Some(PackageError::NotFound(package.clone()))
    );
    assert_eq!(recent_failure(&package, later(61)), None);
    // A success forgets it.
    remember_download(&package, &failed, start);
    remember_download(&package, &Ok(()), start);
    assert_eq!(recent_failure(&package, later(1)), None);
}

/// A registry on localhost answering 404 to every request, and the number
/// of requests it got.
fn missing_registry() -> (String, Arc<AtomicU64>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicU64::new(0));
    let counter = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            counter.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    (format!("http://{address}"), requests)
}

#[test]
fn a_missing_package_is_asked_for_once_a_minute() {
    let dir = tempdir().unwrap();
    let (mut world, _, _) = package_world(dir.path());
    let (registry, requests) = missing_registry();
    world.registry = registry;
    let package = spec("@preview/no-such-package-here:1.0.0");
    let id = RootedPath::new(
        VirtualRoot::Package(package.clone()),
        VirtualPath::new("lib.typ").unwrap(),
    )
    .intern();

    for _ in 0..3 {
        world.begin_compile();
        let error = world.source(id).unwrap_err();
        assert_eq!(
            error,
            FileError::Package(PackageError::NotFound(package.clone()))
        );
    }
    // 404 is not retried, and the next compilations reuse the answer.
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[test]
fn completion_gets_the_project_files() {
    let dir = tempdir().unwrap();
    for file in [
        "main.typ",
        "chapters/intro.typ",
        "img/photo.png",
        "img/.thumb.png",
        ".git/config.png",
        "node_modules/x/y.png",
        "target/out.png",
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
    let (world, _) = test_world(dir.path());
    let mut files: Vec<String> = typst_ide::IdeWorld::files(&world)
        .into_iter()
        .filter_map(project_path_of)
        .collect();
    files.sort();
    assert_eq!(files, ["chapters/intro.typ", "img/photo.png", "main.typ"]);
}

#[test]
fn completion_gets_universe_and_local_packages() {
    let dir = tempdir().unwrap();
    let (mut world, cache, data) = package_world(dir.path());
    for (root, package, manifest) in [
        (&data, "local/mylib/0.1.0", true),
        (&cache, "preview/cetz/0.4.0", true),
        (&cache, "preview/offline/2.0.0", true),
        (&cache, "preview/broken/1.0.0", false),
        (&cache, "preview/odd/not-a-version", true),
    ] {
        let path = root.join(package);
        std::fs::create_dir_all(&path).unwrap();
        if manifest {
            std::fs::write(path.join("typst.toml"), "").unwrap();
        }
    }
    let requests = Arc::new(AtomicU64::new(0));
    let counter = requests.clone();
    universe::set_request(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let drawing = Some(EcoString::from("Drawing"));
    universe::set_packages(
        vec![
            (spec("@preview/cetz:0.4.0"), drawing.clone()),
            (spec("@preview/cetz:0.3.0"), drawing.clone()),
        ],
        false,
    );

    world.begin_compile();
    let mut packages: Vec<(String, Option<EcoString>)> = typst_ide::IdeWorld::packages(&world)
        .iter()
        .map(|(spec, description)| (spec.to_string(), description.clone()))
        .collect();
    packages.sort();
    assert_eq!(
        packages,
        [
            ("@local/mylib:0.1.0".to_owned(), None),
            ("@preview/cetz:0.3.0".to_owned(), drawing.clone()),
            ("@preview/cetz:0.4.0".to_owned(), drawing.clone()),
            ("@preview/offline:2.0.0".to_owned(), None),
        ]
    );
    // The list is old: a newer one is asked for, once per compilation.
    typst_ide::IdeWorld::packages(&world);
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    universe::set_packages(vec![(spec("@preview/cetz:0.4.0"), drawing)], true);
    world.begin_compile();
    assert_eq!(typst_ide::IdeWorld::packages(&world).len(), 3);
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

/// A world with the options of `builder`, whose package folders are in `dir`.
fn built_world(dir: &Path, builder: WorldBuilder) -> ProjectWorld {
    builder
        .package_cache_dir(dir.join("cache"))
        .package_data_dir(Some(dir.join("data")))
        .build()
}

#[test]
fn the_builder_gives_inputs_and_a_fixed_date() {
    let dir = tempdir().unwrap();
    let builder = ProjectWorld::builder(dir.path())
        .input("edition", "second")
        .creation_timestamp(86_400 * 365);
    let mut world = built_world(dir.path(), builder);
    world
        .set_main(
            "main.typ",
            "#assert.eq(sys.inputs.edition, \"second\")\n\
             #assert.eq(datetime.today(), datetime(year: 1971, month: 1, day: 1))",
        )
        .unwrap();
    // `set_main` takes the time again: a fixed one stays.
    let result = typst::compile::<typst_layout::PagedDocument>(&world).output;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(world.root(), dir.path());

    // Without options: no input.
    let world = ProjectWorld::new(dir.path(), "#assert.eq(sys.inputs, (:))");
    assert!(
        typst::compile::<typst_layout::PagedDocument>(&world)
            .output
            .is_ok()
    );
}

#[test]
fn an_offline_world_never_downloads() {
    let dir = tempdir().unwrap();
    let (registry, requests) = missing_registry();
    let builder = ProjectWorld::builder(dir.path())
        .registry(format!("{registry}/"))
        .offline(true);
    let world = built_world(dir.path(), builder);
    let package = spec("@preview/offline-only-package:1.0.0");
    let error = world.download_package(&package).unwrap_err();
    assert!(matches!(error, PackageError::NetworkFailed(_)), "{error:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    // A package already on disk is still found.
    let cached = dir.path().join("cache/preview/offline-only-package/1.0.0");
    std::fs::create_dir_all(&cached).unwrap();
    std::fs::write(cached.join("typst.toml"), "").unwrap();
    assert_eq!(world.download_package(&package).unwrap(), cached);
}

#[test]
fn a_world_observer_hears_about_its_downloads() {
    let dir = tempdir().unwrap();
    let (registry, _) = missing_registry();
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let heard = events.clone();
    let builder = ProjectWorld::builder(dir.path())
        .registry(registry)
        .on_download(move |event| heard.lock().unwrap().push(event.clone()));
    let world = built_world(dir.path(), builder);
    let package = spec("@preview/observed-package:1.0.0");
    assert!(world.download_package(&package).is_err());
    let package = package.to_string();
    assert_eq!(
        *events.lock().unwrap(),
        [
            DownloadEvent::Started {
                package: package.clone()
            },
            DownloadEvent::Finished { package, ok: false },
        ]
    );
}

#[test]
fn font_options_choose_the_fonts() {
    let dir = tempdir().unwrap();
    let fonts = dir.path().join("fonts");
    std::fs::create_dir_all(&fonts).unwrap();
    let (data, family) = font_file_bytes();
    std::fs::write(fonts.join("only.ttf"), data).unwrap();

    let builder = ProjectWorld::builder(dir.path())
        .system_fonts(false)
        .embedded_fonts(false)
        .font_dir(&fonts);
    let world = built_world(dir.path(), builder);
    assert_eq!(world.book().info(0).map(|info| &info.family), Some(&family));
    assert!(world.book().info(1).is_none());

    // No font at all.
    let builder = ProjectWorld::builder(dir.path())
        .system_fonts(false)
        .embedded_fonts(false);
    let world = built_world(dir.path(), builder);
    assert!(world.book().info(0).is_none());

    // Project fonts from the builder, before the others.
    std::fs::write(dir.path().join("project.ttf"), font_file_bytes().0).unwrap();
    let builder = ProjectWorld::builder(dir.path())
        .system_fonts(false)
        .embedded_fonts(false)
        .project_fonts(true);
    let mut world = built_world(dir.path(), builder);
    world.begin_compile();
    assert_eq!(world.book().info(0).map(|info| &info.family), Some(&family));
}
