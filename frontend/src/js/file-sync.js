/**
 * External-change detection for the file shown in the editor (the main file
 * or another project file, see workspace.js).
 *
 * Periodically checks a cheap change marker of the file (`file_stat`: size +
 * mtime, Rust side). Only when it moved is the file hashed (`file_hash`, FNV-1a
 * 32-bit, also Rust side) and compared with the hash of what the autosave last
 * wrote (`save_file` returns it, see `onSaved`). When the disk content differs
 * from our last known saved state (and from the editor), the file was modified
 * outside this IDE (e.g. in VSCode): two toolbar buttons appear letting the
 * user either save the editor content over the external changes or reload the
 * disk content.
 *
 * The editor buffer is only serialized and hashed in JS in that last, rare
 * case: polling a large document every 2 s used to do it unconditionally on
 * the UI thread.
 */

import { t } from '../i18n/index.js';
import { showConfirm } from './modal.js';
import { showToast } from './toast.js';
import { getEditor } from './editor.js';
import {
    discardPendingSave,
    getCurrentProject,
    isSaveInFlight,
    notifyFileWritten,
    notifySaveIndicator,
    onProjectChange,
    onSaved,
    setSaveConflictGuard,
    withoutAutosave,
} from './project.js';
import { hashText } from './file-hash.js';
import {
    getActiveFilePath,
    getActivePath,
    getSavedHash,
    onActiveFileChange,
} from './workspace.js';

const { invoke } = window.__TAURI__.core;

const POLL_INTERVAL_MS = 2000;

let _lastSavedHash = null;
/** `file_stat` marker of the file when it was last checked. */
let _lastStat = null;
/** A check is running (polls never overlap on a slow disk). */
let _checking = false;
/** Absolute path of the file whose external-change conflict is shown. */
let _conflictPath = null;

function buttons() {
    return {
        group: document.getElementById('file-sync-group'),
        save: document.getElementById('file-sync-save-btn'),
        reload: document.getElementById('file-sync-reload-btn'),
    };
}

/** Toggle visibility of the conflict buttons and their tooltips */
function setButtonsVisible(visible) {
    // While visible, the autosave must not overwrite the conflicted file
    // (see setSaveConflictGuard in project.js).
    _conflictPath = visible ? currentFilePath() : null;
    const { group, save, reload } = buttons();
    if (!group || !save || !reload) return;
    group.hidden = !visible;
    if (visible) {
        save.title = t('filesync.save_title');
        reload.title = t('filesync.reload_title');
    } else {
        save.title = '';
        reload.title = '';
    }
}

function currentFilePath() {
    if (!getCurrentProject()) return null;
    return getActiveFilePath();
}

/**
 * Poll:
 * - no project                 → hide buttons
 * - size + mtime unchanged     → nothing changed since the last check
 * - disk == lastSavedHash      → our own save → hide
 * - disk == editor             → saved up to date, update baseline, hide
 * - otherwise                  → external change → show buttons
 */
async function checkFileSync() {
    if (_checking) return;
    _checking = true;
    try {
        await _checkFileSync();
    } finally {
        _checking = false;
    }
}

async function _checkFileSync() {
    const path = currentFilePath();
    if (!path) {
        setButtonsVisible(false);
        return;
    }

    const editor = getEditor();
    if (!editor || !editor.getModel()) return;

    let stat;
    let diskHash;
    try {
        stat = await invoke('file_stat', { path });
        if (stat === _lastStat) return;
        diskHash = await invoke('file_hash', { path });
    } catch (_) {
        // File missing/unreadable on disk → cannot detect, hide
        _lastStat = null;
        setButtonsVisible(false);
        return;
    }
    // The project may have changed while awaiting. An autosave may also have
    // written the file without having reported its hash yet (`onSaved`):
    // decide on the next poll instead of flagging our own write.
    if (path !== currentFilePath() || isSaveInFlight()) return;
    _lastStat = stat;

    if (_lastSavedHash === null) {
        // First check of a freshly opened file: the editor was loaded from it.
        _lastSavedHash = diskHash;
    }

    if (diskHash === _lastSavedHash) {
        // Our own save (or nothing changed): not an external change
        setButtonsVisible(false);
        return;
    }

    // Rare path: the disk moved away from what we saved. It may still hold
    // exactly the editor content (written by another tool, or a save whose
    // hash we did not see), only then is the buffer hashed in JS.
    if (diskHash === hashText(editor.getValue())) {
        _lastSavedHash = diskHash;
        setButtonsVisible(false);
        return;
    }

    setButtonsVisible(true);
}

/** Save the editor content to disk, overwriting external changes */
async function handleSave() {
    const path = currentFilePath();
    const relPath = getActivePath();
    const editor = getEditor();
    if (!path || !editor) return;

    const hasLocalChanges = hashText(editor.getValue()) !== _lastSavedHash;
    if (hasLocalChanges) {
        const confirmed = await showConfirm({
            title: t('filesync.save_confirm_title'),
            message: t('filesync.save_confirm_message'),
            confirmLabel: t('modal.confirm'),
            cancelLabel: t('modal.cancel'),
        });
        if (!confirmed) return;
    }

    try {
        const content = editor.getValue();
        const hash = await invoke('save_file', { path, content });
        notifyFileWritten(relPath, hash);
        // Content typed during the write stays pending.
        if (editor.getValue() === content) {
            discardPendingSave(relPath);
            notifySaveIndicator(false);
        }
        showToast('success', t('filesync.saved'));
    } catch (err) {
        showToast('error', t('filesync.save_error', { error: err }));
    } finally {
        checkFileSync();
    }
}

/** Reload the editor from disk, discarding local unsaved changes */
async function handleReload() {
    const path = currentFilePath();
    const relPath = getActivePath();
    const editor = getEditor();
    if (!path || !editor) return;

    const hasLocalChanges = hashText(editor.getValue()) !== _lastSavedHash;
    if (hasLocalChanges) {
        const confirmed = await showConfirm({
            title: t('filesync.reload_confirm_title'),
            message: t('filesync.reload_confirm_message'),
            confirmLabel: t('modal.confirm'),
            cancelLabel: t('modal.cancel'),
        });
        if (!confirmed) return;
    }

    try {
        const content = await invoke('read_file', { path });
        // The autosave held back by the conflict would write the discarded
        // text over the external version.
        discardPendingSave(relPath);
        withoutAutosave(() => editor.setValue(content));
        notifyFileWritten(relPath, hashText(content));
        _lastStat = null;
        showToast('success', t('filesync.reloaded'));
    } catch (err) {
        showToast('error', t('filesync.reload_error', { error: err }));
    } finally {
        setButtonsVisible(false);
        checkFileSync();
    }
}

/**
 * Start the detection loop and register the buttons.
 * Call once after the editor has been created.
 */
export function initFileSync() {
    setButtonsVisible(false);
    setSaveConflictGuard((path) => path != null && path === _conflictPath);

    onSaved(({ path, hash }) => {
        if (path === currentFilePath()) _lastSavedHash = hash;
    });

    onProjectChange(() => {
        _lastSavedHash = null;
        _lastStat = null;
        // Recompute after the editor content has been set (next tick)
        setTimeout(checkFileSync, 0);
    });

    // Another file in the editor: compare the disk with what was last read
    // from / written to that file (an open file modified externally while
    // the editor showed another one is flagged when coming back to it).
    onActiveFileChange(() => {
        _lastSavedHash = getSavedHash(getActivePath());
        _lastStat = null;
        setButtonsVisible(false);
        setTimeout(checkFileSync, 0);
    });

    const { save, reload } = buttons();
    save?.addEventListener('click', () => handleSave());
    reload?.addEventListener('click', () => handleReload());

    setInterval(checkFileSync, POLL_INTERVAL_MS);
    window.addEventListener('focus', checkFileSync);
    checkFileSync();
}
