/**
 * Toast notification system
 * Shows brief, non-blocking messages at the bottom-right of the screen
 */

let _container = null;

function getContainer() {
    if (!_container) {
        _container = document.getElementById('toast-container');
    }
    return _container;
}

/**
 * Show a toast notification
 * @param {'success'|'error'|'warning'|'info'} type
 * @param {string} message
 * @param {number} [duration=3500] ms before auto-dismiss
 */
export function showToast(type, message, duration = 3500) {
    const container = getContainer();
    if (!container) return;

    const toast = document.createElement('div');
    toast.className = `toast ${type}`;
    toast.textContent = message;

    container.appendChild(toast);

    const remove = () => {
        toast.classList.add('removing');
        toast.addEventListener('animationend', () => toast.remove(), { once: true });
    };

    const timer = setTimeout(remove, duration);
    toast.addEventListener('click', () => { clearTimeout(timer); remove(); });
}

/**
 * Shows an info toast that stays until `close()` is called, with a text that
 * `update()` replaces (a download progress, for example).
 * @param {string} message
 * @returns {{ update: (message: string) => void, close: () => void }}
 */
export function showProgressToast(message) {
    const container = getContainer();
    const toast = document.createElement('div');
    toast.className = 'toast info';
    toast.setAttribute('role', 'status');
    toast.textContent = message;
    container?.appendChild(toast);
    let closed = false;
    return {
        update(text) {
            if (!closed) toast.textContent = text;
        },
        close() {
            if (closed) return;
            closed = true;
            if (!toast.isConnected) return;
            toast.classList.add('removing');
            toast.addEventListener('animationend', () => toast.remove(), { once: true });
            // Without animations (reduced motion, tests) `animationend` never fires.
            setTimeout(() => toast.remove(), 1000);
        },
    };
}
