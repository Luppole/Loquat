// Colors Loquat code. Strings nest, because `"{...}"` contains code.

const KEYWORDS = new Set(
  ("and as assert break catch continue else enum fast fn for if import in let match not or " +
    "return struct test throw try var while yield").split(" "),
);
const CONSTANTS = new Set(["true", "false", "nil", "self"]);

const TOKEN =
  /(#.*)|(\d[\w]*(?:\.\d\w*)?)|([\p{L}_][\p{L}\p{N}_]*)|(")|([{}])|(\|>|=>|\.\.=?|[-+*/%=<>!|]+)|(\s+|[^])/uy;

/** Splits code into `[kind, text]` pairs. Joined, the texts give the code. */
export function tokenize(code) {
  const tokens = [];
  let at = 0;

  function expression(inString) {
    let depth = 0;
    while (at < code.length) {
      TOKEN.lastIndex = at;
      const [all, comment, number, word, quote, brace, operator] = TOKEN.exec(code);
      if (brace === "}" && inString && depth === 0) return;
      if (quote) {
        string();
        continue;
      }
      at += all.length;
      if (brace) depth += brace === "{" ? 1 : -1;
      tokens.push([kind(comment, number, word, operator), all]);
    }
  }

  function kind(comment, number, word, operator) {
    if (comment) return "comment";
    if (number) return "number";
    if (operator) return "operator";
    if (!word) return "";
    if (KEYWORDS.has(word)) return "keyword";
    if (CONSTANTS.has(word)) return "number";
    if (/^\p{Lu}/u.test(word)) return "type";
    return code[at] === "(" ? "call" : "";
  }

  function string() {
    let start = at;
    at += 1;
    while (at < code.length && code[at] !== '"') {
      if (code[at] === "\\") {
        at += 2;
      } else if (code[at] === "{") {
        tokens.push(["string", code.slice(start, at + 1)]);
        at += 1;
        expression(true);
        start = at;
        if (at < code.length) at += 1;
      } else {
        at += 1;
      }
    }
    at = Math.min(at + 1, code.length);
    tokens.push(["string", code.slice(start, at)]);
  }

  expression(false);
  return tokens;
}

/** Fills `target` with colored code. */
export function highlight(target, code) {
  const nodes = tokenize(code).map(([kind, text]) => {
    if (!kind) return document.createTextNode(text);
    const span = document.createElement("span");
    span.className = kind;
    span.textContent = text;
    return span;
  });
  target.replaceChildren(...nodes);
}
