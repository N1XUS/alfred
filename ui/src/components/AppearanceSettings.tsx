// i18n: strict
// Appearance settings (docs/themes.md): your theme / accent / mode (Settings › General, saved on the hub or kept
// on this device), and for admins the hub default plus custom themes (a JSON editor, validated by the hub).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ColorArea } from "@rivetjs/ui/color-area";
import { ColorField } from "@rivetjs/ui/color-field";
import { ColorPicker } from "@rivetjs/ui/color-picker";
import { ColorSlider } from "@rivetjs/ui/color-slider";
import { ColorSwatch } from "@rivetjs/ui/color-swatch";
import { ColorSwatchPicker } from "@rivetjs/ui/color-swatch-picker";
import { Segment } from "@rivetjs/ui/segment";
import { Switch } from "@rivetjs/ui/switch";
import { TextArea } from "@rivetjs/ui/textarea";
import { toast } from "@rivetjs/ui/toast";
import { Palette, Save } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { ThemesInfo } from "../api/types.ts";
import { ACCENTS, modeVars, type Appearance, type Mode, type ThemeDef } from "../lib/appearance.ts";
import { parseColor, toHex } from "../lib/color.ts";
import { t } from "../lib/i18n.ts";
import { appearance, deviceOnly, isGuest, setAppearance, setDeviceOnly, themesInfo, type AppearancePatch } from "../lib/theme.ts";
import { FIELD, Panel } from "./common.tsx";
import { Pick } from "./Pick.tsx";

/** Names of the built-in themes; custom themes show their own name. */
export function themeName(id: string): string {
  if (id === "default") return t("settings.appearance.theme_default");
  if (id === "high_contrast") return t("settings.appearance.theme_high_contrast");
  if (id === "nord") return t("settings.appearance.theme_nord");
  return id;
}

function accentName(id: string): string {
  switch (id) {
    case "rust":
      return t("settings.appearance.accent_rust");
    case "blue":
      return t("settings.appearance.accent_blue");
    case "teal":
      return t("settings.appearance.accent_teal");
    case "green":
      return t("settings.appearance.accent_green");
    case "amber":
      return t("settings.appearance.accent_amber");
    case "rose":
      return t("settings.appearance.accent_rose");
    case "violet":
      return t("settings.appearance.accent_violet");
    default:
      return t("settings.appearance.accent_graphite");
  }
}

/** Stock colours (styles.css) behind a theme's own, for the preview swatches. */
const STOCK = {
  light: {
    background: "oklch(0.985 0.004 85)",
    surface: "oklch(0.995 0.002 85)",
    accent: "oklch(0.555 0.135 42)",
    foreground: "oklch(0.24 0.012 60)",
  },
  dark: {
    background: "oklch(0.155 0.018 268)",
    surface: "oklch(0.2 0.022 268)",
    accent: "oklch(0.74 0.13 55)",
    foreground: "oklch(0.95 0.008 260)",
  },
};
const SWATCH_KEYS = ["background", "surface", "accent", "foreground"] as const;

/** Preview colours (#hex) of a theme + accent in one mode. */
function preview(theme: ThemeDef | undefined, accent: string | null, mode: "light" | "dark"): string[] {
  const vars = { ...STOCK[mode], ...modeVars(theme, accent, mode) };
  return SWATCH_KEYS.map((k) => {
    const c = parseColor(vars[k] ?? "");
    return c ? toHex(c) : "#808080";
  });
}

/** Four colour chips of a theme (light, then dark). Decorative: the theme name is the label. */
function ThemePreview(props: { theme: ThemeDef | undefined; accent: string | null }) {
  return (
    <div class="flex gap-3" aria-hidden="true">
      {(["light", "dark"] as const).map((mode) => (
        <div class="flex overflow-hidden rounded-md border border-border">
          {preview(props.theme, props.accent, mode).map((c) => (
            <span class="block size-5" style={{ background: c }} />
          ))}
        </div>
      ))}
    </div>
  );
}

const themeItems = (info: ThemesInfo | null) =>
  (info?.themes ?? [{ id: "default" } as ThemeDef]).map((th) => ({
    value: th.id,
    label: themeName(th.id),
  }));

/** Accent: "theme" (its own), the curated swatches, or any colour from the picker. */
function AccentPicker(props: { value: () => string | null; onChange: (accent: string) => void; isDisabled?: boolean }) {
  const custom = signal(untrack(props.value) || ACCENTS[0].color);
  let timer: ReturnType<typeof setTimeout> | undefined;
  // Dragging in the picker fires many changes: save the last one.
  const pickCustom = (hex: string) => {
    custom.set(hex);
    clearTimeout(timer);
    timer = setTimeout(() => props.onChange(hex), 350);
  };
  const isPalette = computed(() => ACCENTS.some((a) => a.color === props.value()));
  return (
    <div class="flex flex-col gap-3">
      <ColorSwatchPicker
        aria-label={t("settings.appearance.accent")}
        size="sm"
        value={() => props.value() || "#00000000"}
        onChange={(c) => props.onChange(c.toString("hex").toLowerCase())}
      >
        {ACCENTS.map((a) => (
          <ColorSwatchPicker.Item color={a.color} aria-label={accentName(a.id)} isDisabled={props.isDisabled}>
            <ColorSwatchPicker.Swatch />
            <ColorSwatchPicker.Indicator />
          </ColorSwatchPicker.Item>
        ))}
      </ColorSwatchPicker>
      <div class="flex flex-wrap items-center gap-2">
        <Button size="sm" variant={props.value() ? "tertiary" : "secondary"} isDisabled={props.isDisabled} onPress={() => props.onChange("")}>
          {t("settings.appearance.accent_theme")}
        </Button>
        <ColorPicker value={custom} onChange={(c) => pickCustom(c.toString("hex").toLowerCase())}>
          <ColorPicker.Trigger aria-label={t("settings.appearance.accent_custom")} isDisabled={props.isDisabled}>
            <ColorSwatch size="sm" />
            <span class={["text-sm", !isPalette() && props.value() ? "font-medium text-accent" : "text-muted"]}>
              {t("settings.appearance.accent_custom")}
            </span>
          </ColorPicker.Trigger>
          <ColorPicker.Popover class="flex w-60 flex-col gap-3 p-3">
            <ColorArea aria-label={t("settings.appearance.accent_custom")} colorSpace="hsb" xChannel="saturation" yChannel="brightness">
              <ColorArea.Thumb />
            </ColorArea>
            <ColorSlider channel="hue" colorSpace="hsb" aria-label={t("settings.appearance.hue")}>
              <ColorSlider.Track>
                <ColorSlider.Thumb />
              </ColorSlider.Track>
            </ColorSlider>
            <ColorField aria-label={t("settings.appearance.hex")}>
              <ColorField.Group>
                <ColorField.Input />
              </ColorField.Group>
            </ColorField>
          </ColorPicker.Popover>
        </ColorPicker>
      </div>
    </div>
  );
}

function ModeSegment(props: { value: () => Mode; onChange: (m: Mode) => void }) {
  const key = signal<string | number | null>(untrack(props.value));
  // Follow the mode in effect (another tab, the account menu); report the user's picks.
  clientEffect(() => {
    const v = props.value();
    key.set(v);
  });
  clientEffect(() => {
    const k = key();
    if (k && k !== untrack(props.value)) props.onChange(String(k) as Mode);
  });
  return (
    <Segment aria-label={t("settings.appearance.mode")} selectedKey={key}>
      <Segment.Item id="system">{t("settings.appearance.system")}</Segment.Item>
      <Segment.Item id="light">{t("settings.appearance.light")}</Segment.Item>
      <Segment.Item id="dark">{t("settings.appearance.dark")}</Segment.Item>
    </Segment>
  );
}

/** Settings › General › Appearance: theme, accent, mode and "this device only". */
export function MyAppearance() {
  const change = (patch: AppearancePatch) =>
    void setAppearance(patch).catch((err) =>
      toast.danger(t("settings.appearance.save_failed"), {
        description: errorMessage(err),
      }),
    );
  const current = computed(() => themesInfo()?.themes.find((th) => th.id === appearance().theme));
  return (
    <Panel>
      <h2 class="mb-1 flex items-center gap-2 font-semibold">
        <Icon icon={Palette} size={16} class="text-muted" />
        {t("settings.appearance.title")}
      </h2>
      <p class="mb-4 text-sm text-muted">
        {isGuest()
          ? t("settings.appearance.guest_hint")
          : deviceOnly()
            ? t("settings.appearance.device_hint")
            : t("settings.appearance.account_hint")}
      </p>
      <fieldset class="flex flex-col gap-5" disabled={isGuest()}>
        <div class="flex flex-col gap-2">
          <Pick
            label={t("settings.appearance.theme")}
            items={themeItems(themesInfo())}
            value={appearance().theme}
            isDisabled={isGuest()}
            onChange={(v) => change({ theme: v })}
          />
          <ThemePreview theme={current()} accent={appearance().accent} />
        </div>
        <div class="flex flex-col gap-2">
          <span class="text-sm font-medium">{t("settings.appearance.accent")}</span>
          <AccentPicker value={() => appearance().accent} isDisabled={isGuest()} onChange={(accent) => change({ accent })} />
          <p class="text-xs text-muted">{t("settings.appearance.accent_hint")}</p>
        </div>
        <div class="flex flex-col gap-2">
          <span class="text-sm font-medium">{t("settings.appearance.mode")}</span>
          <ModeSegment value={() => appearance().mode} onChange={(mode) => change({ mode })} />
        </div>
        <Switch
          isSelected={() => deviceOnly()}
          isDisabled={isGuest()}
          onChange={(v: boolean) => setDeviceOnly(v)}
          label={t("settings.appearance.device_only")}
          description={t("settings.appearance.device_only_hint")}
        />
      </fieldset>
    </Panel>
  );
}

// i18n-ignore: JSON example (theme names and CSS variables are technical)
const EXAMPLE = '{\n  "Ocean": {\n    "light": { "accent": "#0066cc", "surface": "#f5faff" },\n    "dark": { "accent": "#7cc4ff" }\n  }\n}';

/** Settings › General (admins): the hub default and custom themes. */
export function HubThemes() {
  const saving = signal(false);
  const text = signal("");
  const errors = signal<string[]>([]);
  const fill = (info: ThemesInfo) => {
    themesInfo.set(info);
    text.set(Object.keys(info.custom).length ? JSON.stringify(info.custom, null, 2) : "");
    errors.set([]);
  };
  // Fill the editor once the themes arrive (never over the admin's typing).
  let filled = false;
  clientEffect(() => {
    const info = themesInfo();
    if (!info || filled) return;
    filled = true;
    text.set(Object.keys(info.custom).length ? JSON.stringify(info.custom, null, 2) : "");
  });
  const hubDefault = computed<Appearance>(() => themesInfo()?.default ?? {});
  const setDefault = async (patch: AppearancePatch) => {
    const next: Record<string, unknown> = { ...hubDefault() };
    for (const [k, v] of Object.entries(patch)) {
      if (v == null) delete next[k];
      else next[k] = v;
    }
    const info = await attempt(
      () => api.setThemeDefault(next as Appearance),
      t("settings.appearance.save_failed"),
      t("settings.appearance.saved"),
      saving,
    );
    if (info) themesInfo.set(info);
  };
  const saveCustom = async () => {
    let parsed: ThemesInfo["custom"];
    try {
      parsed = text().trim() ? (JSON.parse(text()) as ThemesInfo["custom"]) : {};
    } catch (err) {
      errors.set([t("settings.appearance.json_invalid", { error: errorMessage(err) })]);
      return;
    }
    saving.set(true);
    try {
      fill(await api.setCustomThemes(parsed));
      toast.success(t("settings.appearance.saved"));
    } catch (err) {
      errors.set(errorMessage(err).split("\n"));
    } finally {
      saving.set(false);
    }
  };
  const accentItems = computed(() => [
    { value: "", label: t("settings.appearance.accent_theme") },
    ...ACCENTS.map((a) => ({ value: a.color, label: accentName(a.id) })),
    ...(hubDefault().accent && !ACCENTS.some((a) => a.color === hubDefault().accent)
      ? [{ value: hubDefault().accent ?? "", label: hubDefault().accent ?? "" }]
      : []),
  ]);
  return (
    <Panel>
      <h2 class="mb-1 font-semibold">{t("settings.appearance.hub_title")}</h2>
      <p class="mb-4 text-sm text-muted">{t("settings.appearance.hub_hint")}</p>
      <div class="grid gap-4 sm:grid-cols-2">
        <Pick
          label={t("settings.appearance.theme")}
          items={themeItems(themesInfo())}
          value={hubDefault().theme ?? "default"}
          isDisabled={!isAdmin() || saving()}
          onChange={(v) => void setDefault({ theme: v })}
        />
        <Pick
          label={t("settings.appearance.accent")}
          items={accentItems()}
          value={hubDefault().accent ?? ""}
          isDisabled={!isAdmin() || saving()}
          onChange={(v) => void setDefault({ accent: v || null })}
        />
        <Pick
          label={t("settings.appearance.mode")}
          items={[
            { value: "light", label: t("settings.appearance.light") },
            { value: "dark", label: t("settings.appearance.dark") },
            { value: "system", label: t("settings.appearance.system") },
          ]}
          value={hubDefault().mode ?? "light"}
          isDisabled={!isAdmin() || saving()}
          onChange={(v) => void setDefault({ mode: v as Mode })}
        />
      </div>
      <h3 class="mt-5 mb-1 text-sm font-semibold">{t("settings.appearance.custom_title")}</h3>
      <p class="mb-2 text-xs text-muted">{t("settings.appearance.custom_hint")}</p>
      <TextArea
        variant={FIELD}
        aria-label={t("settings.appearance.custom_title")}
        class="min-h-40 w-full font-mono text-xs leading-relaxed"
        spellCheck={false}
        placeholder={EXAMPLE}
        value={() => text()}
        disabled={!isAdmin()}
        onInput={(e) => {
          text.set(e.currentTarget.value);
          errors.set([]);
        }}
      />
      {() =>
        errors().length ? (
          <ul class="mt-2 flex list-disc flex-col gap-1 ps-5 text-sm text-danger" role="alert">
            <For each={errors} by={(e) => e}>
              {(e) => <li class="break-words">{e()}</li>}
            </For>
          </ul>
        ) : null
      }
      <div class="mt-3">
        <Button variant="primary" isPending={saving()} isDisabled={!isAdmin()} onPress={() => void saveCustom()}>
          <Icon icon={Save} size={16} />
          {t("settings.appearance.save_themes")}
        </Button>
      </div>
    </Panel>
  );
}
