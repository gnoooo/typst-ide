/**
 * Project management module
 *
 * Handles creating and opening Typst projects via Tauri commands,
 * saving to disk, and exposing the current project state to the app
 */

import { t } from '../i18n/index.js'
import { showToast } from './toast.js';
import { showPrompt } from './modal.js';

const { invoke } = window.__TAURI__.core;

// ## Current project state ########################################

/**
 * `typFile` is the project's main file (project-relative): the one compiled
 * and exported. The editor may show another file of the project (see
 * workspace.js), the autosave then writes that file.
 * @type {{ name: string, path: string, typFile: string } | null}
 */
let currentProject = null;

/** Listeners called when a project is loaded/changed */
const onChangeListeners = [];

export function onProjectChange(fn) {
    onChangeListeners.push(fn);
}

function notifyChange() {
    onChangeListeners.forEach(fn => fn(currentProject));
}

/** Listeners called after the autosave wrote a file: `fn({ path, hash })`. */
const onSavedListeners = [];

/**
 * Registers `fn({ path, hash })`, called after every successful autosave with
 * the FNV-1a hash of the written content (computed by `save_file` in Rust).
 */
export function onSaved(fn) {
    onSavedListeners.push(fn);
}

/**
 * Reports that the app itself wrote `relPath` (a project-wide replace) with
 * content of FNV-1a hash `hash`, like an autosave: the external change
 * detection must not take this write for someone else's.
 * @param {string} relPath - Project-relative path
 * @param {string} hash
 */
export function notifyFileWritten(relPath, hash) {
    if (!currentProject) return;
    const path = `${currentProject.path}/${relPath}`;
    onSavedListeners.forEach(fn => fn({ path, hash }));
}

/** Whether an autosave is being written right now. */
export function isSaveInFlight() {
    return _inFlightSave !== null;
}

export function getCurrentProject() {
    return currentProject;
}

/** Content autosaved while no project was open, or null when there is none. */
export async function readDraft() {
    try {
        return await invoke('read_file', { path: await draftFilePath() });
    } catch {
        return null; // read_file rejects while the draft file doesn't exist yet
    }
}

// ## History #######################################################

// function addToHistory(project) {
//     projectHistory = projectHistory.filter(p => p.path !== project.path);
//     projectHistory.unshift({ name: project.name, path: project.path, lastOpened: new Date().toISOString() });
//     if (projectHistory.length > 20) projectHistory.length = 20;
//     localStorage.setItem('project-history', JSON.stringify(projectHistory));
// }

// ## Save ##########################################################

let saveTimer = null;
let pendingSave = false;
/** @type {(() => string)|null} */
let _pendingContentGetter = null;
/** Project-relative file the pending content belongs to (null: main file). */
let _pendingPath = null;
/**
 * Bumped by every `scheduleAutosave`. A save only clears the pending state it
 * wrote: content typed while it was in flight stays pending (and is written
 * by the next debounce) instead of being dropped as "already saved".
 */
let _saveSeq = 0;
/** Promise of the save currently in flight, so a flush can wait for it. */
let _inFlightSave = null;
/** Error of the last failed save, reported when a flush blocks a switch. */
let _lastSaveError = null;

/**
 * Set by file-sync.js: `(absolutePath) => boolean`, true while an external
 * change conflict is shown for that file. The autosave then keeps the content
 * pending instead of overwriting the external edits. Passed as a callback
 * because file-sync already imports this module (no import cycle).
 * @type {((path: string) => boolean)|null}
 */
let _saveConflictGuard = null;
/** Set while the editor content is replaced by what is already on disk. */
let _autosaveSuppressed = false;

/**
 * Runs `fn` (which replaces the editor content with the disk content, e.g.
 * "Reload from disk") without scheduling an autosave: the change listener
 * fires synchronously inside `setValue`, and rewriting identical content
 * would only mark the file unsaved for 800 ms.
 */
export function withoutAutosave(fn) {
    _autosaveSuppressed = true;
    try {
        return fn();
    } finally {
        _autosaveSuppressed = false;
    }
}

/** The last save was held back by an external change conflict. */
let _blockedByConflict = false;

/** True while the pending save is held back by an external change conflict. */
export function isSaveBlockedByConflict() {
    return _blockedByConflict;
}

export function setSaveConflictGuard(fn) {
    _saveConflictGuard = fn;
}

/**
 * Schedule an autosave (debounced, 800 ms).
 * Accepts a getter function instead of the content string so that
 * editor.getValue() is deferred to when the debounce actually fires.
 * This prevents a full-buffer serialization on every keystroke.
 *
 * `relPath` is the project file the content belongs to (the main file when
 * omitted), captured now: switching files before the debounce fires never
 * writes one file's content into another. The editor flushes before
 * switching files anyway (see workspace.js); if content of another file is
 * still pending here, it is written right away instead of being replaced.
 * @param {(() => string)|string} contentOrGetter - Content getter or content string
 * @param {string|null} [relPath] - Project-relative file (null: main file)
 */
export function scheduleAutosave(contentOrGetter, relPath = null) {
    if (_autosaveSuppressed) return;
    notifySaveIndicator(true);
    if (pendingSave && _pendingPath !== relPath) {
        clearTimeout(saveTimer);
        const previous = _pendingContentGetter?.();
        const previousPath = _pendingPath;
        _pendingContentGetter = null;
        if (previous != null) flushSave(previous, previousPath);
    }
    pendingSave = true;
    _saveSeq++;
    _pendingPath = relPath;
    _pendingContentGetter = typeof contentOrGetter === 'function'
        ? contentOrGetter
        : () => contentOrGetter;
    clearTimeout(saveTimer);
    saveTimer = setTimeout(firePendingSave, 800);
}

/** Debounce end: writes the pending content, unless a rename holds it. */
function firePendingSave() {
    if (_holdDepth > 0) {
        _firedWhileHeld = true;
        return;
    }
    const content = _pendingContentGetter?.();
    _pendingContentGetter = null;
    if (content != null) flushSave(content, _pendingPath);
}

/** Depth of `withAutosaveHeld` calls in progress. */
let _holdDepth = 0;
/** The debounce ended while held: the save runs when the hold ends. */
let _firedWhileHeld = false;

/**
 * Runs `fn` (a rename or move on disk) with the autosave held back: content
 * typed meanwhile stays pending instead of being written to the old path
 * (which would recreate the file the rename just moved). The pending path is
 * retargeted by `retargetPendingSave`, then the held save runs.
 * @template T
 * @param {() => Promise<T>} fn
 * @returns {Promise<T>}
 */
export async function withAutosaveHeld(fn) {
    _holdDepth++;
    try {
        return await fn();
    } finally {
        _holdDepth--;
        if (_holdDepth === 0 && _firedWhileHeld) {
            _firedWhileHeld = false;
            if (pendingSave) firePendingSave();
        }
    }
}

/**
 * Moves the pending autosave along with a rename or move.
 * @param {Record<string, string>} map - old → new project-relative paths
 */
export function retargetPendingSave(map) {
    if (_pendingPath == null) return;
    for (const [oldPath, newPath] of Object.entries(map)) {
        if (_pendingPath === oldPath) {
            _pendingPath = newPath;
            return;
        }
        if (_pendingPath.startsWith(oldPath + '/')) {
            _pendingPath = newPath + _pendingPath.slice(oldPath.length);
            return;
        }
    }
}

/**
 * Drops the pending autosave of `relPath` (a file that was just deleted:
 * writing it would bring it back). Other files' pending content is kept.
 * @param {string} relPath - Project-relative path, or folder prefix
 */
export function discardPendingSave(relPath) {
    if (!pendingSave || _pendingPath == null) return;
    if (_pendingPath !== relPath && !_pendingPath.startsWith(relPath + '/')) return;
    clearTimeout(saveTimer);
    _pendingContentGetter = null;
    pendingSave = false;
    notifySaveIndicator(false);
}

/**
 * Save immediately whatever the debounce hasn't written yet.
 * Used before switching project, before a page reload and on pagehide,
 * so the last ~800 ms of typing always reach the disk.
 * @returns {Promise<boolean>} false when the pending content could not be written
 */
export async function flushPendingSave() {
    // The debounce may have fired just before the caller asked to switch: its
    // save is already in flight and must finish (against the still-anchored
    // project) before we report the flush as done.
    if (_inFlightSave) await _inFlightSave;
    if (!pendingSave) return true;
    clearTimeout(saveTimer);
    const content = _pendingContentGetter?.();
    _pendingContentGetter = null;
    // Nothing left to write: the in-flight save we just awaited already owned
    // the content, so its failure is not retryable here. Report the flush as
    // incomplete rather than letting the caller switch roots under it.
    if (content == null) return false;
    const ok = await flushSave(content, _pendingPath);
    // Every caller (file switch, rename, project switch) stops here: say why.
    if (!ok && _blockedByConflict) showToast('warning', t('filesync.resolve_first'));
    return ok;
}

// Best-effort save when the window is closed/reloaded: the invoke races the
// webview teardown and may not complete, but it's free to try.
window.addEventListener('pagehide', () => { flushPendingSave(); });

// Main window: hold the close request until the pending save reaches the disk
// (pagehide alone cannot await it). A failing flush must not trap the user.
const _win = window.__TAURI__?.window?.getCurrentWindow?.();
if (_win?.label === 'main') {
    _win.onCloseRequested(async (e) => {
        e.preventDefault();
        try {
            if (!(await flushPendingSave())) console.warn('Pending save failed on close; closing anyway.');
        } catch (err) {
            console.error('Flush on close failed:', err);
        } finally {
            await _win.destroy();
        }
    });
}

/**
 * Path of the persistent scratch draft, written by the autosave while no project is open (restored by readDraft at startup).
 * app-data is already a whitelisted FS root (allowed_roots), so save_file/read_file accept it.
 */
async function draftFilePath() {
    // No caching: one path call per flush (~800 ms apart) is negligible, and a
    // failure must not become a poisoned cached promise.
    const dir = await window.__TAURI__.path.appDataDir();
    return `${dir}/draft.typ`;
}

/**
 * Starts a save and tracks it so `flushPendingSave` can wait for it.
 * @returns {Promise<boolean>} whether the content reached the disk
 */
function flushSave(content, relPath = null) {
    if (!pendingSave) return Promise.resolve(true);
    const run = saveNow(content, relPath, _saveSeq);
    _inFlightSave = run;
    const clear = () => { if (_inFlightSave === run) _inFlightSave = null; };
    run.then(clear, clear);
    return run;
}

async function saveNow(content, relPath, seq) {
    const proj = currentProject;
    try {
        // Without a project the scratch content goes to {app-data}/draft.typ instead.
        const filePath = proj ? `${proj.path}/${relPath ?? proj.typFile}` : await draftFilePath();
        // External change conflict shown for this file: never overwrite it.
        // Keep the content pending until the user chooses Save or Reload.
        if (_saveConflictGuard?.(filePath)) {
            _blockedByConflict = true;
            if (_pendingContentGetter == null) {
                _pendingContentGetter = () => content;
                _pendingPath = relPath;
            }
            return false;
        }
        _blockedByConflict = false;
        const hash = await invoke('save_file', { path: filePath, content });
        if (typeof hash === 'string') {
            onSavedListeners.forEach(fn => fn({ path: filePath, hash }));
        }
        // Don't clear a pendingSave scheduled by a newer project while this stale save for the previous one was in flight,
        // nor content typed meanwhile (a newer `scheduleAutosave`): the next debounce writes it.
        if ((proj ? currentProject === proj : currentProject === null) && seq === _saveSeq) {
            pendingSave = false;
            notifySaveIndicator(false);
        }
        return true;
    } catch (err) {
        _lastSaveError = err;
        if (proj) showToast('error', t('project.save_error', { error: err }));
        // Retry on next keystroke via scheduleAutosave (which restarts the debounce).
        // The unsaved indicator stays "unsaved" because pendingSave is still true.
        // A failed draft save stays silent: the content is still in the editor buffer.
        // Keep the failed content available for a later flush (project switch,
        // pagehide): dropping the getter here would lose it silently. Only when
        // no newer edit is already pending, otherwise the newer content wins.
        if ((proj ? currentProject === proj : currentProject === null) && _pendingContentGetter == null) {
            _pendingContentGetter = () => content;
            _pendingPath = relPath;
        }
        return false;
    }
}

// ## Save-indicator ################################################
export function unsavedBtnUpdate() {
    // Blink unsaved indicator if the project isn't saved yet
    if (getCurrentProject() === null){
        document.getElementById('unsaved-btn')?.classList.remove('_unsaved-btn-none');
    } else {
        document.getElementById('unsaved-btn')?.classList.add('_unsaved-btn-none');
    }
}


// ## Open indicator ################################################
export function openProjectBtnUpdate() {
    // Blink unsaved indicator if the project isn't saved yet
    const btn = document.getElementById('open-project-btn');
    if (!btn) return;
    if (getCurrentProject() === null){
        // document.getElementById('open-project-btn')?.classList.remove('_open-project-btn-none');
        btn.classList.add("_open-project-blinking");
    } else {
        // document.getElementById('open-project-btn')?.classList.add('_open-project-btn-none');
        btn.classList.remove("_open-project-blinking");
    }
}



let _indicator = null;

function getSaveIndicator() {
    if (!_indicator) _indicator = document.getElementById('save-indicator');
    return _indicator;
}

export function notifySaveIndicator(unsaved) {
    const el = getSaveIndicator();
    if (!el) return;
    if (unsaved) {
        el.textContent = '●';
        el.classList.add('unsaved');
        el.title = t('toolbar.unsaved');
    } else {
        el.textContent = '✓';
        el.classList.remove('unsaved');
        el.title = t('toolbar.saved');
    }
}

// ## Internal: load a project into the app ########################

/**
 * Flushes the pending autosave before a project switch. A failed scratch-draft
 * save is silent while typing (no toast), so say why the switch is refused
 * instead of doing nothing visible.
 */
async function flushBeforeSwitch() {
    if (await flushPendingSave()) return true;
    if (!currentProject && !_blockedByConflict) showToast('error', t('project.save_error', { error: _lastSaveError ?? '' }));
    return false;
}

/**
 * @param {{ name, path, typ_file, content }} info
 * @param {(content: string) => void} setEditorContent
 * @returns {Promise<boolean>} whether the project was actually switched
 */
async function loadProject(info, setEditorContent) {
    // Write the previous project's pending autosave first: the editor still
    // holds its content and `flushSave` must capture the old `currentProject`.
    // Abort the switch when that save failed: the backend root must not change
    // while the old project still has unwritten content, otherwise the editor
    // would be swapped and the edits lost. `flushSave` already reported the
    // error and kept the content pending for the next retry.
    if (!(await flushBeforeSwitch())) return false;
    // Anchor the new project only now: the backend allows writes only inside
    // the anchored root, so switching it before the flush above would make the
    // pending save of the OLD project fail. `activate_project` re-validates
    // the picker grant server-side; if it fails, keep the old project active
    // (its save already succeeded) instead of showing the new content.
    try {
        await invoke('activate_project', { dirPath: info.path });
    } catch (err) {
        showToast('error', t('project.open_error', { error: err }));
        return false;
    }
    // Previous state was project-less: drop the scratch draft once its content has either moved into the
    // new project (createNewProject seeds it with the editor content) or been replaced by opening one,
    // otherwise it would resurrect on the next project-less startup. Done only after a successful
    // activation, so a failed switch keeps the draft for the next startup.
    if (!currentProject) {
        try {
            await invoke('save_file', { path: await draftFilePath(), content: '' });
        } catch {
            /* best-effort: a leftover draft would only resurface as the next startup's restore */
        }
    }
    currentProject = { name: info.name, path: info.path, typFile: info.typ_file };
    sessionStorage.removeItem("pdf-export-path");
    // addToHistory(currentProject);

    notifySaveIndicator(false);

    setEditorContent(info.content);
    notifyChange();
    unsavedBtnUpdate();
    openProjectBtnUpdate();
    return true;
}

// ## Public API ####################################################

const INVALID_NAME = /[<>:"/\\|?*]/;
function validateName(v) {
    return INVALID_NAME.test(v)
        ? t('project.name_invalid')
        : true;
}

/**
 * Create a new project: ask for a name, pick a folder, create dir + main.typ
 * @param {(content: string) => void} setEditorContent
 * @param {string|null} [content] - Content of main.typ. By default the scratch
 *   draft when no project is open (loading a project empties the draft).
 */
export async function createNewProject(setEditorContent, content = null) {
    const name = await showPrompt({
        title: t('project.new_title'),
        label: t('project.name_label'),
        placeholder: t('project.name_placeholder'),
        validate: validateName,
    });
    if (!name) return;

    const basePath = await invoke('open_folder_dialog');
    if (!basePath) return;

    // Before anything is created: a refused switch must not leave a project behind.
    if (!(await flushBeforeSwitch())) return;
    content ??= (currentProject ? null : await readDraft()) ?? '';

    try {
        const projectPath = await invoke('create_project', { name, basePath, content });
        const switched = await loadProject(
            { name, path: projectPath, typ_file: 'main.typ', content: content },
            setEditorContent,
        );
        // loadProject already reported the activation error and kept the old
        // project active: do not claim the new one was created/opened.
        if (switched) showToast('success', t('project.created', { name }));
    } catch (err) {
        showToast('error', t('project.create_error', { error: err }));
    }
}

/**
 * Open an existing project by picking a folder
 * @param {(content: string) => void} setEditorContent
 */
export async function openProject(setEditorContent) {
    const dirPath = await invoke('open_folder_dialog');
    if (!dirPath) return;

    try {
        const info = await invoke('open_project', { dirPath });
        const switched = await loadProject(info, setEditorContent);
        if (switched) showToast('success', t('project.opened', { name: info.name }));
    } catch (err) {
        showToast('error', t('project.open_error', { error: err }));
    }
}

/**
 * Open the project of a known folder (history, command line).
 * @param {string} dirPath
 * @param {(content: string) => void} setEditorContent
 * @param {string | null} [typFile] main file (a `.typ` file of the folder), chosen by the backend when absent
 * @returns {Promise<boolean>} whether the project was opened
 */
export async function openProjectFromPath(dirPath, setEditorContent, typFile = null) {
    try {
        const info = await invoke('open_project', { dirPath, typFile });
        if (!(await loadProject(info, setEditorContent))) return false;
        showToast('success', t('project.opened', { name: info.name }));
        return true;
    } catch (err) {
        showToast('error', t('project.open_error_path', { path: dirPath, error: err }));
        return false;
    }
}

/**
 * Open the project given on the command line (a `.typ` file double-clicked in
 * the file manager, or a folder), if any. The backend hands it out once, so a
 * reload of the window does not open it again.
 * @param {(content: string) => void} setEditorContent
 * @returns {Promise<boolean>} whether a project was opened
 */
export async function openLaunchProject(setEditorContent) {
    let launch = null;
    try {
        launch = await invoke('take_launch_project');
    } catch (err) {
        console.warn('[launch] cannot read the command line project', err);
    }
    if (!launch) return false;
    return openProjectFromPath(launch.dir, setEditorContent, launch.typ_file ?? null);
}
