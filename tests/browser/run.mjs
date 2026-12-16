// The browser smoke test (D-2286): runs examples that were built for `js` in a
// page of each headless browser and compares them with their goldens.
// `cargo xtask test-browsers` builds the examples and starts this file:
//
//     node run.mjs <site> <browser>...
//
// `<site>` is a directory with the builds and `tests.json`, a list of tests:
//
//     { name, module, script, args, env, stdin, stdout, stderr, status }
//
// `module` is the path of a module that exports `run` (§13.1), or with `script`
// the one that a page loads to start the program. The last three say what it
// must give. A browser is `chromium`, `firefox` or `webkit`.

import { createReadStream, readFileSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import * as playwright from "playwright";

/** How long one program may run. */
const TIMEOUT = 60_000;

const [, , site, ...browsers] = process.argv;
const tests = JSON.parse(readFileSync(join(site, "tests.json"), "utf8"));

const TYPES = { ".html": "text/html", ".mjs": "text/javascript", ".map": "application/json" };

/** A page that does nothing, for `run`. */
const EMPTY = "<!doctype html><title>Cheby</title>";
/** A page that starts a program the way a site does. */
const started = (module) => `${EMPTY}<script type="module" src="/${module}"></script>`;

const server = createServer((request, response) => {
  const url = new URL(request.url, "http://localhost");
  if (url.pathname === "/") {
    const script = url.search.slice(1);
    const page = script === "" ? EMPTY : started(script);
    response.writeHead(200, { "content-type": "text/html" }).end(page);
    return;
  }
  const file = join(site, normalize(decodeURIComponent(url.pathname)));
  if (statSync(file, { throwIfNoEntry: false })?.isFile() !== true) {
    response.writeHead(404).end();
    return;
  }
  response.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(response);
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const origin = `http://127.0.0.1:${server.address().port}`;

/** Runs in the page: what the program of `test` gives. */
const runInPage = async ({ module, args, env, stdin }) => {
  const { run } = await import(`/${module}`);
  let stdout = "";
  let stderr = "";
  const status = await run({
    stdout: (text) => {
      stdout += text;
    },
    stderr: (text) => {
      stderr += text;
    },
    stdin,
    args,
    env,
  });
  return { stdout, stderr, status };
};

const within = (promise) => {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`no result after ${TIMEOUT / 1000} s`)), TIMEOUT);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
};

/** Runs a test through `run`. Returns what differs, as lines. */
const viaRun = async (context, test) => {
  const page = await context.newPage();
  try {
    const errors = [];
    page.on("pageerror", (error) => errors.push(`error in the page: ${error.message}`));
    page.on("console", (message) => errors.push(`on the console: ${message.text()}`));
    await page.goto(`${origin}/`);
    const got = await within(page.evaluate(runInPage, test));
    for (const field of ["stdout", "stderr", "status"]) {
      if (got[field] !== test[field]) {
        errors.push(`${field} is`, String(got[field]), "instead of", String(test[field]));
      }
    }
    return errors;
  } catch (error) {
    return [String(error)];
  } finally {
    await page.close();
  }
};

/**
 * Runs a test by loading its module as a script, so that each line of standard
 * output is one call of `console.log` (D-2274). Returns what differs, as lines.
 */
const asScript = async (context, test) => {
  const page = await context.newPage();
  try {
    const lines = [];
    const errors = [];
    const wanted = test.stdout.split("\n").slice(0, -1);
    page.on("pageerror", (error) => errors.push(`error in the page: ${error.message}`));
    const finished = new Promise((resolve) => {
      page.on("console", (message) => {
        lines.push(message.text());
        if (lines.length >= wanted.length) resolve();
      });
    });
    await page.goto(`${origin}/?${test.module}`);
    await within(finished).catch((error) => errors.push(error.message));
    if (lines.join("\n") !== wanted.join("\n")) {
      errors.push("the console has", ...lines, "instead of", ...wanted);
    }
    return errors;
  } catch (error) {
    return [String(error)];
  } finally {
    await page.close();
  }
};

// The pages are on this machine, and Firefox would ask a proxy for them.
for (const name of Object.keys(process.env)) {
  if (/^(https?|all)_proxy$/i.test(name)) delete process.env[name];
}

let failed = 0;
const report = (name, errors) => {
  console.log(`${errors.length === 0 ? "ok   " : "FAIL "} ${name}`);
  for (const line of errors) console.log(`        ${line}`);
  if (errors.length > 0) failed += 1;
};

for (const name of browsers) {
  let browser;
  try {
    browser = await playwright[name].launch();
  } catch (error) {
    report(`${name} starts`, [String(error.message)]);
    continue;
  }
  const context = await browser.newContext();
  for (const test of tests) {
    report(`${name} ${test.name}`, await (test.script ? asScript : viaRun)(context, test));
  }
  await browser.close();
}
server.close();
console.log(`${failed} failed`);
process.exitCode = failed === 0 ? 0 : 1;
