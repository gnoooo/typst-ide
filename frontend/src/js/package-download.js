/**
 * Progress of the package downloads made by a compile.
 *
 * The first `#import "@preview/..."` of a package downloads it from Typst
 * Universe while the compile waits. The backend reports each download
 * (`package:download` events, see `set_download_observer`), shown here in a
 * toast that stays until the download ends. A failed download needs no
 * message of its own: the compile reports the error.
 */

import { t } from '../i18n/index.js';
import { showProgressToast } from './toast.js';

/** Open toasts by package (`@preview/name:version`). */
const _toasts = new Map();

/** `1.2 MB`, `340 KB`: the size of a download so far. */
export function formatBytes(bytes) {
    if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

/** Toast text of a download that received `received` bytes out of `total`. */
export function progressText(packageName, received, total) {
    if (total) {
        const percent = Math.min(100, Math.floor((received / total) * 100));
        return t('packages.download_percent', { package: packageName, percent });
    }
    return t('packages.download_size', { package: packageName, size: formatBytes(received) });
}

/**
 * Applies one `package:download` event.
 * @param {{ package: string, state: 'started'|'progress'|'done'|'failed', received?: number, total?: number|null }} event
 */
export function handleDownloadEvent(event) {
    const name = event?.package;
    if (!name) return;
    switch (event.state) {
        case 'started':
            _toasts.get(name)?.close();
            _toasts.set(name, showProgressToast(t('packages.download_started', { package: name })));
            break;
        case 'progress':
            _toasts.get(name)?.update(progressText(name, event.received ?? 0, event.total));
            break;
        case 'done':
        case 'failed':
            _toasts.get(name)?.close();
            _toasts.delete(name);
            break;
    }
}

/** Starts listening to the backend's download events. */
export function initPackageDownloads() {
    window.__TAURI__?.event?.listen('package:download', (event) => handleDownloadEvent(event.payload));
}
