/**
 * Workspace: the project files open in the editor.
 *
 * The preview always compiles the project's main file (`typFile`), but the
 * editor can show any `.typ` file of the project (an `#include`d chapter…).
 * Each open file has its own Monaco model, so switching files keeps its undo
 * history, cursor and scroll position.
 *
 * - Without a project, the editor keeps its initial model (the scratch draft).
 * - Opening a project replaces every model by the main file.
 * - `openFile` flushes the pending autosave first and refuses to switch when
 *   it failed: nothing typed is ever lost or written into the wrong file (the
 *   autosave also captures the file it belongs to, see project.js).
 * - Compiles send the main file content plus the active file's unsaved
 *   content (`getCompileSources`); every other file is read from disk.
 * - The preview can instead show the file in the editor on its own
 *   (`setPreviewFollowsActive`, remembered per project). The PDF export
 *   always compiles the main file (`getExportSources`).
 */

import * as monaco from 'monaco-editor';
import { t } from '../i18n/index.js';
import { showToast } from './toast.js';
import { hashText } from './file-hash.js';
import {
    getCurrentProject,
    flushPendingSave,
    isSaveBlockedByConflict,
    discardPendingSave,
    onSaved,
    withoutAutosave,
    retargetPendingSave,
    notifyFileWritten,
} from './project.js';

/** @type {import('monaco-editor').editor.IStandaloneCodeEditor|null} */
let _editor = null;

/**
 * Open project files by project-relative path.
 * `savedHash`: FNV-1a hash of the content last read from / written to disk.
 * @type {Map<string, { model: import('monaco-editor').editor.ITextModel, viewState: any, savedHash: string|null }>}
 */
const _files = new Map();

/** Project-relative path of the file shown in the editor (null without project). */
let _activePath = null;

/** Diagnostics of the last compile (see `setDiagnostics`). */
let _diagnostics = [];

/** Bumped by every switch, so a slow `openFile` never overrides a newer one. */
let _switchSeq = 0;

/** Distinguishes the model URIs of successive projects. */
let _generation = 0;

/** Whether the preview compiles the file in the editor instead of the main file. */
let _previewActive = false;

/** File the diagnostics without a path belong to (compile root when set). */
let _diagnosticsRoot = null;

const _listeners = [];
const _previewListeners = [];

/**
 * Registers `fn(activePath)`, called after the editor switched to another
 * file (or a project was opened).
 */
export function onActiveFileChange(fn) {
    _listeners.push(fn);
}

function notify() {
    _listeners.forEach(fn => fn(_activePath));
}

/** Registers `fn(previewPath)`, called when the preview switches its target. */
export function onPreviewTargetChange(fn) {
    _previewListeners.push(fn);
}

const previewKey = (project) => `preview-follows-active:${project.path}`;

/** Whether the preview shows the file in the editor rather than the main file. */
export function isPreviewFollowingActive() {
    return _previewActive;
}

/**
 * Makes the preview compile the file shown in the editor on its own (`on`),
 * or the project's main file. Remembered per project.
 * @param {boolean} on
 */
export function setPreviewFollowsActive(on) {
    on = !!on;
    if (on === _previewActive) return;
    const before = getPreviewPath();
    _previewActive = on;
    const project = getCurrentProject();
    try {
        if (project) {
            if (on) localStorage.setItem(previewKey(project), '1');
            else localStorage.removeItem(previewKey(project));
        }
    } catch { /* storage unavailable: the choice lasts for the session */ }
    if (getPreviewPath() !== before) _previewListeners.forEach(fn => fn(getPreviewPath()));
}

/** Project-relative path of the file the preview compiles (null without project). */
export function getPreviewPath() {
    return _previewActive && _activePath ? _activePath : getMainPath();
}

/** Strips a leading `/` (Typst root-absolute paths) and `./`. */
export function normalizePath(relPath) {
    return String(relPath ?? '').replace(/^\/+/, '').replace(/^(\.\/)+/, '');
}

/** Call once, right after the editor was created. */
export function initWorkspace(editor) {
    _editor = editor;
    onSaved(({ path, hash }) => {
        const project = getCurrentProject();
        if (!project || !path.startsWith(project.path + '/')) return;
        const entry = _files.get(path.slice(project.path.length + 1));
        if (entry) entry.savedHash = hash;
    });
}

/** Project-relative path of the main file, or null without project. */
export function getMainPath() {
    return getCurrentProject()?.typFile ?? null;
}

/** Project-relative path of the file in the editor, or null without project. */
export function getActivePath() {
    return _activePath;
}

/** Whether the editor shows the main file (always true without project). */
export function isMainActive() {
    return _activePath === null || _activePath === getMainPath();
}

/** Absolute path of the file in the editor, or null without project. */
export function getActiveFilePath() {
    const project = getCurrentProject();
    return project && _activePath ? `${project.path}/${_activePath}` : null;
}

/** Hash of what was last read from / written to disk for `relPath`. */
export function getSavedHash(relPath) {
    return _files.get(relPath)?.savedHash ?? null;
}

/** Whether `relPath` has content the autosave has not written yet. */
export function isDirty(relPath) {
    const entry = _files.get(relPath);
    if (!entry || entry.savedHash == null) return false;
    return hashText(entry.model.getValue()) !== entry.savedHash;
}

function previewModel() {
    const path = getPreviewPath();
    return path ? _files.get(path)?.model ?? null : _editor?.getModel() ?? null;
}

function mainModel() {
    const main = getMainPath();
    return main ? _files.get(main)?.model ?? null : _editor?.getModel() ?? null;
}

/** Content of the main file (the editor content without project). */
export function getMainContent() {
    return mainModel()?.getValue() ?? _editor?.getValue() ?? '';
}

/** Length of the file the preview compiles, without serializing it. */
export function getPreviewLength() {
    return previewModel()?.getValueLength() ?? 0;
}

/**
 * Arguments of `render_preview` and `resolve_preview_click`: the file the
 * preview compiles (see `getPreviewPath`) with the editor's unsaved content.
 * @returns {{ source: string, mainPath: string|null, active: {path: string, content: string}|null }}
 */
export function getCompileSources() {
    if (_previewActive && !isMainActive()) {
        return { source: _editor.getValue(), mainPath: _activePath, active: null };
    }
    return getExportSources();
}

/**
 * Arguments of `export_pdf`: always the main file and, when the editor shows
 * another file, that file with its unsaved content.
 * @returns {{ source: string, mainPath: string|null, active: {path: string, content: string}|null }}
 */
export function getExportSources() {
    const mainPath = getMainPath();
    const active = isMainActive()
        ? null
        : { path: _activePath, content: _editor.getValue() };
    return { source: getMainContent(), mainPath, active };
}

const sameUri = (a, b) => a.scheme === b.scheme && a.path === b.path && (a.query || '') === (b.query || '');

/**
 * Model URI of the project file `relPath`, whether its model exists yet or not.
 * A renamed file keeps the URI of its model (and its undo history): a new file
 * with the old name then gets a numbered URI, Monaco refuses duplicates.
 */
export function fileUri(relPath) {
    const path = normalizePath(relPath);
    const open = _files.get(path);
    if (open) return open.model.uri;
    const taken = (uri) => [..._files.values()].some(({ model }) => sameUri(model.uri, uri));
    const parts = { scheme: 'typst-project', path: `/${_generation}/${path}` };
    let uri = monaco.Uri.from(parts);
    for (let n = 1; taken(uri); n++) uri = monaco.Uri.from({ ...parts, query: String(n) });
    return uri;
}

/** Project-relative path of a `fileUri` of the current project, else null. */
export function pathOfUri(uri) {
    if (!uri) return null;
    for (const [path, { model }] of _files) if (sameUri(model.uri, uri)) return path;
    const prefix = `/${_generation}/`;
    if (uri.scheme !== 'typst-project' || !uri.path.startsWith(prefix)) return null;
    return uri.path.slice(prefix.length) || null;
}

function createModel(relPath, content) {
    const model = monaco.editor.createModel(content, 'typst', fileUri(relPath));
    const entry = { model, viewState: null, savedHash: hashText(content) };
    _files.set(relPath, entry);
    return entry;
}

function disposeAll() {
    for (const { model } of _files.values()) {
        if (_editor?.getModel() === model) continue; // disposed after setModel
        model.dispose();
    }
    _files.clear();
}

/**
 * Shows the main file of the project that was just opened (`content` is its
 * content). Every model of the previous project is dropped: its pending
 * autosave was flushed by the project switch.
 * @param {string} content
 */
export function resetWorkspace(content) {
    const project = getCurrentProject();
    if (!_editor) return;
    if (!project) {
        _editor.setValue(content);
        return;
    }
    _switchSeq++;
    _generation++;
    try {
        _previewActive = localStorage.getItem(previewKey(project)) === '1';
    } catch {
        _previewActive = false;
    }
    // The model shown until now (previous project's file, or the project-less
    // draft) is disposed once the editor no longer shows it.
    const previous = _editor.getModel();
    disposeAll();
    const main = createModel(project.typFile, content);
    _activePath = project.typFile;
    _editor.setModel(main.model);
    if (previous && previous !== main.model) previous.dispose();
    applyMarkers();
    notify();
}

/**
 * Shows `relPath` (project-relative) in the editor, reading it from disk the
 * first time. Flushes the pending autosave first; when it fails the editor
 * stays on the current file.
 * @param {string} relPath
 * @returns {Promise<boolean>} whether the editor now shows `relPath`
 */
export async function openFile(relPath) {
    const project = getCurrentProject();
    if (!project || !_editor) return false;
    relPath = normalizePath(relPath);
    if (!relPath) return false;
    if (relPath === _activePath) return true;
    const seq = ++_switchSeq;

    if (!(await flushPendingSave())) {
        // A held-back save (external change conflict) already said why.
        if (!isSaveBlockedByConflict()) showToast('error', t('workspace.switch_save_error', { name: _activePath ?? '' }));
        return false;
    }

    let entry = _files.get(relPath);
    if (!entry) {
        let content;
        try {
            content = await window.__TAURI__.core.invoke('read_file', { path: `${project.path}/${relPath}` });
        } catch (err) {
            showToast('error', t('workspace.open_error', { name: relPath, error: err }));
            return false;
        }
        if (seq !== _switchSeq || getCurrentProject() !== project) return false;
        entry = _files.get(relPath) ?? createModel(relPath, content);
    }
    if (seq !== _switchSeq || getCurrentProject() !== project) return false;

    const current = _files.get(_activePath);
    if (current) current.viewState = _editor.saveViewState();
    _activePath = relPath;
    _editor.setModel(entry.model);
    if (entry.viewState) _editor.restoreViewState(entry.viewState);
    applyMarkers();
    notify();
    return true;
}

/**
 * Keeps the open files in step with a rename/move in the file manager.
 * @param {Record<string, string>} map - old → new project-relative paths
 */
export function renameOpenFiles(map) {
    retargetPendingSave(map);
    let changed = false;
    for (const [oldPath, newPath] of Object.entries(map)) {
        const entry = _files.get(oldPath);
        if (!entry || oldPath === newPath) continue;
        _files.delete(oldPath);
        _files.set(newPath, entry);
        if (_activePath === oldPath) _activePath = newPath;
        changed = true;
    }
    if (changed) notify();
}

/**
 * Forgets the open files at or under `relPath` (deleted in the file manager),
 * dropping their pending autosave. When the editor showed one of them, it
 * goes back to the main file.
 * @param {string} relPath
 */
export function closeDeletedFiles(relPath) {
    const gone = (p) => p === relPath || p.startsWith(relPath + '/');
    discardPendingSave(relPath);
    const main = getMainPath();
    const showedGone = _activePath && gone(_activePath);
    if (showedGone && main && _files.has(main)) {
        _switchSeq++;
        _activePath = main;
        const entry = _files.get(main);
        _editor.setModel(entry.model);
        if (entry.viewState) _editor.restoreViewState(entry.viewState);
    }
    for (const [path, entry] of [..._files]) {
        if (path === main || !gone(path)) continue;
        entry.model.dispose();
        _files.delete(path);
    }
    applyMarkers();
    if (showedGone) notify();
}

/**
 * Puts the content now on disk (`content`, written by a project-wide replace)
 * into the open file `relPath`, as one undoable edit, without an autosave.
 * Does nothing when the file is not open.
 * @param {string} relPath
 * @param {string} content
 */
export function applyDiskContent(relPath, content) {
    const path = normalizePath(relPath);
    const entry = _files.get(path);
    if (!entry) return;
    const { model } = entry;
    if (model.getValue() !== content) {
        withoutAutosave(() => {
            model.pushStackElement();
            model.pushEditOperations([], [{ range: model.getFullModelRange(), text: content }], () => null);
            model.pushStackElement();
        });
    }
    // After the edit, which shows the file as unsaved. Also updates `savedHash`
    // and the hash the external change detection compares the disk with.
    notifyFileWritten(path, hashText(content));
}

/** Project-relative paths of the files open in the editor. */
export function getOpenPaths() {
    return [..._files.keys()];
}

/**
 * Moves the editor cursor to a source position resolved from a preview click
 * (`{ path, line, column }`), opening its file first when it is another one.
 */
export async function revealSourcePosition({ path, line, column }) {
    if (!_editor) return;
    if (path && getCurrentProject() && normalizePath(path) !== _activePath) {
        if (!(await openFile(path))) return;
    }
    _editor.setPosition({ lineNumber: line, column });
    _editor.revealPositionInCenter({ lineNumber: line, column });
    // Defer focus to let the browser finish processing the iframe click
    setTimeout(() => _editor.focus(), 0);
}

// ## Diagnostics ###################################################

/**
 * Stores the diagnostics of the last compile and shows them on the models
 * of the files they are in. Diagnostics without a file go to the file that
 * was compiled (the main file, or the previewed file).
 * @param {Array<{path?: string|null}>} diagnostics
 */
export function setDiagnostics(diagnostics) {
    _diagnostics = Array.isArray(diagnostics) ? diagnostics : [];
    _diagnosticsRoot = getPreviewPath();
    applyMarkers();
}

/** Project-relative paths of the files the last compile reported errors in. */
export function getErrorPaths() {
    const main = _diagnosticsRoot ?? getMainPath();
    return new Set(
        _diagnostics
            .filter(d => d.severity === 'error')
            .map(d => d.path ?? main)
            .filter(Boolean),
    );
}

/** Diagnostics of the last compile located in `relPath`. */
export function diagnosticsFor(relPath) {
    const main = _diagnosticsRoot ?? getMainPath();
    return _diagnostics.filter(d => (d.path ?? main) === relPath);
}

function toMarker(d) {
    return {
        severity: d.severity === 'error'
            ? monaco.MarkerSeverity.Error
            : monaco.MarkerSeverity.Warning,
        message: d.hints?.length
            ? `${d.message}\n${t('diagnostic.hint', { hints: d.hints.join('\n') })}`
            : d.message,
        startLineNumber: d.line ?? 1,
        startColumn: d.column ?? 1,
        endLineNumber: d.end_line ?? d.line ?? 1,
        endColumn: d.end_column ?? (d.column != null ? d.column + 1 : 2),
    };
}

function applyMarkers() {
    if (!_editor) return;
    if (!getCurrentProject()) {
        const model = _editor.getModel();
        if (model) monaco.editor.setModelMarkers(model, 'typst', _diagnostics.map(toMarker));
        return;
    }
    for (const [path, { model }] of _files) {
        monaco.editor.setModelMarkers(model, 'typst', diagnosticsFor(path).map(toMarker));
    }
}

// ## Paths inserted in the active file ##############################

/**
 * Spelling of the project-relative `relPath` from the active file: Typst
 * resolves relative paths from the file they are written in, so a file in a
 * subfolder refers to project files with a root-absolute `/path`.
 * @param {string} relPath
 */
export function pathFromActiveFile(relPath) {
    const path = normalizePath(relPath);
    const active = _activePath ?? '';
    return active.includes('/') ? `/${path}` : path;
}
