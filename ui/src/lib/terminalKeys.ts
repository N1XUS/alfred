// i18n: strict
// Keys of the terminal's on-screen row and how typed text goes to the hub (pure: unit-tested by `npm test`).

export type TerminalKey = "esc" | "tab" | "up" | "down" | "left" | "right";

const ARROW = { up: "A", down: "B", right: "C", left: "D" } as const;

/** What a key sends. Full-screen programs switch the arrows to "application" mode. */
export function keySequence(key: TerminalKey, applicationCursor = false): string {
  if (key === "esc") return "\x1b";
  if (key === "tab") return "\t";
  return `\x1b${applicationCursor ? "O" : "["}${ARROW[key]}`;
}

/** `text` as typed with Ctrl held (Ctrl is a sticky button): only a single key has a control character. */
export function withCtrl(text: string): string {
  if (text.length !== 1) return text;
  if (text === " ") return "\x00";
  if (text === "?") return "\x7f";
  const code = text.toUpperCase().charCodeAt(0);
  return code >= 0x40 && code <= 0x5f ? String.fromCharCode(code & 0x1f) : text;
}

/** UTF-8 in pieces the hub accepts (a paste can be large). */
export function* inputChunks(text: string, size = 16 * 1024): Generator<Uint8Array<ArrayBuffer>> {
  const bytes = new TextEncoder().encode(text);
  for (let i = 0; i < bytes.length; i += size) yield bytes.slice(i, i + size);
}
