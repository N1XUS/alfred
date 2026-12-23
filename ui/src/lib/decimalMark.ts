// Number fields take only the decimal mark of the app's language ("." in English, "," in Ukrainian) and drop the
// other one, while a phone's number pad offers just the mark of the phone's region. Either one works here.

/** What to insert instead of `typed` (a key, or a pasted / dictated number) in language `lang`; null = leave it alone.
 * "1,000" is left alone: that is a thousand in one language and one in another. */
export function withDecimalMark(typed: string | null, lang: string): string | null {
  if (!typed || !/^\s*-?\d*[.,]\d*\s*$/.test(typed) || /\d[.,]\d{3}\s*$/.test(typed)) return null;
  const mark = new Intl.NumberFormat(lang || "en").formatToParts(1.1).find((p) => p.type === "decimal")?.value;
  if (mark !== "." && mark !== ",") return null;
  const text = typed.trim().replace(/[.,]/, mark);
  return text === typed.trim() ? null : text;
}

/** Listens before the fields do; call once at startup. */
export function acceptEitherDecimalMark(): void {
  document.addEventListener(
    "beforeinput",
    (e) => {
      if (!(e.target instanceof HTMLInputElement) || !e.target.closest(".number-field")) return;
      const text = withDecimalMark(e.data, document.documentElement.lang);
      if (!text || !e.cancelable) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      // types it like a key press, so undo works (no other API does that)
      document.execCommand("insertText", false, text);
    },
    true,
  );
}
