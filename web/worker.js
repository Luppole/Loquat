// Runs programs in the WebAssembly build of Loquat.
//
// This is a worker, so that an endless loop cannot freeze the page. The page
// stops a program by ending the worker.

const decoder = new TextDecoder();
const encoder = new TextEncoder();

/** How much output to collect before it is sent to the page. */
const BATCH = 16_384;

let pending = "";
let memory;

const text = (pointer, length) =>
  decoder.decode(new Uint8Array(memory.buffer, pointer, length));

function flush() {
  if (pending) postMessage({ type: "output", text: pending });
  pending = "";
}

const host = {
  write(pointer, length) {
    pending += text(pointer, length);
    if (pending.length > BATCH) flush();
  },
  error(pointer, length, start, end) {
    flush();
    postMessage({ type: "error", text: text(pointer, length), start, end });
  },
  now: () => performance.now(),
  random: () => Math.random(),
};

const loading = WebAssembly.instantiateStreaming(fetch("loquat.wasm"), { host });
loading.then(
  () => postMessage({ type: "ready" }),
  () => postMessage({ type: "broken", text: "The interpreter did not load. Reload the page to try again." }),
);

onmessage = async ({ data: { action, code } }) => {
  const { exports } = (await loading).instance;
  memory = exports.memory;
  const bytes = encoder.encode(code);
  const pointer = exports.alloc(bytes.length);
  new Uint8Array(memory.buffer, pointer, bytes.length).set(bytes);

  const start = performance.now();
  try {
    const ok = Boolean(exports[action](pointer, bytes.length));
    flush();
    postMessage({ type: "done", ok, time: performance.now() - start });
  } catch (error) {
    // The program used up the memory or the stack of the browser.
    flush();
    const reason =
      error instanceof RangeError
        ? "The program nests too deeply for this browser."
        : "The interpreter crashed. The program may have used up its memory.";
    postMessage({ type: "broken", text: reason });
  }
};
