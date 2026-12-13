// The hub's template reference (`GET /api/template/help`), loaded once per session and kept in a signal.
import { signal } from "@rivetjs/reactivity";
import type { TemplateHelpEntry } from "../lib/templateEditor.ts";
import { api } from "./client.ts";

export const templateHelp = signal<TemplateHelpEntry[]>([]);
let loading: Promise<TemplateHelpEntry[]> | null = null;

/** The reference (cached; a failed load is retried on the next call). */
export function loadTemplateHelp(): Promise<TemplateHelpEntry[]> {
  loading ??= api
    .templateHelp()
    .then((r) => {
      templateHelp.set(r.entries);
      return r.entries;
    })
    .catch((err: unknown) => {
      loading = null;
      throw err;
    });
  return loading;
}
