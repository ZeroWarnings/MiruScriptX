// Runs the programs of the playground, away from the page.
//
// A page cannot paint, scroll, or take a click while a program runs on its own
// thread, so a loop with no end froze the tab. Here it holds only this worker,
// and the page can end a worker at any moment.
//
// One message asks for one job, and one message answers it. The answer is a
// plain object, because a value of the WebAssembly module cannot leave here.

import init, {
  run,
  format,
  disassemble,
} from "./pkg/miruscriptx_playground.js";

const ACTIONS = { run, format, disassemble };

// Started once. A job that arrives before the module is ready waits for it.
const ready = init();

/** Do one job, and give what the page shows. */
function perform(action, program) {
  // Timed with the page's own clock and not with the language's: this is how
  // long the call took here, not something a program can observe about itself.
  const started = performance.now();
  const outcome = ACTIONS[action](program);
  const elapsed = performance.now() - started;
  const { ok, printed, text, diagnostics, exit_code } = outcome;
  outcome.free();
  return { ok, printed, text, diagnostics, exit_code, elapsed };
}

onmessage = async ({ data }) => {
  const { id, action, program } = data;
  try {
    await ready;
  } catch (error) {
    postMessage({ id, missing: String(error) });
    return;
  }
  try {
    postMessage({ id, outcome: perform(action, program) });
  } catch (error) {
    // The module stopped in the middle of its work, so nothing in it can be
    // trusted again. The page ends this worker and starts another one.
    postMessage({ id, broken: String(error) });
  }
};
