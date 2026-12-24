# Usage

<p align="center">
  <a href="../README.md">README</a> · <a href="INSTALL.md">Install</a> · <strong>Usage</strong> · <a href="CONFIGURATION.md">Configuration</a>
</p>
<p align="center">
  <a href="ARCHITECTURE.md">Architecture</a> · <a href="TROUBLESHOOTING.md">Troubleshooting</a> · <a href="DEVELOPMENT.md">Development</a> · <a href="../CHANGELOG.md">Changelog</a>
</p>

## A first session

![First open](images/walkthrought1.gif)

The editor is on the left, the preview on the right. Start typing and the
preview updates as you type.

![Typing](images/walkthrought2.gif)

Two buttons blink at the top left until a project is open:

- **Blue (new project)**: asks for a name and a folder, and creates the
  project there. What you have typed so far is saved into it.
- **Orange (open a project)**: opens the project history, where you pick a
  recent project or add an existing folder.

Once a project is open the buttons stop blinking. Typing is then saved
automatically, a moment (800 ms) after you stop. The **Help > Open tutorial**
menu shows an interactive tour of the interface.

## Projects

A project is a folder with a main `.typ` file (`main.typ` for new projects).
Everything else in it (chapters, images, `.bib` files, fonts) is reachable
from the document with normal Typst paths, so the same folder compiles with
the Typst CLI or on Typst.app.

- **Project history** (orange button): search, open, rename or remove recent
  projects. A project whose folder moved can be relocated.
- **From the file manager**: a double-click on a `.typ` file (or **Open
  with > Typst IDE**) opens its folder as the project, with that file as the
  main file. The same works from a terminal, with a file or a folder:
  `typst-ide report.typ`, `typst-ide ~/thesis`. In the Flatpak, the file
  manager shares only the file itself with the app, so images and chapters
  next to it cannot be read: open the folder with **Open a project** for
  those.
- **Project files** (folder button, or **Edit > Manage project files**): browse
  the folder, create, rename, move, import and delete files. Moving or
  renaming a file updates the open editors.
- **Fonts**: `.ttf`, `.otf`, `.ttc` and `.otc` files anywhere in the
  project (a `fonts/` folder, for example) can be used by the document
  without installing them. They take precedence over a system font of the
  same family. Hidden folders, `target` and `node_modules` are not searched.
  The Typst CLI needs `--font-path fonts` for the same result.
- **External changes**: when a file shown in the editor is modified by another
  program, two buttons appear in the toolbar to reload it or to keep your
  version and overwrite it.

## Multi-file projects

Large documents are often split with `#include`:

```typst
// main.typ
#include "chapters/intro.typ"
#include "chapters/method.typ"
```

The file button in the toolbar (it shows the name of the file in the editor)
opens the list of the project's `.typ` files. `Ctrl+P` opens it from anywhere,
and it is also in Monaco's command palette (`F1`). Type a few letters to
filter, pick with the arrows and `Enter`.

| Mark | Meaning |
|---|---|
| ✓ | the file shown in the editor |
| `main` | the main file, the one compiled and exported |
| 👁 | the file the preview shows |
| ● | changes not saved yet |
| red icon | the last compile reported an error in this file |

The preview keeps compiling the main file whatever the editor shows, with the
unsaved content of the file being edited, so a chapter is always seen in its
real context. Each file keeps its own undo history, cursor and scroll position.
Errors are underlined in the file they are in, and a click in the preview
opens the file it came from.

**Preview the open file alone**: the checkbox at the bottom of the list makes
the preview compile the file in the editor as a document of its own. This is
handy for a chapter that is slow to reach in the full document. That file does
not see what `main.typ` defines (`#set` and `#show` rules, variables, imports),
so it may look different or report errors. The choice is remembered per
project. The PDF export always compiles the main file.

## Preview

- **Follows the cursor**: the part you are editing, or move the cursor to,
  stays around the middle of the preview.
- **Click to jump**: a click on the preview moves the cursor to the matching
  source, opening the right file in a multi-file project.
- **Only what is on screen is rendered**, so long documents stay fluid.
- **Zoom**: the `-`, `+` and percentage field in the toolbar zoom the preview.
- **Separate window**: **View > Preview in a separate window** (or the
  toolbar button) moves the preview to its own window, handy on a second
  screen.
- **Auto-compile**: on by default (**View > Auto-compile**). Off, compile with
  `Ctrl+R`.

## Console and errors

Errors and warnings are underlined in the editor and listed in the compilation
console (`Ctrl+E`). Each message names its line, and its file when it is not
the main file. **View > Show console on error** opens it automatically, and
**View > Ignore errors** lists terms for errors that should not open it.
Warnings (an unknown font family, for example) do not stop the preview and
never open the console, and the same list is written there only once.
A failed export names the file, line and column of each error, with Typst's
hints on how to fix it.

## Exporting a PDF

`Ctrl+S` (or the save button, or **File > Export PDF**) exports the main file
to PDF. The first export asks for a destination, the next ones reuse it.
**File > Export PDF as...** (`Ctrl+Shift+S`) picks another one.

**File > PDF export options…** changes what the PDF export produces:

- **Archive standard**: PDF/A keeps a document readable in the long term, and
  some submission portals ask for it. PDF/A-2b is the usual choice. The
  letter says what is kept: `b` the appearance, `u` text that can also be
  copied, `a` an accessible document as well. PDF/A-3 also accepts attached
  files.
- **PDF/UA-1**: a PDF that screen readers can follow. It needs a title
  (`#set document(title: [...])`) and an alternative text for each image.
- **Pages**: only these pages, such as `1-3, 5, 8-` (`8-` runs to the last
  page, `-3` covers the first three). Empty for every page. An accessible PDF
  (PDF/UA-1 or a PDF/A level ending in `a`) needs every page.

**Export** saves the options and exports at once, **Save** only saves them.
The standards are remembered for the project. The pages last until the app
closes, so a forgotten range cannot cut a later export, and the message of
each export lists the options it used. When the document does not meet a
standard, the export fails and the console lists each problem with its file,
line and a hint. The Typst CLI gives the same result with `--pdf-standard
a-2b` and `--pages 1-3`.

**File > Export pages as SVG...** and **Export pages as PNG...** write one
image per page (PNG at 300 dpi). A one-page document keeps the chosen name.
Otherwise the pages of `report.png` are numbered `report-1.png`,
`report-2.png` and so on, with leading zeros past nine pages (`report-01.png`
to `report-12.png`) so they sort in page order. The app asks before it
replaces existing page files, or leaves the extra pages of a longer previous
export next to the new ones.

## Writing helpers

- **Autocompletion**: Typst suggests functions, their parameters, fields,
  symbols, fonts, project files, packages and the labels of the document, with
  their documentation. It opens after `#`, `.`, `@` or `(`, and `Ctrl+Space`
  asks for it anywhere. Hovering a name shows its documentation or its value.
  In a path, only the files the function reads are listed: the images in
  `image("`, the `.typ` files in `#include "`, the `.bib` files in
  `bibliography("`. After `#import "@`, every Typst Universe package is
  listed, and every version after the `:`. The packages already on the
  computer are listed too, `@local` ones included, so this works offline. The
  list of Universe packages is the one of the package browser below, and the
  first import completed downloads it when it is more than a day old.
- **Go to definition**: `F12`, `Ctrl+click` or right-click > **Go to
  Definition** on a name jumps to where it is defined, in the file or in the
  project file it is imported from. On a `@label` reference, it jumps to the
  labelled heading or figure (once the document has compiled), and on the
  path of an `#include` or `#import`, it opens that file. The functions of
  Typst and of packages have no project file to open: hover them for their
  documentation. `Alt+F12` shows the definition in a read-only peek view.
- **Format document**: `Shift+Alt+F` (or **Edit > Format document**, or
  right-click > **Format Document**) formats the file with
  [typstyle](https://github.com/typstyle-rs/typstyle), the formatter of the
  Typst community. The code is spaced and indented, long calls are cut over
  several lines at 80 columns, and import lists are sorted. The text itself
  is left as written. The indentation is the one of the editor: 2 spaces, or
  the one a file already uses (4 spaces, for example). A file with syntax
  errors is not formatted, fix them first. After a `// @typstyle off`
  comment, the next element is left as it is. `Ctrl+Z` undoes the whole
  formatting.
- **Document outline**: `Ctrl+Shift+H` (or **Edit > Document outline**) lists
  the headings of the file. Type to filter, `Enter` to jump.
- **Search in project**: `Ctrl+Shift+F` (or **Edit > Search in project**)
  finds a text in the text files of the project (`.typ`, `.bib`, `.yml`,
  `.yaml`, `.md`, `.txt`, `.csv`, `.json`, `.toml`, `.xml`, `.tex`, up to
  4 MB, hidden folders excluded) and opens the chosen match.
  The **⇄** button shows a replacement field. Each match and each file then
  get their own replace button, and **Replace all** changes every file found
  after asking. In the files open in the editor, `Ctrl+Z` undoes it. The
  other files are written directly.
- **Typst Universe packages**: **Edit > Typst Universe packages…** searches
  the official package list by name, keyword or description. **Insert
  import** writes `#import "@preview/name:version": *` at the cursor, for the
  version chosen in the list. Opening the browser reuses the copy of the list
  downloaded less than a day ago, otherwise it downloads it again. **↻**
  downloads it now. Offline, the last copy is used. The first compile that
  imports a package downloads it, with its progress shown at the bottom
  right. It is then kept in the Typst package cache, shared with the CLI.
- **Spell checking**: unknown words of the text are underlined. Code, math,
  raw text, labels, references, links and comments are not checked. On an
  underlined word, `Ctrl+.` or right-click > **Spelling suggestions** lists
  the corrections and **Add to dictionary** (your words are kept for every
  language). **View > Spell checking** turns it on or off, and **View >
  Spelling language** switches between automatic, French and English. In
  automatic mode (the default), each file is checked in the language it sets
  with `#set text(lang: "fr")`, else in the language most of its words belong
  to, else in the language of the interface.
- **Word count**: the line under the editor shows the words and characters of
  the file, or of the selection. Markup, code, math and comments do not count.
- **Bold, italic, underline**: `Ctrl+B`, `Ctrl+I`, `Ctrl+U`, or the toolbar
  buttons. They wrap the selection.
- **Structures** (`#` button): builders for a table, a grid, a rectangle and
  an image with caption, with dimensions, alignment, borders and fill.
- **Bibliography** (**Edit > Manage bibliographies**): edit the entries of the
  project's `.bib` files in a form, without writing BibLaTeX by hand.
- **Templates** (**Edit > Manage templates**): save reusable templates (`lib.typ`, an example, images) and
  copy them into a project.
- **Images**: paste an image from the clipboard to add it to the project and
  insert it at the cursor.

## Notepad

The notepad (toolbar button, or **Edit > Open notepad**) keeps snippets you
reuse: an `@import` line, a function, a document skeleton. Notes have two
scopes:

- **Global**: available in every project.
- **Project**: only in the current project.

Notes can be searched, previewed, edited and deleted.

## Markers

Typst IDE recognizes special comments, called markers, such as
`// TODO: fix this` or `/* FIXME: ... */`. Five come by default (TODO, NOTE,
COMMENT, FIXME, WARNING), and each has a keyword, a label and a color you can
change in **Edit > Manage markers**.

Marker lines are highlighted in the editor, with a dot in the gutter and a
stripe in the scrollbar. The **marker book** (`Ctrl+Alt+M`, or the toolbar
button) lists the markers of the document: search, filter, and click to jump
to the line. `Ctrl+Shift+M` inserts a marker at the cursor. Only real comments
count, so a `//` inside a string or a URL never creates a marker.

## Updates

**Help > Check for updates** asks GitHub whether a newer Typst IDE is
published. When there is one, **Help > Get Typst IDE x.y.z** opens its release
page. The app never downloads or installs anything itself.

**Help > Check at startup** runs the same check when the app starts, at most
once a day. It is on by default for the AppImage and Windows builds only. The
Flatpak, AUR, deb and rpm packages are updated by their package manager.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `Ctrl+P` | open a project file |
| `Ctrl+S` | export the PDF |
| `Ctrl+Shift+S` | export the PDF, always asking where |
| `Ctrl+R` | compile now |
| `Ctrl+Space` | autocompletion |
| `F12`, `Ctrl+click` | go to definition |
| `Shift+Alt+F` | format the document |
| `Ctrl+Shift+F` | search and replace in the project files |
| `Ctrl+Shift+H` | document outline |
| `Ctrl+.` | spelling suggestions on an underlined word |
| `Ctrl+E` | show or hide the console |
| `Ctrl+B`, `Ctrl+I`, `Ctrl+U` | bold, italic, underline |
| `Ctrl+/` | comment the line |
| `Ctrl+Shift+M` | add a marker at the cursor |
| `Ctrl+Alt+M` | open the marker book |
| `Ctrl+Shift+N` | new project |
| `Ctrl+Shift+O` | open a project |
| `Ctrl+Shift+=`, `Ctrl+Shift+-`, `Ctrl+Shift+0` | zoom the whole interface in, out, reset |
| `Ctrl+Alt+=`, `Ctrl+Alt+-`, `Ctrl+Alt+0` | zoom the editor in, out, reset |
| `F1` | Monaco command palette |

Monaco's own shortcuts work as in VS Code: `Ctrl+Z` and `Ctrl+Y` (undo, redo),
`Ctrl+F` and `Ctrl+H` (search, replace), `Ctrl+G` (go to line), multi-cursor
with `Alt+click`, and so on.
