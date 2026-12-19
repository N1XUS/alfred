// i18n: strict
// The terminal emulator (xterm.js) and its WebSocket behind Settings › System › Terminal. Loaded lazily: only an
// opened terminal downloads this chunk. Protocol: docs/terminal.md. Output is acknowledged once drawn, so the hub
// never sends more than the browser can show.
import { FitAddon } from "@xterm/addon-fit";
import { Terminal, type ITheme } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type { HubI18n } from "../../lib/i18n.ts";
import { inputChunks, keySequence, withCtrl, type TerminalKey } from "../../lib/terminalKeys.ts";

/** How a session ended: the hub's reason, plus its message for a refusal. */
export interface TerminalExit {
  reason: string;
  message?: string;
  i18n?: HubI18n;
}

export interface TerminalOptions {
  url: string;
  accessToken: string;
  ticket: string;
  dark: boolean;
  screenReader: boolean;
  label: string;
  tooMuchOutput: string;
  onReady: () => void;
  onExit: (e: TerminalExit) => void;
  /** The sticky Ctrl was used up. */
  onCtrlUsed: () => void;
  /** F6: leave the terminal with the keyboard (Tab belongs to the shell). */
  onLeave: () => void;
}

export interface TerminalHandle {
  press(key: TerminalKey): void;
  setCtrl(on: boolean): void;
  setDark(dark: boolean): void;
  setScreenReader(on: boolean): void;
  focus(): void;
  close(): void;
}

const LIGHT: ITheme = {
  background: "#ffffff",
  foreground: "#1f2328",
  cursor: "#1f2328",
  cursorAccent: "#ffffff",
  selectionBackground: "#b6d7ff",
  black: "#24292f",
  red: "#b42318",
  green: "#116329",
  yellow: "#7d4e00",
  blue: "#0550ae",
  magenta: "#7a3bbf",
  cyan: "#0b6773",
  white: "#57606a",
  brightBlack: "#57606a",
  brightRed: "#a40e26",
  brightGreen: "#1a7f37",
  brightYellow: "#633c01",
  brightBlue: "#0969da",
  brightMagenta: "#8250df",
  brightCyan: "#1b7c83",
  brightWhite: "#24292f",
};

const DARK: ITheme = {
  background: "#0d1117",
  foreground: "#e6edf3",
  cursor: "#e6edf3",
  cursorAccent: "#0d1117",
  selectionBackground: "#264f78",
  black: "#484f58",
  red: "#ff7b72",
  green: "#3fb950",
  yellow: "#d29922",
  blue: "#58a6ff",
  magenta: "#bc8cff",
  cyan: "#39c5cf",
  white: "#b1bac4",
  brightBlack: "#8b949e",
  brightRed: "#ffa198",
  brightGreen: "#56d364",
  brightYellow: "#e3b341",
  brightBlue: "#79c0ff",
  brightMagenta: "#d2a8ff",
  brightCyan: "#56d4dd",
  brightWhite: "#ffffff",
};

export function openTerminal(parent: HTMLElement, o: TerminalOptions): TerminalHandle {
  // Shared by all terminals and read when one is opened.
  Terminal.strings.promptLabel = o.label;
  Terminal.strings.tooMuchOutput = o.tooMuchOutput;
  const term = new Terminal({
    cursorBlink: !matchMedia("(prefers-reduced-motion: reduce)").matches,
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, 'DejaVu Sans Mono', monospace",
    fontSize: 13,
    minimumContrastRatio: 4.5,
    screenReaderMode: o.screenReader,
    scrollback: 5000,
    theme: o.dark ? DARK : LIGHT,
    // Links printed by a program are shown, not opened.
    linkHandler: { activate: () => {} },
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(parent);
  fit.fit();

  let ctrl = false;
  let over = false;
  const ws = new WebSocket(o.url);
  ws.binaryType = "arraybuffer";
  const live = () => ws.readyState === WebSocket.OPEN && !over;
  const say = (m: object) => {
    if (live()) ws.send(JSON.stringify(m));
  };
  const type = (text: string) => {
    if (live()) for (const part of inputChunks(text)) ws.send(part);
  };
  const end = (e: TerminalExit) => {
    if (over) return;
    over = true;
    term.options.disableStdin = true;
    term.options.cursorBlink = false;
    ws.close();
    o.onExit(e);
  };

  ws.onopen = () => say({ type: "open", access_token: o.accessToken, ticket: o.ticket, cols: term.cols, rows: term.rows });
  ws.onmessage = (e) => {
    if (typeof e.data !== "string") {
      const data = new Uint8Array(e.data as ArrayBuffer);
      term.write(data, () => say({ type: "ack", bytes: data.length }));
      return;
    }
    const m = JSON.parse(e.data) as { type: string } & TerminalExit;
    if (m.type === "ready") {
      o.onReady();
      term.focus();
    } else if (m.type === "exit") end(m);
  };
  ws.onclose = () => end({ reason: "disconnected" });

  term.onData((text) => {
    if (ctrl) {
      ctrl = false;
      o.onCtrlUsed();
      text = withCtrl(text);
    }
    type(text);
  });
  term.onResize(({ cols, rows }) => say({ type: "resize", cols, rows }));
  term.attachCustomKeyEventHandler((e) => {
    if (e.key !== "F6") return true;
    if (e.type === "keydown") {
      e.preventDefault();
      o.onLeave();
    }
    return false;
  });
  // The app's own shortcuts stay out of the shell.
  const keep = (e: Event) => e.stopPropagation();
  parent.addEventListener("keydown", keep);
  const size = new ResizeObserver(() => {
    if (parent.clientWidth > 0) fit.fit();
  });
  size.observe(parent);

  return {
    press(key) {
      type(keySequence(key, term.modes.applicationCursorKeysMode));
      term.focus();
    },
    setCtrl(on) {
      ctrl = on;
      term.focus();
    },
    setDark(dark) {
      term.options.theme = dark ? DARK : LIGHT;
    },
    setScreenReader(on) {
      term.options.screenReaderMode = on;
    },
    focus: () => term.focus(),
    close() {
      over = true;
      ws.close();
      size.disconnect();
      parent.removeEventListener("keydown", keep);
      term.dispose();
    },
  };
}
