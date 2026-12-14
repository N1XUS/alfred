// i18n: strict
// First-run setup and member invites: the checks the pages make before asking the hub (the hub stays the authority:
// same username / password rules as `auth.rs`). Pure: unit-tested.
import { normalizeLocale, SOURCE_LOCALE } from "./i18n.ts";

/** Shortest password the hub accepts. */
export const MIN_PASSWORD = 8;

/** The shipped language closest to the browser's (`uk-UA` → `uk`), else English. */
export function browserLocale(tag: string | null | undefined): string {
  return normalizeLocale(tag) ?? SOURCE_LOCALE;
}

/** The hub's username rule: letters, digits and `. _ - @` (stored lower-case). */
export function usernameOk(u: string): boolean {
  const v = u.trim();
  return v.length > 0 && v.length <= 64 && /^[A-Za-z0-9._@-]+$/.test(v);
}

export interface AccountDraft {
  name?: string;
  username: string;
  password: string;
  password2: string;
  /** Only when the hub asks for it (setup from another machine). */
  setupCode?: string;
  codeRequired?: boolean;
  /** The owner account names its person; an invite takes the name the admin gave. */
  needsName?: boolean;
}

/** The first problem with an account form as an `auth.*` message key (null: fine to send). */
export function accountProblem(d: AccountDraft): string | null {
  if (d.codeRequired && !d.setupCode?.trim()) return "auth.onboarding.setup_code_missing";
  if (d.needsName && !d.name?.trim()) return "auth.onboarding.name_missing";
  if (!usernameOk(d.username)) return "auth.onboarding.username_invalid";
  if (d.password.length < MIN_PASSWORD) return "auth.onboarding.password_short";
  if (d.password !== d.password2) return "auth.onboarding.password_mismatch";
  return null;
}

/** First bytes of an encrypted Alfred backup (`core/backups.rs` MAGIC). */
const MAGIC = [0x41, 0x4c, 0x46, 0x52, 0x45, 0x44, 0x45, 0x4e, 0x43, 0x31]; // "ALFREDENC1"

/** Whether a backup file starts like an encrypted one (then its password is needed). */
export function isEncryptedBackup(head: Uint8Array): boolean {
  return head.length >= MAGIC.length && MAGIC.every((b, i) => head[i] === b);
}

/** Whether a file looks like an Alfred backup at all: gzip, or encrypted. */
export function looksLikeBackup(head: Uint8Array): boolean {
  return isEncryptedBackup(head) || (head[0] === 0x1f && head[1] === 0x8b);
}

/** The link to hand out: the hub's (remote address) when it sent one, else this page with the code in the fragment. */
export function inviteLink(hubUrl: string | null | undefined, code: string, origin: string, pathname: string): string {
  return hubUrl || `${origin}${pathname}#invite=${encodeURIComponent(code)}`;
}

/** Invite lengths offered (days). */
export const INVITE_DAYS = [1, 3, 7, 14, 30] as const;
