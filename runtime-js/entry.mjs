// Whether a bundle is the program that the host runs or a module that another
// one imports for its `run` (D-2254, D-2256). A directory build needs none of
// this: it has `main.mjs` for the one and `program.mjs` for the other.

import { $builtin, $isBrowser } from "./host.mjs";

/**
 * Whether the host started the module whose `import.meta` is `meta`.
 *
 * On Node and Bun it did when the module is the one that the command names. In
 * a browser it did when a `<script type="module" src>` of the page or a
 * worker's URL names it, and an `import` of it starts nothing.
 */
export const $isEntry = (meta) => {
  // Node 24.2 and Bun say it. Where they say no, the file may still be the
  // program of a process manager, which imports what `argv` names.
  if (meta.main === true) return true;
  if ($isBrowser) return isPageEntry(meta.url);
  const script = globalThis.process.argv[1];
  if (script === undefined) return false;
  try {
    const path = $builtin("fs").realpathSync(script);
    return $builtin("url").pathToFileURL(path).href === meta.url;
  } catch {
    return false;
  }
};

const isPageEntry = (url) => {
  const document = globalThis.document;
  if (document === undefined) return globalThis.location?.href === url;
  for (const script of document.scripts) {
    if (script.type === "module" && script.src === url) return true;
  }
  return false;
};
