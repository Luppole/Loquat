// Shows the terminal colors that programs print, like "\e[38;5;214m".

const BASIC = [
  "#3b4038", "#c8452f", "#4f8f3a", "#c98a12", "#3b73b9", "#9a4fa8", "#2c8f8b", "#c9cdc4",
  "#6c7267", "#e8694f", "#75b85c", "#f0b13c", "#6a9fe0", "#c07fce", "#55b9b4", "#f4f6f1",
];

function color(index) {
  if (index < 16) return BASIC[index];
  if (index >= 232) {
    const level = 8 + (index - 232) * 10;
    return `rgb(${level} ${level} ${level})`;
  }
  const level = (n) => (n === 0 ? 0 : 55 + n * 40);
  const n = index - 16;
  return `rgb(${level(Math.floor(n / 36))} ${level(Math.floor(n / 6) % 6)} ${level(n % 6)})`;
}

/** Turns output into nodes. Remembers the current color between calls. */
export class AnsiWriter {
  #style = {};
  #rest = "";

  write(target, text) {
    const input = this.#rest + text;
    // An escape sequence can be cut in half at the end of a batch.
    const cut = input.match(/\x1b(\[[\d;]*)?$/);
    this.#rest = cut ? cut[0] : "";
    const whole = cut ? input.slice(0, cut.index) : input;

    const nodes = document.createDocumentFragment();
    let at = 0;
    for (const match of whole.matchAll(/\x1b\[([\d;]*)([A-Za-z])/g)) {
      this.#add(nodes, whole.slice(at, match.index));
      if (match[2] === "m") this.#apply(match[1].split(";").map(Number));
      at = match.index + match[0].length;
    }
    this.#add(nodes, whole.slice(at));
    target.append(nodes);
  }

  #add(nodes, text) {
    if (!text) return;
    if (Object.keys(this.#style).length === 0) {
      nodes.append(text);
      return;
    }
    const span = document.createElement("span");
    Object.assign(span.style, this.#style);
    span.textContent = text;
    nodes.append(span);
  }

  #apply(codes) {
    for (let i = 0; i < codes.length; i += 1) {
      const code = codes[i];
      if (code === 0) this.#style = {};
      else if (code === 1) this.#style.fontWeight = "600";
      else if (code === 39) delete this.#style.color;
      else if (code === 49) delete this.#style.backgroundColor;
      else if (code === 38 || code === 48) {
        const property = code === 38 ? "color" : "backgroundColor";
        if (codes[i + 1] === 5) {
          this.#style[property] = color(codes[i + 2] ?? 0);
          i += 2;
        } else if (codes[i + 1] === 2) {
          this.#style[property] = `rgb(${codes.slice(i + 2, i + 5).join(" ")})`;
          i += 4;
        }
      } else if (code >= 30 && code < 38) this.#style.color = color(code - 30);
      else if (code >= 90 && code < 98) this.#style.color = color(code - 82);
      else if (code >= 40 && code < 48) this.#style.backgroundColor = color(code - 40);
    }
  }
}
