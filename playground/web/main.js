// The script of the page. It wires the page to the WebAssembly module and does
// nothing else: every question about the language is answered by calling into
// Rust, so nothing here can disagree with what `miru` does on a terminal.
//
// The module is loaded two times. The one here colours the text and describes
// the examples. The one in `worker.js` does everything with a program that can
// take long, so the page stays alive while it works.

import init, {
  highlight,
  version,
  keywords,
  builtin_count,
  examples as exampleCards,
  example_names,
  example_source,
} from "./pkg/miruscriptx_playground.js";

const source = document.getElementById("source");
const highlighted = document.querySelector("#highlight code");
const gutter = document.getElementById("gutter");
const output = document.getElementById("output");
const reference = document.getElementById("reference");
const cards = document.getElementById("examples");
const filename = document.getElementById("filename");
const runButton = document.getElementById("run");
const stopButton = document.getElementById("stop");
const formatButton = document.getElementById("format");
const shareButton = document.getElementById("share");
const themeButton = document.getElementById("theme");
const outputTab = document.getElementById("tab-output");
const bytecodeTab = document.getElementById("tab-bytecode");
const referenceTab = document.getElementById("tab-reference");
const statusVersion = document.getElementById("status-version");
const statusExit = document.getElementById("status-exit");
const statusMs = document.getElementById("status-ms");
const statusLines = document.getElementById("status-lines");
const buildBadge = document.getElementById("build");

// Which tab is showing. Output and bytecode share one element, so this decides
// whether a run fills it with program output or with a disassembly.
let view = "output";

// Whether the editor holds a program from a link that nobody has run yet. The
// page shows such a program and waits: only the reader decides to run it.
let waiting = false;

/**
 * Repaint the layer behind the textarea, colouring it.
 *
 * The spans come from the real lexer, so what gets coloured as a keyword is
 * exactly what the language treats as one. Nothing here knows the grammar.
 *
 * Offsets are char indices, which is why the text is split into an array of
 * code points first: indexing a JavaScript string directly counts UTF-16 units,
 * and a single astral character would shift every span after it.
 *
 * The trailing newline matters: a <pre> collapses one at the end, so without it
 * the last line would sit half a line higher than the textarea's.
 */
function paint() {
  const text = source.value;
  const chars = Array.from(text);
  const fragment = document.createDocumentFragment();
  let at = 0;

  const plain = (upto) => {
    if (upto > at) {
      fragment.append(chars.slice(at, upto).join(""));
      at = upto;
    }
  };

  for (const span of highlight(text)) {
    // Defensive: the spans are sorted and disjoint, and a test in the Rust
    // crate keeps them that way, but skipping a stray overlap loses colour
    // whereas honouring one would duplicate text.
    if (span.start < at) continue;
    plain(span.start);
    const element = document.createElement("span");
    element.className = span.class;
    element.textContent = chars
      .slice(span.start, span.start + span.length)
      .join("");
    fragment.append(element);
    at = span.start + span.length;
  }
  plain(chars.length);
  fragment.append("\n");

  highlighted.replaceChildren(fragment);
  paintGutter();
}

/**
 * Number the lines beside the editor.
 *
 * Counted the way a reader counts: a trailing newline ends the last line
 * rather than starting an empty one, which is what `line_count` in the crate
 * does for the example cards. The two agree on purpose.
 */
function paintGutter() {
  const text = source.value;
  const count = text === "" ? 1 : text.replace(/\n$/, "").split("\n").length;
  let numbers = "";
  for (let line = 1; line <= count; line += 1) {
    numbers += `${line}\n`;
  }
  gutter.textContent = numbers;
  statusLines.textContent = `${count} ${count === 1 ? "line" : "lines"}`;
}

/** Keep the two layers behind the textarea scrolled to the same place. */
function syncScroll() {
  const pre = highlighted.parentElement;
  pre.scrollTop = source.scrollTop;
  pre.scrollLeft = source.scrollLeft;
  gutter.scrollTop = source.scrollTop;
}

/**
 * Show an outcome, marking an error so the styling can distinguish it.
 *
 * A program has two streams and may stop with a code. An error comes last, in
 * an element of its own: what the program printed before it is real output. A
 * program that exits 2 has no error, and is not painted as a crash.
 */
function show(outcome) {
  output.textContent = "";
  output.classList.remove("failed");

  const printed = outcome.ok ? outcome.text : outcome.printed;
  if (printed) {
    output.append(printed);
  }
  const notes = outcome.diagnostics ?? "";
  if (notes) {
    const stream = document.createElement("span");
    stream.className = "diagnostics";
    stream.textContent = notes;
    output.append(stream);
  }
  if (!outcome.ok) {
    const error = document.createElement("span");
    error.className = "error";
    error.textContent = outcome.text;
    output.append(error);
  }
  const code = outcome.exit_code ?? 0;
  if (outcome.ok && code !== 0) {
    const note = document.createElement("span");
    note.className = "exit";
    note.textContent = `\nthe program stopped with code ${code}\n`;
    output.append(note);
  }
  statusExit.textContent = outcome.ok ? `exit ${code}` : "failed";
}

// --- The worker -------------------------------------------------------------

/** How long a job can take before the page says that it is running. */
const PATIENCE_MS = 200;

let worker;
// The job that the worker does now, or null. Only one, because a new job makes
// the answer to the one before it worthless.
let job = null;
let jobs = 0;

function startWorker() {
  worker = new Worker(new URL("worker.js", import.meta.url), {
    type: "module",
  });
  worker.onmessage = ({ data }) => {
    if (job?.id !== data.id) {
      return;
    }
    const { done } = job;
    endJob();
    if (data.missing !== undefined) {
      failToStart(data.missing);
    } else if (data.broken !== undefined) {
      restartWorker();
      complain(
        "This program is too large for the playground.\n\n" +
          "A page has less memory for a program than a terminal has, so the " +
          "command line can still run it.\n\n" +
          data.broken,
      );
    } else {
      done(data.outcome);
    }
  };
  // The script of the worker, or the module it imports, did not load.
  worker.onerror = (event) => {
    endJob();
    failToStart(event.message || "The worker did not load.");
  };
}

function endJob() {
  clearTimeout(job?.timer);
  job = null;
  stopButton.disabled = true;
}

/** End the job that runs, if there is one. Gives whether there was one. */
function cancelJob() {
  if (!job) {
    return false;
  }
  endJob();
  // A program cannot be asked to stop, so its worker ends with it.
  restartWorker();
  return true;
}

function restartWorker() {
  worker.terminate();
  startWorker();
}

/** Give the worker a job, and call `done` with the outcome. */
function ask(action, program, done) {
  cancelJob();
  jobs += 1;
  job = { id: jobs, done };
  job.timer = setTimeout(() => {
    say("Running...", "running");
    stopButton.disabled = false;
  }, PATIENCE_MS);
  worker.postMessage({ id: job.id, action, program });
}

function stop() {
  if (cancelJob()) {
    say(
      "You stopped the program.\n\n" +
        "The page shows what a program prints when the program ends, so there " +
        "is nothing to show.",
      "stopped",
    );
    // The button that had the focus is disabled now.
    runButton.focus();
  }
}

/** Put a sentence of the page, and not of a program, into the output. */
function say(text, status) {
  output.textContent = text;
  output.classList.remove("failed", "bytecode");
  statusExit.textContent = status;
  statusMs.textContent = "";
}

function failToStart(reason) {
  say(`The playground failed to start.\n\n${reason}`, "failed");
  output.classList.add("failed");
}

/**
 * Run or disassemble the current program, depending on the visible tab.
 *
 * Disassembling is timed as a run is, because it is still work the page did and
 * the reader asked for.
 */
function evaluate() {
  const bytecode = view === "bytecode";
  ask(bytecode ? "disassemble" : "run", source.value, (outcome) => {
    show(outcome);
    output.classList.toggle("bytecode", bytecode);
    const { elapsed } = outcome;
    statusMs.textContent = `${elapsed.toFixed(elapsed < 10 ? 1 : 0)} ms`;
  });
}

/** Say that the program of a link is here and has not run. */
function invite() {
  say(
    "This program came from a link. It has not run.\n\n" +
      "Read it, then press Run.",
    "not run",
  );
}

/** Do what Run asks for, and show it. */
function runNow() {
  waiting = false;
  evaluateInView();
}

/** Evaluate, and leave the reference first if it is what is on show. */
function evaluateInView() {
  if (view === "reference") {
    showTab("output");
  }
  evaluate();
}

/** Put one of the three tabs on show. */
function showTab(next) {
  view = next;
  const tabs = {
    output: outputTab,
    bytecode: bytecodeTab,
    reference: referenceTab,
  };
  for (const [name, tab] of Object.entries(tabs)) {
    const on = name === next;
    tab.classList.toggle("active", on);
    tab.setAttribute("aria-selected", String(on));
  }

  const onReference = next === "reference";
  reference.hidden = !onReference;
  output.hidden = onReference;
}

/**
 * Answer a click on a tab.
 *
 * Reference is not a result, so it neither runs the program nor disturbs what
 * the last run said. Output and bytecode are two views of the same program and
 * re-evaluate, which is what makes switching to bytecode show the bytecode of
 * what is in the editor right now.
 */
function selectTab(next) {
  showTab(next);
  if (next === "output" && waiting) {
    // The answer to the tab before this one would write over the notice.
    cancelJob();
    invite();
  } else if (next !== "reference") {
    evaluate();
  }
}

/** Write the program in the canonical style, and show what it does. */
function reformat() {
  const program = source.value;
  ask("format", program, (formatted) => {
    if (!formatted.ok) {
      // A program that does not parse cannot be formatted. Show why rather
      // than silently doing nothing.
      showTab("output");
      output.classList.remove("bytecode");
      show(formatted);
      return;
    }
    // Somebody who typed in the meantime keeps what they typed.
    if (source.value === program) {
      source.value = formatted.text;
      paint();
    }
    if (waiting && view !== "bytecode") {
      showTab("output");
      invite();
    } else {
      evaluateInView();
    }
  });
}

function loadExample(name) {
  source.value = example_source(name);
  filename.textContent = `${name}.miru`;
  for (const card of cards.querySelectorAll(".card")) {
    card.classList.toggle("current", card.dataset.name === name);
  }
  // The example wins over whatever a shared link carried in, and clearing the
  // fragment stops the old program coming back on the next reload.
  clearFragment();
  paint();
  runNow();
}

/**
 * Build the example cards.
 *
 * The tag, the description, and the line count all come from the crate, so a
 * card cannot describe a program the repository does not have. The page only
 * decides how they are arranged.
 */
function buildCards() {
  const fragment = document.createDocumentFragment();
  for (const example of exampleCards()) {
    const card = document.createElement("button");
    card.type = "button";
    card.className = "card";
    card.dataset.name = example.name;

    const tag = document.createElement("span");
    tag.className = "card-tag";
    tag.textContent = example.tag;

    const name = document.createElement("span");
    name.className = "card-name";
    name.textContent = example.name;

    const about = document.createElement("span");
    about.className = "card-about";
    about.textContent = example.about;

    const lines = document.createElement("span");
    lines.className = "card-lines";
    lines.textContent = `${example.lines} lines`;

    card.append(tag, name, about, lines);
    card.addEventListener("click", () => loadExample(example.name));
    fragment.append(card);
  }

  const wiki = document.createElement("a");
  wiki.className = "card card-wiki";
  wiki.href = "https://github.com/ZeroWarnings/miruscriptx/tree/main/wiki";
  wiki.innerHTML =
    '<span class="card-tag">Keep going</span>' +
    '<span class="card-name">The wiki teaches the rest</span>' +
    '<span class="card-about">Eighteen short lessons, read in order.</span>' +
    '<span class="card-lines">18 lessons →</span>';
  fragment.append(wiki);

  cards.replaceChildren(fragment);
}

// --- The theme --------------------------------------------------------------
//
// The system's preference decides until somebody chooses, and then the choice
// is remembered. Setting the attribute in both directions is what lets a
// person read in light while their machine is in dark.

function currentlyDark() {
  const chosen = document.documentElement.dataset.theme;
  if (chosen) {
    return chosen === "dark";
  }
  return matchMedia("(prefers-color-scheme: dark)").matches;
}

function describeTheme() {
  themeButton.setAttribute(
    "aria-label",
    currentlyDark() ? "Switch to the light theme" : "Switch to the dark theme",
  );
}

function toggleTheme() {
  const next = currentlyDark() ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  try {
    localStorage.setItem("miru-theme", next);
  } catch {
    // Private browsing can refuse to store it. The page still changes; it just
    // will not remember, which is better than refusing to change at all.
  }
  describeTheme();
}

// --- Sharing ----------------------------------------------------------------
//
// The program goes in the URL fragment, which never leaves the browser: the
// server is not sent it and GitHub Pages keeps no record of it. A query string
// would be sent on every request, and a program is the writer's own text.
//
// Compressed before encoding, because base64 alone makes text a third larger
// and a URL has a practical ceiling. CompressionStream is a browser API, so
// this page still has no dependencies: everything under playground/web/ is
// hand-written HTML, CSS, and JavaScript and stays that way.

/** Roughly what a browser will carry. Beyond this a link is refused. */
const MAX_URL = 8000;

/**
 * The most bytes of program that a link carries. Share and the loading of a
 * link hold to the same number, so each link that Share makes can be opened.
 */
const MAX_PROGRAM = 200_000;

/** Base64url: the plain alphabet loses `+` and `/` to URL escaping. */
function toBase64Url(bytes) {
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary)
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replace(/=+$/, "");
}

function fromBase64Url(text) {
  const padded = text.replaceAll("-", "+").replaceAll("_", "/");
  const binary = atob(padded);
  return Uint8Array.from(binary, (character) => character.charCodeAt(0));
}

/** Join the pieces of a stream, and refuse one longer than `limit` bytes. */
async function collect(stream, limit) {
  const chunks = [];
  const reader = stream.getReader();
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.length;
    if (total > limit) {
      await reader.cancel();
      throw new Error("the text is too long");
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(total);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.length;
  }
  return bytes;
}

async function encodeProgram(bytes) {
  const stream = new Blob([bytes])
    .stream()
    .pipeThrough(new CompressionStream("deflate-raw"));
  return toBase64Url(await collect(stream, Infinity));
}

async function decodeProgram(encoded) {
  const bytes = fromBase64Url(encoded);
  const stream = new Blob([bytes])
    .stream()
    .pipeThrough(new DecompressionStream("deflate-raw"));
  return new TextDecoder().decode(await collect(stream, MAX_PROGRAM));
}

function clearFragment() {
  if (location.hash) {
    history.replaceState(null, "", location.pathname + location.search);
  }
}

/** Say what went wrong, and make sure the output is the pane on show. */
function complain(text) {
  // A program that still runs would write over this when it ends.
  cancelJob();
  showTab("output");
  say(text, "failed");
  output.classList.add("failed");
}

async function share() {
  // The UTF-8 bytes, not the string. `btoa` refuses a character above U+00FF,
  // so a program with an emoji in it would fail without this step.
  const bytes = new TextEncoder().encode(source.value);
  if (bytes.length > MAX_PROGRAM) {
    complain(
      `This program is too long to put in a link (${bytes.length} bytes, ` +
        `and ${MAX_PROGRAM} is the most a link carries).\n\n` +
        "Send the program itself instead.",
    );
    return;
  }

  let link;
  try {
    const encoded = await encodeProgram(bytes);
    link = `${location.origin}${location.pathname}#code=${encoded}`;
  } catch (error) {
    complain(`Could not make a link.\n\n${error}`);
    return;
  }

  // Refused rather than truncated. A link that quietly loses the end of a
  // program is worse than no link: whoever opens it sees a program that looks
  // whole and is not.
  if (link.length > MAX_URL) {
    complain(
      `This program is too long to put in a link (${link.length} characters, ` +
        `and about ${MAX_URL} is the most a link carries).\n\n` +
        "Send the program itself instead.",
    );
    return;
  }

  history.replaceState(null, "", link);
  try {
    await navigator.clipboard.writeText(link);
    shareButton.textContent = "Copied";
  } catch {
    // No clipboard permission, which some browsers withhold. The link is in
    // the address bar either way, so say that rather than failing.
    shareButton.textContent = "In the address bar";
  }
  setTimeout(() => {
    shareButton.textContent = "Share";
  }, 2000);
}

/**
 * Load a program from the fragment, if there is one, and do not run it.
 *
 * Gives whether one was loaded, so start-up knows to skip the first example.
 */
async function loadFromFragment() {
  const match = /^#code=(.+)$/.exec(location.hash);
  if (!match) {
    return false;
  }
  let program;
  try {
    if (location.hash.length > MAX_URL) {
      throw new Error("the link is too long");
    }
    program = await decodeProgram(match[1]);
  } catch {
    // A damaged fragment shows an empty editor and says so. Showing a partial
    // program as though it were whole is the one outcome to avoid.
    source.value = "";
    paint();
    complain(
      "This link is damaged or too long, so the program it carried could not " +
        "be read.",
    );
    return true;
  }
  source.value = program;
  filename.textContent = "shared.miru";
  paint();
  waiting = true;
  invite();
  return true;
}

/**
 * Fill the keyword chips and the number of builtins from the language.
 *
 * Nothing here is typed by hand: a list in this file was sixteen words behind
 * the language, and the number was twenty-one behind.
 */
function buildReference() {
  const fragment = document.createDocumentFragment();
  for (const word of keywords()) {
    const chip = document.createElement("span");
    chip.textContent = word;
    fragment.append(chip);
  }
  document.getElementById("keywords").replaceChildren(fragment);
  document.getElementById("builtin-count").textContent = builtin_count();
}

async function main() {
  await init();
  startWorker();

  const release = version();
  statusVersion.textContent = `miru ${release}`;
  buildBadge.textContent = `v${release} · wasm`;

  // A Mac says Cmd, everything else says Ctrl, and the status bar should tell
  // people which one their own machine wants.
  if (navigator.platform?.startsWith("Mac") || /Mac/.test(navigator.userAgent)) {
    document.getElementById("run-key").textContent = "⌘";
  }

  buildCards();
  buildReference();

  for (const control of [runButton, formatButton, shareButton]) {
    control.disabled = false;
  }

  source.addEventListener("input", paint);
  source.addEventListener("scroll", syncScroll);
  runButton.addEventListener("click", runNow);
  stopButton.addEventListener("click", stop);
  shareButton.addEventListener("click", share);
  themeButton.addEventListener("click", toggleTheme);
  outputTab.addEventListener("click", () => selectTab("output"));
  bytecodeTab.addEventListener("click", () => selectTab("bytecode"));
  referenceTab.addEventListener("click", () => selectTab("reference"));
  describeTheme();

  formatButton.addEventListener("click", reformat);

  // Ctrl-Enter and Cmd-Enter run, which is what every editor-shaped box on the
  // web has trained people to expect.
  source.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      runNow();
    }
  });

  // A shared link wins over the first example, which is the whole point of
  // opening one.
  if (!(await loadFromFragment())) {
    loadExample(example_names()[0]);
  }
}

main().catch(failToStart);
