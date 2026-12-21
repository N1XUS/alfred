// i18n: strict
// `#token=…` sign-in links (pairing QR codes): what to do with the token. Pure: unit-tested in signInLink.test.ts.

/** The token in a URL fragment, and the fragment without it (`#/` when nothing else is left). */
export function takeFragmentToken(hash: string): { token: string; rest: string } | null {
  const m = /[#&]token=([^&]*)/.exec(hash);
  if (!m) return null;
  let token = "";
  try {
    token = decodeURIComponent(m[1]);
  } catch {
    token = "";
  }
  const rest = hash.replace(/[#&]?token=[^&]*/, "").replace(/^#?&/, "#");
  return { token, rest: rest && rest !== "#" ? rest : "#/" };
}

/**
 * Not signed in: use the link's token. Signed in already: never switch silently (a link someone sent could swap
 * the session for theirs); ask first, unless it is the same token.
 */
export function fragmentTokenAction(current: string | null, incoming: string): "use" | "ask" | "ignore" {
  if (!incoming) return "ignore";
  if (!current) return "use";
  return current === incoming ? "ignore" : "ask";
}
