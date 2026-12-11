/**
 * Pure keyboard shortcut predicates.
 *
 * Kept separate from shortcuts.js so they can be unit-tested without pulling in Monaco, the Tauri API or the DOM modules.
 */

/** True for Ctrl+E (Linux/Windows) or Cmd+E (macOS), without modifiers. */
export function isToggleConsoleShortcut(event) {
    if (!event || (!event.ctrlKey && !event.metaKey)) return false;
    if (event.shiftKey || event.altKey) return false;
    // `code` is layout-independent, `key` is a fallback for engines that do not expose KeyboardEvent.code (older WebKitGTK builds).
    return event.code === 'KeyE' || String(event.key ?? '').toLowerCase() === 'e';
}

/**
 * True for a text field outside the Monaco editor (notepad, modal prompts,
 * search boxes): global AltGr shortcuts must leave its characters alone.
 * Monaco's own hidden input is excluded, the editor keeps the shortcut.
 * @param {EventTarget|null} target
 */
export function isPlainTextField(target) {
    if (!target || typeof target.closest !== "function") return false;
    if (target.closest(".monaco-editor")) return false;
    const tag = target.tagName;
    return tag === "INPUT" || tag === "TEXTAREA" || target.isContentEditable === true;
}
