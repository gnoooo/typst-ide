/**
 * Application entry point
 *  wires all modules together
 */

import { addTranslatedAction } from "./editor-actions.js";
import "../style.css";

import * as monaco from 'monaco-editor';
window.monaco = monaco;

import { createEditor, setEditorTheme, editorZoomIn, editorZoomOut, editorZoomReset, getCurrentFontFamily, setEditorFontFamily, getEditor, insertImageAtCursor } from "./editor.js";
import { initPreview, zoomPreviewIn, zoomPreviewOut, setPreviewZoom, getPreviewZoom, forceCompile } from "./preview.js";
import { initWebviewZoom, webviewZoomIn, webviewZoomOut, webviewZoomReset } from "./webview-zoom.js";
import {
  initToolbar,
  initTheme,
  writeToConsole,
  showConsole,
  markConsoleErrorUnread,
  clearConsoleErrorUnread,
  closeDropdowns,
} from "./toolbar.js";
import { initExternalPreview as initExternalPreviewMode, setExternalPreview as setExternalPreviewMode, toggleExternalPreview } from "./external-preview.js";
import { registerShortcuts } from "./shortcuts.js";
import { unsavedBtnUpdate, openProjectBtnUpdate, createNewProject, openProject, openLaunchProject, scheduleAutosave, notifySaveIndicator, getCurrentProject, readDraft } from "./project.js";
import { openModal, showPrompt } from "./modal.js";
import { showToast } from "./toast.js";
import { initWordCount } from "./word-count.js";
import { registerOutline, openOutline, addOutlineAction } from "./outline.js";
import { registerTypstAssist } from "./typst-assist.js";
import { openProjectSearch } from "./project-search.js";
import { openPackageBrowser } from "./package-browser.js";
import { initUpdateCheck } from "./update-check.js";
import { initPackageDownloads } from "./package-download.js";
import { loadPdfExportChoice, pdfExportArgument, describePdfExport, openPdfExportOptions } from "./pdf-export-options.js";
import { initSpellcheck, isSpellcheckEnabled, setSpellcheckEnabled, getSpellLang, getEffectiveSpellLang, setSpellLang, onSpellSettingsChange, LANG_CHOICES as SPELL_LANGS } from "./spellcheck.js";
import { openNotepad } from "./notepad.js";
import { initComments, openCommentBook, insertComment, openKeytagManager } from "./comments/index.js";
import { openHistory } from "./history.js";
import { openBibliography } from './bibliography/bibliography.js';
import { updateBtn, populateStructureDropdown } from "./structures.js";
import { initFileSync } from "./file-sync.js";
import { exportConfig, importConfig } from "./config.js";
import { getThemeMode, initColorScheme, openThemesFolder, watchActiveTheme } from "./color-scheme.js";
import { openThemePicker } from "./theme-picker.js";
import { readImage } from "@tauri-apps/plugin-clipboard-manager";
import {
  initWorkspace,
  resetWorkspace,
  revealSourcePosition,
  fileUri,
  pathOfUri,
  getActivePath,
  getPreviewPath,
  getCompileSources,
  getExportSources,
  getPreviewLength,
  setDiagnostics,
  onActiveFileChange,
  applyDiskContent,
  getOpenPaths,
  onPreviewTargetChange,
} from "./workspace.js";
import { initFileSwitcher, openSwitcher } from "./file-switcher.js";
import { t, initI18n, setLang, onLangChange } from '../i18n/index.js'

async function main() {
  await initI18n()

  document.querySelectorAll('.submenu .menu-trigger').forEach(btn => {
    btn.addEventListener('click', (e) => e.stopPropagation())
  })

  document.querySelectorAll('[data-lang]').forEach(btn => {
    btn.addEventListener('click', () => { setLang(btn.dataset.lang); populateStructureDropdown(); })
  })

  // ## Bootstrap UI #############################################
  initToolbar();
  await initWebviewZoom();

  // ## Monaco editor #############################################
  const container = document.getElementById("typst-editor");
  const editor = await createEditor(container);
  // Restore the persistent scratch draft (readDraft returns null when none exists): the editor is always project-less at startup
  const draft = await readDraft();
  if (draft) editor.setValue(draft);
  window.__typstEditor = editor;
  // Project files open in the editor (main file + included chapters…).
  initWorkspace(editor);
  const { invoke } = window.__TAURI__.core;

  // Image paste support: detect data:image/...;base64,... or binary clipboard images,
  // then store file in project images/
  //
  // Guard against re-entrant execution: onImagePaste is async, so if it were
  // registered on multiple nested nodes (all capture), all handlers would start
  // before any of them calls event.preventDefault(), causing double/triple paste
  // and multiple editor.focus() calls that corrupt Monaco's GTK selection state
  // A single synchronous flag is the reliable fix
  let _pasteInFlight = false;
  const onImagePaste = async (event) => {
    if (_pasteInFlight) return;
    _pasteInFlight = true;
    try {

      // Decide before any await: once this handler yields, the browser
      // default paste (Monaco inserting the text) has already fired and
      // a later preventDefault() cannot undo it -> duplicated content.
      if (hasSyncImageHint(event)) event.preventDefault();

      console.debug("[paste-image] paste event captured");

      let payload = await extractImagePayload(event);
      if (!payload) {
        console.debug("[paste-image] no web payload, trying native clipboard fallback");
        payload = await readNativeImagePayload();
      }
      if (!payload) {
        console.debug("[paste-image] no image payload found in clipboard");
        // No image, let Monaco handle text paste natively
        // Monaco uses navigator.clipboard.readText() internally, which is patched in editor.js to fall back to Tauri on AppImage/WebKitGTK
        return;
      }

      // console.debug(`[paste-image] image payload detected (${payload.source})`);

      const project = getCurrentProject();
      if (!project?.path) {
        event.preventDefault();
        writeToConsole("error", t('toast.image_paste_no_project'));
        showConsole();
        return;
      }

      try {
        if (payload.preventDefault) event.preventDefault();
        const relativePath = await invoke("save_data_image", {
          projectPath: project.path,
          dataUrl: payload.dataUrl,
        });

        insertImageAtCursor(relativePath);
        writeToConsole("info", t('toast.image_saved', { path: relativePath }));
        // console.info(`[paste-image] saved to ${project.path}/${relativePath}`);
      } catch (error) {
        // console.error("[paste-image] save_data_image failed", error);
        writeToConsole("error", t('toast.image_paste_error', { error: String(error) }));
        showConsole();
      } finally {
        _pasteInFlight = false;
      }

    } finally {
      _pasteInFlight = false;
    }
  };

  // Single capture-phase listener on the document
  document.addEventListener(
    "paste",
    (event) => {
      if (editor.hasTextFocus()) {
        onImagePaste(event).catch((e) => console.warn('[paste] image paste failed', e));
      }
    },
    true,
  );

  initTheme((theme) => setEditorTheme(theme));
  await initColorScheme({ createDefault: true });
  watchActiveTheme();
  setEditorTheme(getThemeMode());
  window.__TAURI__.event.listen("theme:changed", (event) => {
    const { theme } = event.payload ?? {};
    if (theme) setEditorTheme(theme);
  });

  // ## Comment feature (keytags) #####################################
  initComments(editor);

  // ## External file change detection ################################
  initFileSync();

  // Update status-bar zoom on load
  updateZoomPreview();

  // ## Preview ####################################################
  const preview = document.getElementById("preview");
  const frame = document.getElementById("preview-frame");

  initPreview({
    // The main file is compiled, with the unsaved content of the file shown
    // in the editor when it is another one; or that file on its own when the
    // switcher's "preview the open file" option is on (see workspace.js).
    getSources: () => getCompileSources(),
    getSourceLength: () => getPreviewLength(),
    onChange: (cb) => editor.onDidChangeModelContent(cb),
    getCursor: () => editor.getPosition(),
    getCursorPath: () => getActivePath(),
    onCursorChange: (cb) => editor.onDidChangeCursorPosition(cb),
    preview,
    frame,
    formatDiagnostic,
    onDiagnostics: (diagnostics) => setDiagnostics(diagnostics),
    autoFit: true,
    onZoomChange: updateZoomPreview,
    onSuccess: (warnings) => {
      writeToConsole("success", t('toast.compile_success'));
      writeWarnings(warnings);
      clearConsoleErrorUnread();
    },
    onError: (diagnostics, msg) => {
      writeToConsole("error", msg);
      const autoShow = document.getElementById("show-console-on-error")?.checked ?? false;
      const ignored  = isConsoleIgnoredError(diagnostics, msg);
      if (autoShow && !ignored) showConsole();
      else markConsoleErrorUnread();
    },
    onClickRegion: (region) => revealSourcePosition(region),
  });

  // Another file in the editor: recompile, the preview follows its cursor
  // (and a freshly opened project gets its first preview).
  onActiveFileChange(() => forceCompile());
  onPreviewTargetChange(() => forceCompile());
  initFileSwitcher();

  // ## External preview window toggle ##############################
  // Main-window side of the "preview in a separate window" mode: menu
  // checkbox + toolbar button, both mapped onto the same state.
  initExternalPreviewMode(
    () => {
      // Refresh the render target that just became active (new or reloaded
      // external window, or the embedded preview after closing it): it
      // compares the new layout with what it shows and fetches what it lacks.
      forceCompile();
    },
    {
      // Same actions as the main toolbar buttons, triggered from the preview
      // window's duplicated toolbar.
      onCompile: () => forceCompile(),
      onSavePdf: () => savePdf(editor),
    },
  );
  const externalPreviewToggle = document.getElementById("external-preview-toggle");
  externalPreviewToggle?.addEventListener("change", () => {
    setExternalPreviewMode(externalPreviewToggle.checked);
  });
  bindMenuAction("external-preview-btn", () => {
    toggleExternalPreview();
    closeDropdowns();
  });

  // ## Autosave ###################################################
  // Only mark as unsaved on keystroke, defer getValue() until the debounce fires
  // to avoid blocking the input pipeline with a full-buffer serialization
  // The file is captured now (with its model): a debounce that fires after
  // switching files still writes the content to the file it was typed in.
  editor.onDidChangeModelContent(() => {
    notifySaveIndicator(true);
    const model = editor.getModel();
    scheduleAutosave(() => model.getValue(), getActivePath());
  });

  initWordCount(editor);
  initPackageDownloads();

  // ## Spell checking (View menu) ###################################
  initSpellcheck(editor);
  const spellToggle = document.getElementById("spellcheck-toggle");
  const spellLangLabel = document.getElementById("spellcheck-lang-label");
  const showSpellSettings = () => {
    if (spellToggle) spellToggle.checked = isSpellcheckEnabled();
    if (spellLangLabel) {
      const choice = getSpellLang();
      const lang = choice === "auto"
        ? t("spell.lang_auto", { lang: t(`spell.lang_${getEffectiveSpellLang()}`) })
        : t(`spell.lang_${choice}`);
      spellLangLabel.textContent = t("menu.spellcheck_lang", { lang });
    }
  };
  showSpellSettings();
  onSpellSettingsChange(showSpellSettings);
  onLangChange(showSpellSettings);
  spellToggle?.addEventListener("change", () => setSpellcheckEnabled(spellToggle.checked));
  document.getElementById("spellcheck-lang-btn")?.addEventListener("click", () => {
    const next = SPELL_LANGS[(SPELL_LANGS.indexOf(getSpellLang()) + 1) % SPELL_LANGS.length];
    setSpellLang(next);
  });
  registerOutline();
  addOutlineAction(editor, 'menu.outline');
  registerTypstAssist({
    editor,
    getSources: getCompileSources,
    getModel: () => editor.getModel(),
    uriOf: fileUri,
    // A definition in another project file (go to definition).
    openAt: async (uri, { lineNumber, column }) => {
      const path = pathOfUri(uri);
      if (!path) return false;
      await revealSourcePosition({ path, line: lineNumber, column });
      return true;
    },
    onFormatError: (message) => showToast('warning', message),
  });

  // ## Image export ###############################################
  // One file per page; the destination is picked in a native dialog by the
  // backend. The export compiles what the PDF export compiles.
  async function exportImages(format) {
    try {
      const result = await invoke("export_images", { ...getExportSources(), format });
      if (!result) return; // dialog cancelled
      const key = result.count === 1 ? "export.image_done" : "export.images_done";
      showToast("success", t(key, { count: result.count, first: result.first }));
    } catch (e) {
      showToast("error", t("export.images_failed", { error: String(e) }));
    }
  }

  // ## Project search ###############################################
  // Opens with the selection and selects the chosen match once its file is
  // shown. A replace updates the open files and recompiles.
  function searchInProject() {
    const model = editor.getModel();
    const selection = editor.getSelection();
    const initial = model && selection && !selection.isEmpty()
      ? model.getValueInRange(selection)
      : '';
    openProjectSearch({
      initial,
      onReveal: async ({ path, line, column, length }) => {
        await revealSourcePosition({ path, line, column });
        editor.setSelection({
          startLineNumber: line, startColumn: column,
          endLineNumber: line, endColumn: column + length,
        });
      },
      getOpenPaths,
      onReplaced: (files) => {
        for (const { path, content } of files) applyDiskContent(path, content);
        forceCompile();
      },
    });
  }
  addTranslatedAction(editor, {
    id: "typst-search-project",
    labelKey: 'menu.search_project',
    keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyF],
    run: () => searchInProject(),
  });
  // ## Typst Universe packages #######################################
  // The import line goes at the cursor, on its own line when the cursor is
  // at the start of one.
  function browsePackages() {
    openPackageBrowser({
      onInsert: (text, name) => {
        const position = editor.getPosition();
        if (!position) return;
        const atLineStart = position.column === 1;
        editor.executeEdits("package-browser", [{
          range: new monaco.Range(position.lineNumber, position.column, position.lineNumber, position.column),
          text: atLineStart ? `${text}\n` : text,
          forceMoveMarkers: true,
        }]);
        editor.focus();
        showToast("success", t("packages.inserted", { name }));
      },
    });
  }
  addTranslatedAction(editor, {
    id: "typst-packages",
    labelKey: 'menu.packages',
    run: () => browsePackages(),
  });
  notifySaveIndicator(false);

  // ## New version check (Help menu) ################################
  // Not awaited: a slow network must not hold the startup.
  initUpdateCheck().catch((e) => console.warn('[update] check failed', e));

  // ## Shortcuts ##################################################
  registerShortcuts({
    editor,
    onCompile: forceCompile,
    onEditorZoomIn: () => editorZoomIn(),
    onEditorZoomOut: () => editorZoomOut(),
    onEditorZoomReset: () => editorZoomReset(),
    onNewProject: () => createNewProject(resetWorkspace),
    onOpenProject: () => openProject(resetWorkspace),
    onExportPDF: () => savePdf(editor),
    onExportPDFAs: () => savePdf(editor, true),
    onInsertComment: () => insertComment(),
    onOpenCommentBook: () => openCommentBook(),
    onOpenFileSwitcher: () => openSwitcher(),
  });

  // ## Toolbar menu actions #######################################
  bindMenuAction("new-project", () => createNewProject(resetWorkspace));
  bindMenuAction("open-project", () => openProject(resetWorkspace));
  bindMenuAction("export-pdf", () => savePdf(editor));
  bindMenuAction("export-pdf-as", () => savePdf(editor, true));
  bindMenuAction("export-pdf-options", async () => {
    const result = await openPdfExportOptions(getCurrentProject()?.path ?? null);
    if (result?.exportNow) await savePdf(editor);
  });
  bindMenuAction("export-svg", () => exportImages("svg"));
  bindMenuAction("export-png", () => exportImages("png"));
  bindMenuAction("action-undo", () => editor.trigger("", "undo", null));
  bindMenuAction("action-redo", () => editor.trigger("", "redo", null));
  bindMenuAction("action-search", () => editor.getAction("actions.find")?.run());
  bindMenuAction("action-replace", () =>editor.getAction("editor.action.startFindReplaceAction")?.run());
  bindMenuAction("action-goto", () => editor.getAction("editor.action.gotoLine")?.run());
  bindMenuAction("action-outline", () => openOutline(editor));
  bindMenuAction("action-format", () => editor.getAction("editor.action.formatDocument")?.run());
  bindMenuAction("action-search-project", () => searchInProject());
  bindMenuAction("action-packages", () => browsePackages());
  bindMenuAction("action-comment", () => editor.getAction("editor.action.commentLine")?.run());

  bindMenuAction("manage-bibliography", () => openBibliography());
  bindMenuAction("console-ignore-btn", () => openConsoleIgnoreEditor());

  // Zoom buttons in toolbar (zoom the entire WebView)
  bindMenuAction("webview-zoom-in", () => webviewZoomIn());
  bindMenuAction("webview-zoom-out", () => webviewZoomOut());
  bindMenuAction("webview-zoom-reset", () => webviewZoomReset());

  // Zoom buttons in toolbar (zoom the entire editor)
  bindMenuAction("editor-zoom-in", () => editorZoomIn());
  bindMenuAction("editor-zoom-out", () => editorZoomOut());
  bindMenuAction("editor-zoom-reset", () => editorZoomReset());

  // Save project
  bindMenuAction("unsaved-btn", () =>
    createNewProject(resetWorkspace, editor.getValue()),
  );

  // Open history modal
  bindMenuAction("open-project-btn", () => openHistory());

  // Notepad buttons
  bindMenuAction("open-notepad", () => openNotepad());
  bindMenuAction("notepad-btn", () => openNotepad());

  // Comment book / keytag buttons
  bindMenuAction("open-comment-book", () => openCommentBook());
  bindMenuAction("comment-book-btn", () => openCommentBook());
  bindMenuAction("insert-comment", () => insertComment());
  bindMenuAction("manage-keytags", () => openKeytagManager());

  // File manager buttons
  const openFileManager = () => import('./manage_files/index.js')
    .then((m) => m.openFileManager())
    .catch((e) => showToast('error', t('error.module_load', { error: String(e) })));
  bindMenuAction("manage-files-btn", () => openFileManager());
  bindMenuAction("manage-project-files", () => openFileManager());

  // Template manager button
  const openTemplateManager = () => import('./templates/index.js')
    .then((m) => m.openTemplateManager())
    .catch((e) => showToast('error', t('error.module_load', { error: String(e) })));
  bindMenuAction("manage-templates", () => openTemplateManager());

  // Tutorial window (Aide menu)
  bindMenuAction("open-tutorial", () => openTutorialWindow());

  // Config export/import (Aide menu)
  bindMenuAction("export-config-btn", () => exportConfig());
  bindMenuAction("import-config-btn", () => importConfig());
  bindMenuAction("choose-theme-btn", () => openThemePicker());
  bindMenuAction("open-themes-folder-btn", async () => {
    try {
      await openThemesFolder();
    } catch (error) {
      showToast('error', t('theme.open_folder_error', { error: String(error) }));
    }
  });

  // External links (data-tauri-open-url attribute on the button)
  bindOpenUrl("menu-docs-typst");
  bindOpenUrl("menu-official-repo");

  // Change style of text
  bindMenuAction("bold-btn", () => getEditor().getAction("typst-bold")?.run());
  bindMenuAction("italic-btn", () =>
    getEditor().getAction("typst-italic")?.run(),
  );
  bindMenuAction("underline-btn", () =>
    getEditor().getAction("typst-underline")?.run(),
  );

  // Structure button...
  updateBtn();
  // structures-btn est géré dans toolbar (partie des dropdowns)
  populateStructureDropdown();

  // Zoom input fields
  bindMenuAction("zoom-preview-in-btn", () => {
    zoomPreviewIn();
    updateZoomPreview();
  });
  bindMenuAction("zoom-preview-out-btn", () => {
    zoomPreviewOut();
    updateZoomPreview();
  });

  document.getElementById("zoom-preview-input")?.addEventListener("change", (e) => {
    const val = parseInt(e.target.value, 10);
    if (!isNaN(val)) {
      setPreviewZoom(val);
      updateZoomPreview();
    }
  });

  // Compile button
  document.getElementById("compile-btn")?.addEventListener("click", () => {
    forceCompile();
  });

  // Save PDF button
  document.getElementById("save-btn")?.addEventListener("click", () => {
    savePdf(editor);
  });

  // Auto-compile checkbox
  const autoCompile = document.getElementById("auto-compile");
  if (autoCompile) {
    autoCompile.checked = localStorage.getItem("auto-compile") !== "false";
    autoCompile.addEventListener("change", () => {
      localStorage.setItem("auto-compile", String(autoCompile.checked));
    });
  }

  // Auto-show console on compile error checkbox
  const showConsoleOnError = document.getElementById("show-console-on-error");
  if (showConsoleOnError) {
    showConsoleOnError.checked = localStorage.getItem("show-console-on-error") === "true";
    showConsoleOnError.addEventListener("change", () => {
      localStorage.setItem("show-console-on-error", String(showConsoleOnError.checked));
    });
  }

  // Change editor font family
  document.getElementById("editor-fontfamily-btn")?.addEventListener("click", async () => {
    const { invoke } = window.__TAURI__.core;
    const current = getCurrentFontFamily();
    const newFont = await showPrompt({
      title: t('font.change_title'),
      label: t('font.prompt_label'),
      placeholder: current || t('font.placeholder'),
      validate: async (v) => {
        const exists = await invoke("font_exists", { name: v });
        if (exists) return true;
        const suggestion = await invoke("suggest_font", { name: v });
        if (suggestion) {
          return t('font.not_found_suggestion', { name: v, suggestion });
        }
        return t('font.not_found', { name: v });
      },
    });
    if (newFont !== null) {
      setEditorFontFamily(newFont);
      updateBtn();
    }
  });

  unsavedBtnUpdate();
  openProjectBtnUpdate();

  // A `.typ` file or a folder given on the command line (a double-click in
  // the file manager) opens as the project once the interface is ready.
  await openLaunchProject(resetWorkspace);
}

// ## Helpers #######################################################
function bindMenuAction(id, fn) {
  document.getElementById(id)?.addEventListener("click", (e) => {
    e.preventDefault();
    fn();
  });
}

// External-link buttons (replaces the previous inline `onclick="..."`,
// which would break a future strict CSP). Each button carries the URL
// in a `data-tauri-open-url` attribute, we read it here and pass it to
// the opener plugin.
function bindOpenUrl(id) {
  const el = document.getElementById(id);
  if (!el) return;
  el.addEventListener("click", (e) => {
    e.preventDefault();
    const url = el.getAttribute("data-tauri-open-url");
    if (url) {
      Promise.resolve(window.__TAURI__.opener.openUrl(url))
        .catch((e) => showToast('error', t('error.open_url', { error: String(e) })));
    }
  });
}

// ## Tutorial window ################################################

async function openTutorialWindow() {
  try {
    const { webviewWindow } = window.__TAURI__;
    const existing = (await webviewWindow.getAllWebviewWindows()).find(
      (w) => w.label === "tutorial",
    );
    if (existing) {
      await existing.show().catch(() => {});
      await existing.setFocus().catch(() => {});
      return;
    }
    new webviewWindow.WebviewWindow("tutorial", {
      url: "tutorial.html",
      title: t("tutorial.title"),
      width: 980,
      height: 700,
      minWidth: 640,
      minHeight: 480,
    });
  } catch (error) {
    const msg = String(error?.message ?? error ?? "unknown error");
    writeToConsole("error", t("toast.tutorial_open_error", { error: msg }));
    showConsole();
  }
}

// ## Console error ignore list ######################################

const CONSOLE_IGNORE_KEY = "console-ignore-terms";

function getConsoleIgnoreTerms() {
  return (localStorage.getItem(CONSOLE_IGNORE_KEY) ?? "")
    .split("\n")
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);
}

/** True when any ignore term is a substring of an error message */
function isConsoleIgnoredError(diagnostics, msg) {
  const terms = getConsoleIgnoreTerms();
  if (terms.length === 0) return false;
  const haystacks = [String(msg ?? "")];
  for (const d of Array.isArray(diagnostics) ? diagnostics : []) {
    if (d?.message) haystacks.push(String(d.message));
  }
  const lowered = haystacks.join("\n").toLowerCase();
  return terms.some((term) => lowered.includes(term));
}

function openConsoleIgnoreEditor() {
  const textareaId = "console-ignore-textarea-" + Date.now();
  const body = `
    <p class="ide-modal-message">${t("console.ignore_hint")}</p>
    <label class="ide-modal-label" for="${textareaId}">
      ${t("console.ignore_label")}
    </label>
    <textarea
      id="${textareaId}"
      class="ide-modal-textarea"
      placeholder="${t("console.ignore_placeholder")}"
      spellcheck="false"
    ></textarea>
  `;

  const { overlay } = openModal({
    title: t("console.ignore_title"),
    body,
    width: "480px",
    buttons: [
      { label: t("modal.cancel"), primary: false, onClick: (c) => c() },
      {
        label: t("modal.confirm"),
        primary: true,
        onClick: (c) => {
          const value = overlay.querySelector(`#${textareaId}`)?.value ?? "";
          localStorage.setItem(
            CONSOLE_IGNORE_KEY,
            value
              .split("\n")
              .map((s) => s.trim())
              .filter(Boolean)
              .join("\n"),
          );
          c();
        },
      },
    ],
  });

  const textarea = overlay.querySelector(`#${textareaId}`);
  if (textarea) {
    textarea.value = getConsoleIgnoreTerms().join("\n");
    textarea.focus();
  }
}

function updateZoomPreview() {
  const zoomEl = document.getElementById("zoom-preview-input");
  if (zoomEl) zoomEl.value = getPreviewZoom();
}

function extractDataImageUrl(event) {
  const clipboard = event.clipboardData;
  if (!clipboard) return null;

  const dataImageRegex = /data:image\/[a-zA-Z0-9.+-]+;base64,[A-Za-z0-9+/=\s]+/i;

  const text = clipboard.getData("text/plain") ?? "";
  const textMatch = text.match(dataImageRegex);
  if (textMatch) return textMatch[0].replace(/\s+/g, "");

  const html = clipboard.getData("text/html") ?? "";
  const htmlMatch = html.match(dataImageRegex);
  if (htmlMatch) return htmlMatch[0].replace(/\s+/g, "");

  return null;
}

// Synchronous image-presence check for paste events: true whenever
// extractImagePayload could find an image without awaiting its
// blob-to-dataURL conversions (those awaits are what lose the race
// against the default paste action).
function hasSyncImageHint(event) {
  if (extractDataImageUrl(event)) return true;
  const clipboard = event.clipboardData;
  if (!clipboard) return false;
  for (const item of clipboard.items ?? []) {
    if (item.type?.startsWith("image/")) return true;
  }
  for (const file of clipboard.files ?? []) {
    if (file.type?.startsWith("image/")) return true;
  }
  return false;
}

function blobToDataUrl(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(reader.error ?? new Error("FileReader failed"));
    reader.readAsDataURL(blob);
  });
}

async function extractImagePayload(event) {
  const clipboard = event.clipboardData;
  if (!clipboard) return null;

  const fromTextOrHtml = extractDataImageUrl(event);
  if (fromTextOrHtml) {
    return { dataUrl: fromTextOrHtml, source: "text/html", preventDefault: true };
  }

  const items = clipboard.items;
  if (items?.length) {
    for (const item of items) {
      if (item.type?.startsWith("image/")) {
        const blob = item.getAsFile();
        if (!blob) continue;
        const dataUrl = await blobToDataUrl(blob);
        if (dataUrl.startsWith("data:image/")) {
          return { dataUrl, source: "clipboard item", preventDefault: true };
        }
      }
    }
  }

  const files = clipboard.files;
  if (files?.length) {
    for (const file of files) {
      if (!file.type?.startsWith("image/")) continue;
      const dataUrl = await blobToDataUrl(file);
      if (dataUrl.startsWith("data:image/")) {
        return { dataUrl, source: "clipboard file", preventDefault: true };
      }
    }
  }

  return null;
}

async function readNativeImagePayload() {
  try {
    const img = await readImage();
    if (!img) return null;

    const [{ width, height }, rgba] = await Promise.all([img.size(), img.rgba()]);
    if (!width || !height || !rgba) return null;

    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;

    const imageData = new ImageData(new Uint8ClampedArray(rgba), width, height);
    ctx.putImageData(imageData, 0, 0);
    const dataUrl = canvas.toDataURL("image/png");

    if (!dataUrl.startsWith("data:image/")) return null;
    return { dataUrl, source: "native clipboard", preventDefault: true };
  } catch (error) {
    const msg = String(error?.message ?? error ?? "");
    const expected = msg.includes("requested format") || msg.includes("clipboard is empty");
    if (expected) {
      console.debug("[paste-image] native fallback: no image format available");
    } else {
      console.warn("[paste-image] native fallback failed", error);
    }
    return null;
  }
}

// Typst warnings (unknown font family, unused label...) go to the console
// once: the same list is not written again at every keystroke.
let _lastWarnings = "";
function writeWarnings(warnings) {
  const lines = (Array.isArray(warnings) ? warnings : []).map(formatDiagnostic);
  const key = lines.join("\n");
  if (key === _lastWarnings) return;
  _lastWarnings = key;
  for (const line of lines) writeToConsole("warning", t("console.warning", { message: line }));
}

// One-line text of a Typst diagnostic for the console and the preview: the
// file is named when it is not the compiled file (multi-file projects).
function formatDiagnostic(d) {
  const main = getPreviewPath() ?? "main.typ";
  const file = d.path && d.path !== main ? d.path : null;
  const pos = d.line != null ? t("console.diag_position", { line: d.line, column: d.column }) : null;
  const loc = [file, pos].filter(Boolean).join(", ");
  return loc ? `${d.message} (${loc})` : d.message;
}

// Export current source to PDF. The destination path lives Rust-side
// (anchored by `pick_pdf_path`); the frontend only tracks whether the
// user has been asked once. `forcePrompt` re-opens the native dialog.
async function savePdf(editor, forcePrompt = false) {
  const { invoke } = window.__TAURI__.core;
  try {
    let asked = sessionStorage.getItem("pdf-export-path");
    if (forcePrompt || !asked) {
      const path = await invoke("pick_pdf_path");
      if (!path) return; // user cancelled
      sessionStorage.setItem("pdf-export-path", path);
    }
    // Always the main file, with the unsaved content of the file in the
    // editor, and the standards and pages chosen for the project.
    const choice = loadPdfExportChoice(getCurrentProject()?.path ?? null);
    await invoke("export_pdf", { ...getExportSources(), pdf: pdfExportArgument(choice) });
    const path = sessionStorage.getItem("pdf-export-path");
    const options = describePdfExport(choice);
    const message = options
      ? t('project.pdf_exported_with', { path, options })
      : t('project.pdf_exported', { path });
    writeToConsole("success", message);
    showToast('success', message);
  } catch (err) {
    writeToConsole("error", String(err));
    showToast('error', t('project.pdf_export_error', { error: err }));
    showConsole();
  }
}

main().catch((err) => {
  // A failed startup step must say so instead of leaving a blank window.
  console.error('Startup failed:', err);
  showToast('error', t('error.startup', { error: err?.message ?? String(err) }));
});

// ## Debug helpers (dev only) ####################################
// window.__debug = { getCurrentProject };
