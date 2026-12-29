import { getCurrentProject } from "../project.js";

export function isMainSourceFile(relPath) {
  const proj = getCurrentProject();
  return !!proj && !!proj.typFile && relPath === proj.typFile && relPath.endsWith(".typ");
}

export function getParentDir(relPath) {
  const i = relPath.lastIndexOf("/");
  return i === -1 ? "" : relPath.slice(0, i);
}

/** Whether `path` can move into `folder`: not itself, one of its subfolders, or where it already is. */
export function canMoveInto(path, folder) {
  return folder !== path && !folder.startsWith(path + "/") && folder !== getParentDir(path);
}
