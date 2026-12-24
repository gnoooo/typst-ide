# Development

<p align="center">
  <a href="../README.md">README</a> · <a href="INSTALL.md">Install</a> · <a href="USAGE.md">Usage</a> · <a href="CONFIGURATION.md">Configuration</a>
</p>
<p align="center">
  <a href="ARCHITECTURE.md">Architecture</a> · <a href="TROUBLESHOOTING.md">Troubleshooting</a> · <strong>Development</strong> · <a href="../CHANGELOG.md">Changelog</a>
</p>

## Prerequisites

| Tool | Version (pinned in CI) |
|---|---|
| Rust and Cargo | 1.98.1 |
| Node.js and npm | 20.20.2 |
| Tauri CLI | 2.12.0, `npm install -g @tauri-apps/cli@2.12.0` or `cargo install tauri-cli` |
| Linux system libraries | `webkit2gtk-4.1` and GTK 3 development packages |

## Setup

```bash
git clone https://github.com/gnoooo/typst-ide
cd typst-ide
./dev/hooks/install.sh             # git hooks, once per clone
cd frontend && npm install && npm run build && cd ..
```

Tauri embeds `frontend/dist` at compile time, so `cargo check` and
`cargo test` fail until the frontend has been built once.

Then run the app with hot reload:

```bash
./manage.sh dev
```

## The project manager

`manage.sh` drives everything. `./manage.sh help` lists the commands.

| Command | What it does |
|---|---|
| `./manage.sh dev` | run `tauri dev` |
| `./manage.sh test [rust\|front\|all]` | the Rust and Vitest suites |
| `./manage.sh check` | version consistency (the app's and Typst's), `cargo fmt`, `cargo check`, clippy, ESLint, npm audit, exit codes |
| `./manage.sh build [targets] [options]` | frontend and bundles, see [Building](#building) |
| `./manage.sh bump <version\|major\|minor\|patch>` | set the version everywhere, `--dry-run` available |
| `./manage.sh info` | name, version, consistency, git state |
| `./manage.sh clean [build\|cache\|dist\|image\|all]` | remove build output safely, `--dry-run` available |
| `./manage.sh flatpak-sources`, `flatpak-build`, `flatpak-run`, `flatpak-bump <tag>` | Flatpak packaging |
| `./manage.sh aur-bump <tag>` | checksum of the released source archive in the AUR `PKGBUILD` |
| `./manage.sh notices` | regenerate `THIRD_PARTY_NOTICES.md` after a dependency change (`check` fails until then) |

## Tests

```bash
./manage.sh test                   # everything
cd frontend && npx vitest run      # frontend only
cargo test --workspace             # Rust only
cd frontend && npm run lint        # ESLint
```

- **Frontend**: Vitest with Monaco and the Tauri API mocked
  (`frontend/tests/`), including the workspace, autosave, preview and XSS sinks.
- **Rust**: `crates/core` compiles real Typst projects in temporary folders
  (diagnostics, clicks, cursor jump, multi-file), `crates/app` tests the
  commands and the sandbox.
- **Benchmark**: `cargo run --release -p core --example bench_preview -- DIR`
  measures the preview pipeline on a project. `crates/core/examples/gen_bench_doc.py`
  generates a large test document.

- **Lint**: ESLint with its recommended rules (`frontend/eslint.config.mjs`).
  It finds undefined names, unused code and likely mistakes, not style. A
  value left unused on purpose starts with `_`, and an empty `catch {}`
  ignores an error on purpose.

Before pushing, `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`,
`npm run lint` and `npm run build` should be clean. The CI runs the same.

## Git hooks

`./dev/hooks/install.sh` installs:

- **pre-commit**: blocks secrets in staged files and checks `rustfmt` on
  staged Rust files.
- **pre-push**: checks that a pushed tag matches the version files
  (metainfo included).

## Building

```bash
./manage.sh build                          # native bundles, plus Windows if the cross toolchain is present
./manage.sh build appimage                 # one bundle (the AppImage is post-processed)
./manage.sh build appimage,deb,rpm         # several bundles
./manage.sh build windows                  # NSIS installer and portable .exe (MinGW, cross-compiled)
./manage.sh build windows --container      # same with MSVC through cargo-xwin, like the CI
./manage.sh build all --container          # everything, in the release container
./manage.sh build rust                     # frontend and cargo release only
./manage.sh build appimage --quick         # much faster local build, not for publishing
```

Artifacts land in `target/dist/{linux,windows}/` for host builds and in
`target/container/dist/{linux,windows}/` for `--container` builds.

- **Release profile**: optimized for speed (`opt-level = 3`, thin LTO, one
  codegen unit), which takes tens of minutes on a 2-core machine. `--quick`
  overrides it with `CARGO_PROFILE_RELEASE_*` variables for local builds only.
- **Container**: release builds run in an `ubuntu:22.04` container so the
  binaries work on older glibc. Windows is cross-compiled there with
  `cargo-xwin`. There is no Windows container on Linux.
- **Without `--container`**, Windows is built with MinGW only when
  `mingw64-gcc`, the Rust `x86_64-pc-windows-gnu` standard library and the NSIS
  stubs are installed. On Fedora:

  ```bash
  sudo dnf install mingw64-gcc mingw64-gcc-c++ rust-std-static-x86_64-pc-windows-gnu mingw32-nsis
  ```

  The MinGW portable executable needs `WebView2Loader.dll` next to it. The
  container and the CI build a self-contained one.
- **`target/` grows fast**: `./manage.sh clean` removes intermediates and
  caches, keeps the published `dist/` by default, and never runs `cargo clean`.

The underlying Tauri commands, for reference:

```bash
cd crates/app && NO_STRIP=1 cargo tauri build --target x86_64-unknown-linux-gnu        # Linux
cd crates/app && cargo tauri build --bundles nsis --target x86_64-pc-windows-gnu       # Windows, MinGW
tauri build --bundles nsis --runner cargo-xwin --target x86_64-pc-windows-msvc        # Windows, MSVC
```

`NO_STRIP=1` avoids the `failed to run linuxdeploy` error on Linux.

In-depth notes (in French): [AppImage](appimage.md) (pipeline, post-processing,
container), [Windows](windows-build.md) (MinGW, container MSVC, VM) and
[Flatpak](flatpak.md) (manifest, permissions, Flathub maintenance).

## Continuous integration

| Workflow | Trigger | What it does |
|---|---|---|
| `ci.yml` | push to `main` or `dev`, pull request | frontend tests and build, `manage.sh check` (with ESLint), clippy, npm and Rust dependency audits, Rust tests. Also the World and core tests on Windows, and a check of `crates/world` with Rust 1.92, its promised minimum |
| `release.yml` | `v*` tag | builds every bundle (Linux in `ubuntu-22.04`, Windows on `windows-latest`), publishes the GitHub release with `SHA256SUMS` |
| `flatpak.yml` | `v*` tag | verification build of the Flatpak for x86_64 and aarch64 (the published build is made by Flathub) |

The CI uses the same pinned tools as the local container, the only difference
being that Windows is compiled natively with MSVC.

### Pull requests

Pull requests target `dev`. The `check-and-test` job of `ci.yml` must pass
before one can be merged into `dev` or `main` (a GitHub rule, the repository
admin can still push directly). For a first-time contributor, GitHub waits for
the maintainer's approval before running the CI at all, so read the changes
first.

The template in `.github/pull_request_template.md` lists what a reviewer
expects: how the change was tried in the app, on which system, and the usual
chores (changelog, both translations, regenerated sources).

`cargo audit` fails on any known vulnerability. An advisory that cannot be
fixed here (one coming from Typst itself, for example) is ignored in
`.cargo/audit.toml`, with the reason and the condition to remove it.

### Dependency updates

Dependabot (`.github/dependabot.yml`) opens its pull requests on `dev` once a
month, one per ecosystem: the Rust crates, the Typst crates apart (a new Typst
version needs code changes and a new version of `crates/world`, see
[Typst updates](#typst-updates)), the frontend packages and the GitHub
Actions. The Rust toolchain action is left out, its
versions are bumped by hand with the release container.

A pull request that changes `Cargo.lock` or `frontend/package-lock.json` stays
red until the Flatpak sources and the third-party notices follow:

```bash
gh pr checkout <number>
./manage.sh flatpak-sources
./manage.sh notices
./manage.sh check
git commit -am "build(deps): regenerate the Flatpak sources and notices"
git push
```

### Typst updates

Typst is linked as a library: the `typst*` crates in `crates/core` and
`crates/world`, plus typstyle (`typstyle-core`), which reads Typst's syntax
with its own copy of `typst-syntax`. All the Typst crates share one version,
and `./manage.sh check` fails when they do not. It checks that `Cargo.lock`
holds a single version of them, that both manifests ask for that minor
version, and that the documents naming it agree (the badges of `README.md`
and `crates/world/README.md`, and the rest of the World's README). A second
`typst-syntax` pulled by typstyle is only a warning.

**Knowing about a release.** The monthly Dependabot pull request of the
`typst` group brings the new versions, typstyle's included. To hear about
one sooner, watch the releases of
[typst/typst](https://github.com/typst/typst/releases).
`./manage.sh info` shows the Typst version in use and the latest one on
crates.io.

**A patch release (0.15.x)** changes nothing in the code. Merge the
Dependabot pull request once the Flatpak sources and the notices follow (see
above), or update by hand:

```bash
cargo update typst typst-ide typst-kit typst-layout typst-pdf typst-render typst-svg typst-utils typstyle-core
./manage.sh flatpak-sources
./manage.sh notices
./manage.sh check
./manage.sh test
```

**A minor release (0.16)** may break the API and the syntax. On a
`dev-typst-0.16` branch:

1. Read the [Typst changelog](https://typst.app/docs/changelog/): breaking
   changes, new syntax, and the Rust version it needs.
2. Ask for the new version in `crates/core/Cargo.toml` and
   `crates/world/Cargo.toml` (`typst = "0.16"` and so on), then
   `cargo update` the Typst crates. Move `typstyle-core` too if it has a
   release on the new `typst-syntax`. Until then, `check` warns, and
   formatting may refuse the new syntax as a syntax error.
3. Fix the build, then `./manage.sh test`. The core and World tests compile
   real documents, so they show what changed in layout, completion and
   packages.
4. If Typst needs a newer Rust:
   - the World's minimum: `rust-version` in `crates/world/Cargo.toml`, its
     README, and the `world-msrv` job of `ci.yml` (a `dtolnay/rust-toolchain`
     branch pinned by commit),
   - the build toolchain: the other `dtolnay/rust-toolchain` pins of `ci.yml`
     and `release.yml`, `RUST_VERSION` in
     `dev/scripts/build/Containerfile.ubuntu2204`, and
     `dev/demo/Dockerfile`,
   - the Flatpak: the `rust-stable` extension follows the runtime, a newer
     `runtime-version` may be needed.
5. Update the documents `check` names (the badges, the World's README), then
   `./manage.sh flatpak-sources`, `./manage.sh notices` and
   `./manage.sh check`.
6. Try the app by hand on a real project: preview, clicks and cursor jump,
   completion, hover, go to definition, formatting, PDF export (PDF/A
   included), a package download. Check that the code the app writes still
   compiles: the table, grid, rectangle and figure dialogs, the formatting
   shortcuts, and the examples of the tutorial (`frontend/src/tutorial/`).
   New syntax may also need the highlighting of `frontend/src/js/typst-syntax.js`.
7. In `CHANGELOG.md`, a highlight for the new Typst version with what users
   will notice, and a link to its changelog.
8. Bump the World's version in `crates/world/Cargo.toml` (`0.1.0` to
   `0.2.0`, one version of the crate per Typst version), then publish it to
   [typst-ide-world](https://github.com/gnoooo/typst-ide-world): copy
   `crates/world/` over that checkout (without `target/` and `Cargo.lock`),
   run `cargo test` there (it resolves its dependencies on its own, without
   the app's lockfile), commit and tag `v0.2.0`.

Merge into `dev` once the CI is green. A Typst update can ship in the next
release like any other change, no need to wait for a patch release of Typst.

## Cutting a release

1. Write the release notes in [`CHANGELOG.md`](../CHANGELOG.md) (a `## vX.Y.Z`
   section on top) and add a `<release>` entry at the top of
   `packaging/flatpak/io.github.gnoooo.typst-ide.metainfo.xml` with the user
   facing summary.
2. `./manage.sh bump X.Y.Z` (or `major`, `minor`, `patch`): Cargo, Tauri, npm,
   PKGBUILD and the metainfo entry (version and date). It refuses to run while
   the first metainfo entry is still the previous release, so its notes are
   never overwritten. If `Cargo.lock` or
   `frontend/package-lock.json` changed since the last release, run
   `./manage.sh flatpak-sources` too.
3. `./manage.sh check`, then commit (`chore(release): bump version to X.Y.Z`).
4. Tag and push: `git tag -a vX.Y.Z -m vX.Y.Z`, push the branch, then the tag.
   The pre-push hook checks the tag against the version files, and the tag
   starts the release and Flatpak workflows.
5. Once the tag exists: `./manage.sh aur-bump vX.Y.Z` writes the checksum of
   the GitHub source archive in `packaging/aur/PKGBUILD`, and
   `./manage.sh flatpak-bump vX.Y.Z` pins the Flatpak manifest. Commit and
   push.
6. Update Flathub: open a pull request on
   [`flathub/io.github.gnoooo.typst-ide`](https://github.com/flathub/io.github.gnoooo.typst-ide),
   or review the one opened by `x-checker-data`.

## Conventions

- Commits follow [Conventional Commits](https://www.conventionalcommits.org)
  (`feat(scope):`, `fix(scope):`, `chore(release):`...). Work happens on
  `dev-<topic>` branches merged into `main`.
- User-visible strings go through `t()` with keys in both
  `frontend/src/i18n/en.json` and `fr.json`. Backend messages use the same
  keys through `crates/app/src/i18n.rs`.
- New features come with tests, and a bug fix with a test that fails before
  the fix when it can.
