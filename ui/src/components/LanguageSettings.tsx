// i18n: strict
// Language settings (docs/i18n.md): your own language (Settings › Account) and the hub's default + the languages
// people may pick (Settings › General, admins). Each language is shown in its own name; a catalog that does not cover
// every string yet is marked "(partial)" (it falls back to English).
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { CheckboxGroup } from "@rivetjs/ui/checkbox-group";
import { api } from "../api/client.ts";
import { attempt, config, hubLocales, isAdmin, refreshLocales, syncLocale, user } from "../api/store.ts";
import { localeInfo, LOCALES, t } from "../lib/i18n.ts";
import { completeness } from "../lib/i18nLoad.ts";
import { FIELD, Panel } from "./common.tsx";
import { Pick } from "./Pick.tsx";

/** "Українська" or "Українська (partial)". */
export function languageLabel(code: string): string {
  const name = localeInfo(code).name;
  return completeness(code) >= 0.999 ? name : t("common.language.partial", { name });
}

/** Languages the hub offers (enabled); every built-in one until `/api/i18n` answered. */
const enabledCodes = computed(() => {
  const l = hubLocales();
  return l.length ? l.filter((x) => x.enabled).map((x) => x.code) : LOCALES.map((x) => x.code);
});

/** Settings › Account: the signed-in person's language (follows the hub when unset). */
export function MyLanguage() {
  const choice = signal(untrack(() => user()?.language ?? ""));
  const saving = signal(false);
  const hubName = computed(() => localeInfo(config()?.language || "en").name);
  // A saved language the admin disabled since stays listed (greyed) so the picker does not go blank.
  const items = computed(() => {
    const saved = user()?.language;
    const codes = enabledCodes();
    return [
      { value: "", label: t("settings.language.follow_hub", { name: hubName() }) },
      ...codes.map((code) => ({ value: code, label: languageLabel(code) })),
      ...(saved && !codes.includes(saved) ? [{ value: saved, label: languageLabel(saved), isDisabled: true }] : []),
    ];
  });
  const save = async (v: string) => {
    const me = await attempt(() => api.patchMe({ language: v || null }), t("settings.language.save_failed"), undefined, saving);
    if (!me) return;
    user.set(me);
    await syncLocale(me);
  };
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("settings.language.title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("settings.language.mine_hint", { name: hubName() })}</p>
      <Pick label={t("settings.language.label")} items={items()} value={choice} isDisabled={saving()} onChange={(v) => void save(v)} />
    </Panel>
  );
}

/** Settings › General (admins): the hub's default language and which languages people may pick. */
export function HubLanguages() {
  const c = untrack(config);
  const hubLang = signal(c?.language ?? "");
  const extra = signal<string[]>(c?.languages ?? []);
  const saving = signal(false);
  const save = async () => {
    const next = await attempt(
      () => api.patchConfig({ language: hubLang() || null, languages: extra().filter((l) => l !== "en") }),
      t("settings.language.save_failed"),
      t("settings.language.saved"),
      saving,
    );
    if (!next) return;
    config.set(next);
    await refreshLocales();
  };
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("settings.language.hub_title")}</h2>
      <p class="mb-3 text-sm text-muted">{t("settings.language.hub_hint")}</p>
      <div class="flex flex-col gap-4">
        <Pick
          label={t("settings.language.hub_default")}
          items={[{ value: "", label: t("common.language.browser") }, ...LOCALES.map((l) => ({ value: l.code, label: languageLabel(l.code) }))]}
          value={hubLang}
          isDisabled={!isAdmin()}
        />
        <CheckboxGroup
          variant={FIELD}
          class="grid grid-cols-2 gap-x-4 [&>:not([data-slot=checkbox])]:col-span-full"
          label={t("settings.language.enabled")}
          description={t("settings.language.enabled_hint")}
          value={extra}
          isDisabled={!isAdmin()}
          items={LOCALES.filter((l) => l.code !== "en").map((l) => ({ value: l.code, label: languageLabel(l.code) }))}
        />
        <div>
          <Button variant="primary" isPending={saving()} isDisabled={!isAdmin()} onPress={save}>
            {t("common.action.save")}
          </Button>
        </div>
      </div>
    </Panel>
  );
}
