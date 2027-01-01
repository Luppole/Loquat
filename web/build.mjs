// Builds the playground into `web/dist`.
//
//   rustup target add wasm32-unknown-unknown
//   node web/build.mjs
//   python3 -m http.server --directory web/dist

import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const web = dirname(fileURLToPath(import.meta.url));
const root = dirname(web);
const dist = join(web, "dist");
const target = "wasm32-unknown-unknown";

const args = ["build", "--profile", "wasm", "--target", target, "-p", "loquat-wasm"];
execFileSync("cargo", args, { cwd: root, stdio: "inherit" });

rmSync(dist, { recursive: true, force: true });
mkdirSync(dist);
const files = ["index.html", "style.css", "app.js", "worker.js", "highlight.js", "ansi.js", "icon.svg", "fonts"];
for (const file of files) cpSync(join(web, file), join(dist, file), { recursive: true });
cpSync(join(root, "target", target, "wasm/loquat_wasm.wasm"), join(dist, "loquat.wasm"));

const examples = {
  tour: "Tour of the language",
  mandelbrot: "Mandelbrot set",
  maze: "Maze",
  life: "Game of Life",
  calculator: "Calculator",
  brainfuck: "Brainfuck interpreter",
};
const list = Object.entries(examples).map(([file, name]) => ({
  name,
  code: readFileSync(join(root, "examples", `${file}.loq`), "utf8"),
}));
writeFileSync(join(dist, "examples.json"), JSON.stringify(list));
console.log(`built ${dist}`);
