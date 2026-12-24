/**
 * Keyboard shortcuts module
 *
 * Registers global shortcuts that complement Monaco's built-in ones
 * Monaco handles: Ctrl+Z/Y, Ctrl+F, Ctrl+H, Ctrl+G, Ctrl+/ (comment)
 *
 * We handle:
 *   Ctrl+B          : Bold (*text*)
 *   Ctrl+I          : Italic (_text_)
 *   Ctrl+U          : Underline (#underline[text])
 *   Ctrl+R          : Trigger compilation
 *   Ctrl+E          : Toggle console
 *   Ctrl+P          : Open a project file (file switcher)
 *   Ctrl+Shift+N    : New project
 *   Ctrl+Shift+O    : Open project
 *   Ctrl+Shift++    : Zoom in
 *   Ctrl+Shift+-    : Zoom out
 *   Ctrl+0          : Zoom reset
 */

import * as monaco from "monaco-editor";
import { addTranslatedAction } from "./editor-actions.js";
import { toggleConsole } from "./toolbar.js";
import { isToggleConsoleShortcut, isPlainTextField } from "./shortcut-keys.js";
import {
  webviewZoomIn,
  webviewZoomOut,
  webviewZoomReset,
} from "./webview-zoom.js";

/**
 * @param {object} opts
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} opts.editor
 * @param {() => Promise<void>} opts.onCompile
 * @param {() => void} opts.onEditorZoomIn
 * @param {() => void} opts.onEditorZoomOut
 * @param {() => void} opts.onEditorZoomReset
 * @param {() => void} opts.onNewProject
 * @param {() => void} opts.onOpenProject
 * @param {() => Promise<void>} opts.onExportPDF
 * @param {() => Promise<void>} [opts.onExportPDFAs] Ctrl+Shift+S, asks for the destination
 * @param {() => Promise<boolean>} opts.onInsertComment
 * @param {() => void} opts.onOpenCommentBook
 * @param {() => void} [opts.onOpenFileSwitcher]
 */
export function registerShortcuts({
  editor,
  onCompile,
  onEditorZoomIn,
  onEditorZoomOut,
  onEditorZoomReset,
  onNewProject,
  onOpenProject,
  onExportPDF,
  onExportPDFAs,
  onInsertComment,
  onOpenCommentBook,
  onOpenFileSwitcher,
}) {
  // ## Monaco custom actions ########################################
  const KM = monaco.KeyMod;
  const KC = monaco.KeyCode;

  addTranslatedAction(editor, {
    id: "typst-bold",
    labelKey: 'shortcut.bold',
    keybindings: [KM.CtrlCmd | KC.KeyB],
    run: (ed) => wrapSelection(ed, "*", "*"),
  });

  addTranslatedAction(editor, {
    id: "typst-italic",
    labelKey: 'shortcut.italic',
    keybindings: [KM.CtrlCmd | KC.KeyI],
    run: (ed) => wrapSelection(ed, "_", "_"),
  });

  addTranslatedAction(editor, {
    id: "typst-underline",
    labelKey: 'shortcut.underline',
    keybindings: [KM.CtrlCmd | KC.KeyU],
    run: (ed) => wrapSelection(ed, "#underline[", "]"),
  });

  addTranslatedAction(editor, {
    id: "editor-comment",
    labelKey: 'shortcut.comment',
    keybindings: [KM.CtrlCmd | KM.Shift | KC.Slash, KM.CtrlCmd | KC.Slash],
    run: (ed) => ed.getAction("editor.action.commentLine")?.run(),
  });

  addTranslatedAction(editor, {
    id: "typst-compile",
    labelKey: 'shortcut.compile',
    keybindings: [KM.CtrlCmd | KC.KeyR],
    run: () => onCompile(),
  });

  addTranslatedAction(editor, {
    id: "webview-zoom-in",
    labelKey: 'shortcut.zoom_in',
    keybindings: [KM.CtrlCmd | KM.Shift | KC.Equal],
    run: () => webviewZoomIn(),
  });

  addTranslatedAction(editor, {
    id: "webview-zoom-out",
    labelKey: 'shortcut.zoom_out',
    keybindings: [KM.CtrlCmd | KM.Shift | KC.Minus, KM.CtrlCmd | KM.Shift | KC.Digit6],
    run: () => webviewZoomOut(),
  });

  addTranslatedAction(editor, {
    id: "webview-zoom-reset",
    labelKey: 'shortcut.zoom_reset',
    keybindings: [KM.CtrlCmd | KM.Shift | KC.Digit0],
    run: () => webviewZoomReset(),
  });

  addTranslatedAction(editor, {
    id: "editor-zoom-in",
    labelKey: 'shortcut.editor_zoom_in',
    keybindings: [KM.CtrlCmd | KM.Alt | KC.Equal],
    run: () => onEditorZoomIn(),
  });

  addTranslatedAction(editor, {
    id: "editor-zoom-out",
    labelKey: 'shortcut.editor_zoom_out',
    keybindings: [KM.CtrlCmd | KM.Alt | KC.Minus, KM.CtrlCmd | KM.Alt | KC.Digit2],
    run: () => onEditorZoomOut(),
  });

  addTranslatedAction(editor, {
    id: "editor-zoom-reset",
    labelKey: 'shortcut.editor_zoom_reset',
    keybindings: [KM.CtrlCmd | KM.Alt | KC.Digit0],
    run: () => onEditorZoomReset(),
  });

  // Also listed in Monaco's command palette (F1).
  addTranslatedAction(editor, {
    id: "workspace-open-file",
    labelKey: 'shortcut.open_file',
    keybindings: [KM.CtrlCmd | KC.KeyP],
    run: () => onOpenFileSwitcher?.(),
  });

  // ## Comment feature (keytags) ###################################
  addTranslatedAction(editor, {
    id: "keytag-insert-comment",
    labelKey: 'shortcut.insert_comment',
    keybindings: [KM.CtrlCmd | KM.Shift | KC.KeyM],
    // Also exposed in the editor's context menu.
    contextMenuGroupId: "9_keytags",
    run: () => onInsertComment(),
  });

  addTranslatedAction(editor, {
    id: "keytag-open-book",
    labelKey: 'shortcut.open_comment_book',
    // No Monaco keybinding: WebKitGTK turns Ctrl+Alt+<letter> into AltGr
    // (µ on French layouts), so it is handled globally below.
    run: () => openMarkerBook(),
  });

// ## Global shortcuts (not captured by Monaco) ####################

  // Ctrl+Alt+<letter> is ALSO AltGr on ISO/French layouts (AltGr+M = "µ"),
  // and WebKitGTK reports that combo inconsistently: sometimes without
  // ctrlKey, sometimes as a bare keypress without a usable keydown. Three
  // paths cover every case; the guard prevents a double-open when several
  // fire for one keystroke.
  let lastBookOpen = 0;
  const isMKey = (e) =>
    e.code === "KeyM" || e.key === "µ" || e.key === "μ" || e.key === "M" || e.key === "m";
  function openMarkerBook() {
    const now = Date.now();
    if (now - lastBookOpen < 400) return;
    lastBookOpen = now;
    onOpenCommentBook();
  }

  document.addEventListener(
    "keydown",
    (e) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === "KeyN") {
        e.preventDefault();
        onNewProject();
      }
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === "KeyO") {
        e.preventDefault();
        onOpenProject();
      }
      // Ctrl+S : export to PDF via the same path as the toolbar Save button
      // (the previous shortcut advertised in the README was never bound).
      // Ctrl+Shift+S : the same, but always asks where to write the PDF.
      if ((e.ctrlKey || e.metaKey) && e.code === "KeyS") {
        e.preventDefault();
        if (e.shiftKey) onExportPDFAs?.();
        else onExportPDF?.();
      }
      // Ctrl+P : file switcher, also when the editor is not focused (the
      // webview would otherwise open its print dialog).
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.code === "KeyP") {
        e.preventDefault();
        e.stopPropagation();
        onOpenFileSwitcher?.();
      }
      // Ctrl+E : toggle the compilation console. This used to be a Monaco-only
      // action, so it did nothing when the editor was not focused and could be
      // swallowed by WebKitGTK. Handle it globally, like Ctrl+S.
      if (isToggleConsoleShortcut(e)) {
        e.preventDefault();
        e.stopPropagation();
        toggleConsole();
      }
      // Ctrl+/ : WebKitGTK swallows this before Monaco sees it, so we handle it here
      if (
        (e.ctrlKey || e.metaKey) &&
        !e.shiftKey &&
        (e.code === "Slash" || e.key === "/")
      ) {
        e.preventDefault();
        editor.getAction("editor.action.commentLine")?.run();
      }
      // Ctrl+Alt+M : open the marker book. Do not require ctrlKey, when
      // the combo is seen as AltGr, WebKitGTK may report altKey only.
      // Text fields outside the editor keep AltGr+M, so "µ" can be typed.
      if (e.altKey && !e.shiftKey && isMKey(e) && !isPlainTextField(e.target)) {
        e.preventDefault();
        openMarkerBook();
      }
    },
    true,
  );

  // Old WebKitGTK builds deliver AltGr+M as keypress("µ") without a usable
  // keydown; catch it there as well.
  document.addEventListener(
    "keypress",
    (e) => {
      if (e.altKey && (e.key === "µ" || e.key === "μ") && !isPlainTextField(e.target)) {
        e.preventDefault();
        openMarkerBook();
      }
    },
    true,
  );
}

// ## Helpers #######################################################


/**
 * Wrap the current selection (or insert empty markers at cursor) with prefix/suffix
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} ed
 * @param {string} prefix
 * @param {string} suffix
 */
function wrapSelection(ed, prefix, suffix) {
  const model = ed.getModel();
  const selection = ed.getSelection();
  if (!model || !selection) return;

  const selectedText = model.getValueInRange(selection);
  const replacement = selectedText
    ? `${prefix}${selectedText}${suffix}`
    : `${prefix}${suffix}`;

  ed.executeEdits("wrap", [
    {
      range: selection,
      text: replacement,
      forceMoveMarkers: true,
    },
  ]);

  // If no selection, place cursor between prefix and suffix
  if (!selectedText) {
    const pos = ed.getPosition();
    if (pos) {
      ed.setPosition({
        lineNumber: pos.lineNumber,
        column: pos.column - suffix.length,
      });
    }
  }

  ed.focus();
}
