# Configuration

<p align="center">
  <a href="../README.md">README</a> · <a href="INSTALL.md">Install</a> · <a href="USAGE.md">Usage</a> · <strong>Configuration</strong>
</p>
<p align="center">
  <a href="ARCHITECTURE.md">Architecture</a> · <a href="TROUBLESHOOTING.md">Troubleshooting</a> · <a href="DEVELOPMENT.md">Development</a> · <a href="../CHANGELOG.md">Changelog</a>
</p>

Typst IDE has few settings on purpose (see the
[guidelines](../README.md#guidelines-of-the-project)). Everything is changed
from the menus and saved immediately, there is no settings file to edit by
hand except themes.

## Preferences

| Setting | Where | Notes |
|---|---|---|
| Language | **Help > Language** | English or French. Native dialogs and backend errors follow it too. |
| Editor font | **Help > Change editor font** | family and size of the editor text |
| Theme | **Help > Change theme** | light or dark variant of the chosen theme, see [Themes](#themes) |
| Interface zoom | **View > Zoom in / Zoom out / Reset** | the whole window, `Ctrl+Shift+=` and `Ctrl+Shift+-` |
| Editor zoom | **View > Zoom in editor / ...** | the editor only, `Ctrl+Alt+=` and `Ctrl+Alt+-` |
| Auto-compile | **View > Auto-compile** | off, compile with `Ctrl+R` |
| Console on error | **View > Show console on error** | open the console when a compile fails |
| Ignored errors | **View > Ignore errors** | terms for errors that never open the console |
| Spell checking | **View > Spell checking**, **View > Spelling language** | on by default, automatic (language of each file), French or English, see [Usage](USAGE.md#writing-helpers) |
| Check for updates at startup | **Help > Check at startup** | at most once a day, on by default for the AppImage and Windows builds only, see [Usage](USAGE.md#updates) |
| Markers | **Edit > Manage markers** | keywords, labels and colors, see [Usage](USAGE.md#markers) |
| Preview of the open file | file list (`Ctrl+P`) | per project, see [Usage](USAGE.md#multi-file-projects) |

## Themes

Themes are JSON files in the `themes/` folder of the configuration directory
(see [Where files are stored](#where-files-are-stored)). The app ships
`default.json` with a light and a dark palette, plus these themes based on
their upstream palettes:

| Theme | Variants | Palette source |
|---|---|---|
| Catppuccin | Latte (light), Mocha (dark) | [catppuccin](https://github.com/catppuccin/catppuccin) |
| Dracula | dark | [dracula](https://github.com/dracula/dracula-theme) |
| Gruvbox | light, dark | [gruvbox](https://github.com/morhetz/gruvbox) |
| Kanagawa | Lotus (light), Wave (dark) | [kanagawa.nvim](https://github.com/rebelot/kanagawa.nvim) |
| Nord | dark | [nord](https://github.com/nordtheme/nord) |
| Solarized | light, dark | [solarized](https://github.com/altercation/solarized) |
| Tokyo Night | dark | [tokyonight.nvim](https://github.com/folke/tokyonight.nvim) |

Bundled themes are copied to the folder when missing. Existing files are never
overwritten, so they can be customized like any other theme.

**Help > Change theme** lists the themes, and **Help > Open themes folder**
opens the folder in your file manager. Changes to the active theme are applied
automatically. The picker's **Reload** button refreshes the list when theme
files are added or removed.

```json
{
  "$schema": "https://raw.githubusercontent.com/gnoooo/typst-ide/main/schemas/theme.schema.json",
  "format": "typst-ide-color-scheme",
  "formatVersion": 1,
  "name": "My theme",
  "light": { "--bg": "#fdfdfd", "--text": "#202020" },
  "dark": { "--bg": "#1b1b1b", "--text": "#eeeeee" }
}
```

- A theme may define only `light`, only `dark`, or both. A missing variant is
  disabled in the picker.
- Only **color values** for variables that exist in the built-in theme are
  used. Anything else, `url(...)` included, is ignored.
- The [JSON Schema](../schemas/theme.schema.json) gives completion and
  validation in JSON editors when the `$schema` key is present.

## Moving your configuration

**Help > Export configuration** writes the chosen sections to one JSON file,
and **Help > Import configuration** reads it on another machine. Both open a
picker where each section can be included or left out:

| Section | Contents |
|---|---|
| Settings | language, theme, editor font, zoom, auto-compile, console options, spell checking and its language, check for updates at startup |
| Markers | the marker keywords, labels and colours |
| Notes | global and project notes |
| History | the project list |
| Templates | local templates |

The personal spelling dictionary is not part of the export: copy
`spell-words.txt` (see below) to keep it.

An import only writes the settings this version knows, so a file exported by
a newer version cannot corrupt anything. A theme is only written if no theme
file with that name exists yet.

## Where files are stored

Your projects stay where you created them. The app keeps its own data in two
directories named after its identifier, `io.github.gnoooo.typst-ide`:

| Data | Linux | Flatpak | Windows |
|---|---|---|---|
| Themes, templates | `~/.config/io.github.gnoooo.typst-ide/` | `~/.var/app/io.github.gnoooo.typst-ide/config/io.github.gnoooo.typst-ide/` | `%APPDATA%\io.github.gnoooo.typst-ide\` |
| Notes (`notes.db`), history (`history.db`) | `~/.local/share/io.github.gnoooo.typst-ide/` | `~/.var/app/io.github.gnoooo.typst-ide/data/io.github.gnoooo.typst-ide/` | `%APPDATA%\io.github.gnoooo.typst-ide\` |
| Personal spelling dictionary (`spell-words.txt`) | `~/.local/share/io.github.gnoooo.typst-ide/` | `~/.var/app/io.github.gnoooo.typst-ide/data/io.github.gnoooo.typst-ide/` | `%APPDATA%\io.github.gnoooo.typst-ide\` |
| Typst Universe package list (`package-index.json`, refreshed after a day) | `~/.cache/io.github.gnoooo.typst-ide/` | `~/.var/app/io.github.gnoooo.typst-ide/cache/io.github.gnoooo.typst-ide/` | `%LOCALAPPDATA%\io.github.gnoooo.typst-ide\` |
| Interface settings | the webview storage, under the data directories above | same | same |
| Typst packages | Typst's own package cache (`~/.cache/typst/packages/`), shared with the Typst CLI | inside the sandbox | `%LOCALAPPDATA%\typst\packages\` |

Local packages (`@local/...`) are read from Typst's data directory
(`~/.local/share/typst/packages/` on Linux), like the Typst CLI does.

Older versions used the identifier `com.typst.ide`. Their data is copied once
to the new directories on first launch, and the old directories are kept as a
backup.
