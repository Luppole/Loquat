import { AnsiWriter } from "./ansi.js";
import { highlight } from "./highlight.js";

const $ = (id) => document.getElementById(id);
const editor = $("code");
const colored = $("colored");
const gutter = $("gutter");
const output = $("output");
const bytecode = $("bytecode");
const runButton = $("run");
const status = $("status");

/** More output than this slows the page down. */
const MAX_OUTPUT = 400_000;
const STORAGE_KEY = "loquat.code";

// --- Editor ---

/** The line that an error points at, or 0. */
let errorLine = 0;

function lineAt(offset) {
  return editor.value.slice(0, offset).split("\n").length;
}

function render() {
  // The extra line break keeps the last line visible when it is empty.
  highlight(colored, `${editor.value}\n`);
  const count = editor.value.split("\n").length;
  const current = lineAt(editor.selectionStart);
  const numbers = [];
  for (let line = 1; line <= count; line += 1) {
    const number = document.createElement("div");
    number.textContent = line;
    number.classList.toggle("current", line === current);
    number.classList.toggle("error", line === errorLine);
    numbers.push(number);
  }
  gutter.replaceChildren(...numbers);
  markLine("mark-current", current);
  markLine("mark-error", errorLine);
}

/** Moves one of the bars behind the code to a line. Line 0 hides it. */
function markLine(id, line) {
  $(id).hidden = line === 0;
  $(id).style.setProperty("--line", line - 1);
}

function codeChanged() {
  errorLine = 0;
  render();
  try {
    localStorage.setItem(STORAGE_KEY, editor.value);
  } catch {
    // Private windows may refuse storage. The code then lasts until the page closes.
  }
  scheduleBytecode();
}

/** Replaces the selection in a way that undo can reverse. */
function insert(text) {
  document.execCommand("insertText", false, text);
}

function indent(outdent) {
  const { value, selectionStart: from, selectionEnd: to } = editor;
  if (from === to && !outdent) {
    insert("    ");
    return;
  }
  const start = value.lastIndexOf("\n", from - 1) + 1;
  const lines = value.slice(start, to).split("\n");
  const changed = lines.map((l) => (outdent ? l.replace(/^ {1,4}/, "") : l && `    ${l}`));
  editor.setSelectionRange(start, to);
  insert(changed.join("\n"));
  const end = start + changed.join("\n").length;
  if (from === to) editor.setSelectionRange(end, end);
  else editor.setSelectionRange(start, end);
}

function breakLine() {
  const { value, selectionStart: at } = editor;
  const line = value.slice(value.lastIndexOf("\n", at - 1) + 1, at);
  const indentation = line.match(/^ */)[0];
  const opens = /[{[(]\s*$/.test(line);
  insert(`\n${indentation}${opens ? "    " : ""}`);
  if (opens && /^[}\])]/.test(value.slice(at))) {
    const middle = editor.selectionStart;
    insert(`\n${indentation}`);
    editor.setSelectionRange(middle, middle);
  }
}

// Escape hands the Tab key back, so that keyboard users can leave the editor.
let tabLeaves = false;

editor.addEventListener("keydown", (event) => {
  if (event.key === "Tab" && !tabLeaves && !event.ctrlKey && !event.metaKey && !event.altKey) {
    event.preventDefault();
    indent(event.shiftKey);
  } else if (event.key === "Enter" && !event.ctrlKey && !event.metaKey && !event.isComposing) {
    event.preventDefault();
    breakLine();
  } else if (event.key === "}" && /(^|\n) {4,}$/.test(editor.value.slice(0, editor.selectionStart))) {
    event.preventDefault();
    const at = editor.selectionStart;
    if (at === editor.selectionEnd) editor.setSelectionRange(at - 4, at);
    insert("}");
  }
  if (event.key !== "Shift") tabLeaves = event.key === "Escape";
});
editor.addEventListener("input", codeChanged);
document.addEventListener("selectionchange", () => {
  if (document.activeElement !== editor) return;
  const line = lineAt(editor.selectionStart);
  gutter.querySelector(".current")?.classList.remove("current");
  gutter.children[line - 1]?.classList.add("current");
  markLine("mark-current", line);
  showInstructionsOf(line);
});

// --- Running ---

let worker;
/** What the worker is doing: "run", "disassemble", "format" or nothing. */
let job = null;
let writer = new AnsiWriter();
let printed = 0;
let disassembly = "";
let formatted = "";

function startWorker() {
  worker?.terminate();
  worker = new Worker("worker.js");
  worker.onmessage = ({ data }) => receive(data);
  job = null;
}

function send(action) {
  job = action;
  worker.postMessage({ action, code: editor.value });
}

function setRunning(running) {
  runButton.textContent = running ? "Stop" : "Run";
  runButton.classList.toggle("running", running);
}

function run() {
  // Free the worker if it is still busy with the bytecode.
  if (job) startWorker();
  output.replaceChildren();
  writer = new AnsiWriter();
  printed = 0;
  errorLine = 0;
  render();
  status.textContent = "Running";
  setRunning(true);
  showTab("output");
  send("run");
}

function stop() {
  startWorker();
  setRunning(false);
  status.textContent = "Stopped";
}

function format() {
  if (job === "run") stop();
  else if (job) startWorker();
  formatted = "";
  send("format");
}

function receiveFormatted(message) {
  if (message.type === "output") formatted += message.text;
  if (message.type === "error" || message.type === "broken") {
    output.replaceChildren();
    showTab("output");
    showError(message);
    status.textContent = "Not formatted";
  }
  if (message.type === "broken") startWorker();
  if (message.type !== "done") return;
  job = null;
  if (message.ok) {
    replaceCode(formatted);
    status.textContent = "Formatted";
  }
  scheduleBytecode();
}

/** Replaces all code in a way that undo can reverse, and keeps the cursor on its line. */
function replaceCode(code) {
  if (code === editor.value) return;
  const line = lineAt(editor.selectionStart);
  editor.focus();
  editor.select();
  insert(code);
  const at = code.split("\n").slice(0, line - 1).join("\n").length + (line > 1 ? 1 : 0);
  editor.setSelectionRange(at, at);
}

/** Shows an error, and marks its line if it is in this program. */
function showError(message) {
  addError(message.text);
  if (message.type !== "error" || !message.text.includes("playground.loq")) return;
  const bytes = new TextEncoder().encode(editor.value).slice(0, message.start);
  errorLine = new TextDecoder().decode(bytes).split("\n").length;
  render();
}

function addError(text) {
  const box = document.createElement("div");
  box.className = "failure";
  box.textContent = text.trimEnd();
  output.append(box);
}

function receive(message) {
  if (job === "disassemble") {
    receiveBytecode(message);
    return;
  }
  if (job === "format") {
    receiveFormatted(message);
    return;
  }
  switch (message.type) {
    case "output":
      printed += message.text.length;
      writer.write(output, message.text);
      if (printed > MAX_OUTPUT) {
        stop();
        addError("Stopped, because the program prints too much to show here.");
      }
      break;
    case "error":
      showError(message);
      break;
    case "broken":
      addError(message.text);
      setRunning(false);
      status.textContent = "Failed";
      startWorker();
      break;
    case "done":
      job = null;
      setRunning(false);
      status.textContent = `${message.ok ? "Finished" : "Failed"} in ${duration(message.time)}`;
      if (!output.hasChildNodes()) {
        const note = document.createElement("p");
        note.className = "note";
        note.textContent = "The program printed nothing. Use print to show a value.";
        output.append(note);
      }
      scheduleBytecode();
      break;
  }
}

function duration(ms) {
  if (ms < 10) return `${ms.toFixed(1)} ms`;
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(2)} s`;
}

// --- Bytecode ---

let timer;
let stale = true;

function scheduleBytecode() {
  stale = true;
  clearTimeout(timer);
  timer = setTimeout(updateBytecode, 200);
}

function updateBytecode() {
  if (!stale || bytecode.hidden || job === "run") return;
  if (job) startWorker();
  stale = false;
  disassembly = "";
  send("disassemble");
}

function receiveBytecode(message) {
  if (message.type === "output") disassembly += message.text;
  if (message.type === "error" || message.type === "broken") disassembly = null;
  if (message.type === "broken") startWorker();
  if (message.type !== "done") {
    if (disassembly !== null) return;
    const note = document.createElement("p");
    note.className = "note";
    note.textContent = "The program has a mistake, so there is no bytecode. Run it to see what is wrong.";
    bytecode.replaceChildren(note);
    return;
  }
  job = null;
  if (disassembly) showBytecode(disassembly);
}

function showBytecode(text) {
  const nodes = document.createDocumentFragment();
  let line = 0;
  for (const row of text.trimEnd().split("\n")) {
    const title = row.match(/^== (.*) \((.*)\) ==$/);
    if (title) {
      const heading = document.createElement("h3");
      const details = document.createElement("span");
      heading.textContent = title[1];
      details.textContent = title[2];
      heading.append(details);
      nodes.append(heading);
      continue;
    }
    const instruction = row.match(/^(\d+) +(\d+|\|)  (\w+)(.*)$/);
    if (!instruction) {
      if (row) nodes.append(Object.assign(document.createElement("p"), { className: "note", textContent: row.trim() }));
      continue;
    }
    const [, index, shownLine, name, rest] = instruction;
    if (shownLine !== "|") line = Number(shownLine);
    const element = document.createElement("div");
    element.className = "instruction";
    element.dataset.line = line;
    for (const [kind, content] of [["index", index], ["line", shownLine === "|" ? "" : shownLine], ["name", name], ["operand", rest.trim()]]) {
      const cell = document.createElement("span");
      cell.className = kind;
      cell.textContent = content;
      element.append(cell);
    }
    nodes.append(element);
  }
  bytecode.replaceChildren(nodes);
  showInstructionsOf(lineAt(editor.selectionStart), false);
}

/** Highlights the instructions that a line of code turned into. */
function showInstructionsOf(line, scroll = true) {
  if (bytecode.hidden) return;
  let first = null;
  for (const element of bytecode.querySelectorAll(".instruction")) {
    const matches = Number(element.dataset.line) === line;
    element.classList.toggle("linked", matches);
    if (matches) first ??= element;
  }
  if (scroll) first?.scrollIntoView({ block: "nearest" });
}

bytecode.addEventListener("pointerover", ({ target }) => {
  const element = target.closest(".instruction");
  markLine("mark-linked", Number(element?.dataset.line ?? 0));
});
bytecode.addEventListener("pointerleave", () => markLine("mark-linked", 0));

// --- Tabs ---

const tabs = [...document.querySelectorAll("[role=tab]")];

function showTab(name) {
  for (const tab of tabs) {
    const selected = tab.dataset.panel === name;
    tab.ariaSelected = String(selected);
    tab.tabIndex = selected ? 0 : -1;
    $(tab.dataset.panel).hidden = !selected;
  }
  if (name === "bytecode") updateBytecode();
}

for (const tab of tabs) {
  tab.addEventListener("click", () => showTab(tab.dataset.panel));
  tab.addEventListener("keydown", ({ key }) => {
    if (key !== "ArrowLeft" && key !== "ArrowRight") return;
    const other = tabs[1 - tabs.indexOf(tab)];
    showTab(other.dataset.panel);
    other.focus();
  });
}

// --- Examples and links ---

function load(code) {
  editor.value = code;
  editor.setSelectionRange(0, 0);
  $("scroller").scrollTo(0, 0);
  codeChanged();
}

async function packed(text, Stream) {
  const stream = new Blob([text]).stream().pipeThrough(Stream);
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

async function share() {
  const bytes = await packed(editor.value, new CompressionStream("deflate-raw"));
  const base64 = btoa(String.fromCharCode(...bytes));
  const hash = base64.replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
  history.replaceState(null, "", `#${hash}`);
  try {
    await navigator.clipboard.writeText(location.href);
    status.textContent = "Link copied";
  } catch {
    status.textContent = "The address of this page now contains your code";
  }
}

async function codeFromLink() {
  const hash = location.hash.slice(1);
  if (!hash) return null;
  try {
    const binary = atob(hash.replaceAll("-", "+").replaceAll("_", "/"));
    const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
    return new TextDecoder().decode(await packed(bytes, new DecompressionStream("deflate-raw")));
  } catch {
    status.textContent = "This link does not contain a program";
    return null;
  }
}

function storedCode() {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

async function start() {
  startWorker();
  runButton.addEventListener("click", () => (job === "run" ? stop() : run()));
  $("format").addEventListener("click", format);
  $("share").addEventListener("click", share);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      run();
    }
  });
  if (/Mac|iPhone|iPad/.test(navigator.platform)) $("shortcut").textContent = "⌘ Enter";

  const examples = await (await fetch("examples.json")).json();
  const select = $("examples");
  for (const { name } of examples) select.add(new Option(name, name));
  select.addEventListener("change", () => {
    const example = examples.find(({ name }) => name === select.value);
    if (!example) return;
    history.replaceState(null, "", location.pathname);
    load(example.code);
    select.selectedIndex = 0;
    run();
  });

  const linked = await codeFromLink();
  load(linked ?? (storedCode() || examples[0].code));
  // Somebody else wrote the code in a link, so let people read it first.
  if (linked === null) run();
}

start();
