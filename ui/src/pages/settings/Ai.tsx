// i18n: strict
// Settings › AI: assistant provider, model, key and permissions.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { ComboBox } from "@rivetjs/ui/combo-box";
import { Switch } from "@rivetjs/ui/switch";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { Save } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt, isAdmin } from "../../api/store.ts";
import type { AiModel, AiProvider } from "../../api/types.ts";
import { Panel, FIELD, Loaded, SETTINGS_GRID, useLoad } from "../../components/common.tsx";
import { AiSharePanel, useAiPreview } from "../../components/AiSharePanel.tsx";
import { AiUsagePanel, usd, useAiUsage } from "../../components/AiUsagePanel.tsx";
import { Pick } from "../../components/Pick.tsx";
import { t, tOr } from "../../lib/i18n.ts";
import { AdminOnly } from "./AdminOnly.tsx";

/** Providers; `label` reads the catalog while rendering. */
export const PROVIDERS: { value: AiProvider; label: string; model: string }[] = [
  { value: "none", model: "", get label() { return t("admin.ai.provider_none"); } },
  { value: "anthropic", model: "claude-haiku-5-5", get label() { return "Anthropic"; } }, // i18n-ignore
  { value: "openai", model: "gpt-6-luna", get label() { return t("admin.ai.provider_openai"); } },
  { value: "ollama", model: "qwen3:4b", get label() { return t("admin.ai.provider_ollama"); } },
];

export function AiSection() {
  const provider = signal<string>("none");
  const model = signal("");
  const baseUrl = signal("");
  const apiKey = signal("");
  const allowControl = signal(false);
  const allowSensitive = signal(false);
  const allowLocal = signal(false);
  const shareOverview = signal(false);
  const hideNames = signal(false);
  const extra = signal("");
  const effort = signal("");
  const limit = signal("");
  const saving = signal(false);
  // Model list from the provider (needs a key for cloud providers). null = not loaded / failed → free-text field.
  const models = signal<AiModel[] | null>(null);
  const modelsError = signal("");
  const modelsLoading = signal(false);

  const loadModels = async () => {
    const p = provider();
    models.set(null);
    modelsError.set("");
    if (p === "none") return;
    modelsLoading.set(true);
    try {
      const r = await api.aiModels({
        provider: p,
        base_url: baseUrl().trim(),
        allow_local: allowLocal(),
        ...(apiKey().trim() ? { api_key: apiKey().trim() } : {}),
      });
      if (provider() !== p) return; // provider changed while loading
      models.set(r.models);
    } catch (err) {
      if (provider() === p) modelsError.set(errorMessage(err));
    } finally {
      modelsLoading.set(false);
    }
  };
  const selectedModel = computed(() => models()?.find((m) => m.id === model()));
  const efforts = computed(() => selectedModel()?.efforts ?? []);
  // Model combo box: the typed text is the model id; filter the list by it (the chosen id shows the whole list).
  const shownModels = computed(() => {
    const all = models() ?? [];
    const q = model().trim().toLowerCase();
    if (!q || all.some((m) => m.id === model())) return all;
    return all.filter(
      (m) =>
        m.id.toLowerCase().includes(q) ||
        (m.name ?? "").toLowerCase().includes(q),
    );
  });

  const loader = useLoad(() => api.aiConfig(), {
    onLoad: (c) => {
      provider.set(c.provider);
      model.set(c.model);
      baseUrl.set(c.base_url ?? "");
      allowControl.set(c.allow_control);
      allowSensitive.set(!!c.allow_sensitive);
      allowLocal.set(!!c.allow_local);
      shareOverview.set(!!c.share_overview);
      hideNames.set(!!c.hide_names);
      extra.set(c.system_prompt_extra ?? "");
      effort.set(c.effort ?? "");
      limit.set(c.monthly_limit != null ? String(c.monthly_limit) : "");
      void loadModels();
    },
  });
  const cfg = loader.data;
  const preview = isAdmin() ? useAiPreview() : null;
  const usage = isAdmin() ? useAiUsage() : null;
  const limitValue = computed(() => (limit().trim() ? Number(limit().trim().replace(",", ".")) : null));
  const limitInvalid = computed(() => limitValue() !== null && !(Number.isFinite(limitValue()) && limitValue()! > 0));

  const save = async () => {
    saving.set(true);
    const body = {
      ...(cfg() ?? {}), // keep fields this form does not edit (newer hubs may add some)
      provider: provider() as AiProvider,
      model: model().trim(),
      base_url: baseUrl().trim(),
      allow_local: allowLocal(),
      api_key_set: cfg()?.api_key_set ?? false,
      allow_control: allowControl(),
      allow_sensitive: allowControl() && allowSensitive(),
      share_overview: shareOverview(),
      hide_names: hideNames(),
      system_prompt_extra: extra(),
      monthly_limit: limitValue(),
      // Only send an effort the chosen model supports; otherwise fall back to the model default.
      effort:
        provider() === "anthropic" &&
        (!models() || efforts().includes(effort()))
          ? effort()
          : "",
      ...(apiKey() ? { api_key: apiKey() } : {}),
    };
    const c = await attempt(
      () => api.saveAiConfig(body),
      t("admin.ai.save_failed"),
      t("admin.ai.saved"),
    );
    saving.set(false);
    if (c) {
      cfg.set(c);
      apiKey.set("");
      void loadModels();
      void preview?.reload();
      void usage?.reload();
    }
  };

  return (
    <div>
      {!isAdmin() && <AdminOnly />}
      <div class={SETTINGS_GRID}>
      <Loaded of={loader}>
        {() => (
            <Panel>
              <div class="flex flex-col gap-4">
                <Pick
                  label={t("admin.ai.provider")}
                  items={PROVIDERS.map((p) => ({
                    value: p.value,
                    label: p.label,
                  }))}
                  value={provider}
                  onChange={() => {
                    const p = PROVIDERS.find((x) => x.value === provider());
                    if (
                      p &&
                      (!model() || PROVIDERS.some((x) => x.model === model()))
                    )
                      model.set(p.model);
                    void loadModels();
                  }}
                />
                {provider() !== "none" && (
                  <>
                    <ComboBox
                      variant={FIELD}
                      label={t("admin.ai.model")}
                      placeholder={
                        PROVIDERS.find((p) => p.value === provider())?.model
                      }
                      inputValue={model}
                      items={shownModels()}
                      allowsCustomValue
                      menuTrigger="focus"
                      onInputChange={() => {
                        if (effort() && !efforts().includes(effort()))
                          effort.set("");
                      }}
                      description={
                        modelsLoading()
                          ? t("admin.ai.models_loading")
                          : modelsError()
                            ? /key not set/i.test(modelsError())
                              ? t("admin.ai.models_need_key")
                              : t("admin.ai.models_failed", { error: modelsError() })
                            : models()?.length === 0
                              ? t("admin.ai.models_none")
                              : models()?.some((m) => m.monthly_cost != null)
                                ? t("admin.ai.models_hint_cost")
                                : t("admin.ai.models_hint")
                      }
                    >
                      {(m: AiModel) => (
                        <ComboBox.Item id={m.id} textValue={m.id}>
                          <div class="flex min-w-0 flex-col">
                            <span class="truncate">
                              {m.name && m.name !== m.id ? m.name : m.id}
                            </span>
                            {m.name && m.name !== m.id && (
                              <span class="truncate text-xs text-muted">
                                {m.id}
                              </span>
                            )}
                            {m.monthly_cost != null && (
                              <span class="truncate text-xs text-muted">{t("admin.ai.model_cost", { cost: usd(m.monthly_cost) })}</span>
                            )}
                          </div>
                        </ComboBox.Item>
                      )}
                    </ComboBox>
                    {() =>
                      provider() === "anthropic" && efforts().length > 0 ? (
                        <Pick
                          label={t("admin.ai.effort")}
                          description={t("admin.ai.effort_hint")}
                          items={[
                            { value: "", label: t("admin.ai.effort_default") },
                            ...efforts().map((e) => ({
                              value: e,
                              label: tOr(`admin.ai.effort_level.${e}`, e[0].toUpperCase() + e.slice(1)),
                            })),
                          ]}
                          value={effort}
                        />
                      ) : null
                    }
                    {provider() !== "anthropic" && isAdmin() && (
                      <TextField
                        variant={FIELD}
                        label={t("admin.ai.base_url")}
                        value={baseUrl}
                        placeholder={
                          // i18n-ignore
                          provider() === "ollama"
                            ? "http://localhost:11434"
                            : "https://api.openai.com/v1"
                        }
                        description={t("admin.ai.base_url_hint")}
                      />
                    )}
                    {provider() !== "anthropic" && isAdmin() && baseUrl().trim() !== "" && (
                      <div class="flex flex-col gap-1">
                        <Switch isSelected={allowLocal} label={t("admin.ai.allow_local")} />
                        <p class="text-xs text-muted">{t("admin.ai.allow_local_hint")}</p>
                      </div>
                    )}
                    {provider() !== "ollama" && (
                      <TextField
                        variant={FIELD}
                        label={t("admin.ai.api_key")}
                        type="password"
                        value={apiKey}
                        autoComplete="off"
                        placeholder={
                          cfg()?.api_key_set
                            ? t("admin.ai.api_key_saved_placeholder")
                            : t("admin.ai.api_key_placeholder")
                        }
                        description={
                          cfg()?.api_key_set
                            ? t("admin.ai.api_key_saved_hint")
                            : t("admin.ai.api_key_hint")
                        }
                      />
                    )}
                    {isAdmin() && (
                      <TextField
                        variant={FIELD}
                        label={t("admin.ai.limit")}
                        value={limit}
                        inputMode="decimal"
                        isInvalid={limitInvalid()}
                        errorMessage={t("admin.ai.limit_invalid")}
                        description={t("admin.ai.limit_hint")}
                      />
                    )}
                    {provider() !== "ollama" && (
                      <div class="flex flex-col gap-1">
                        <Switch isSelected={shareOverview} label={t("admin.ai.share_overview")} />
                        <p class="text-xs text-muted">{t("admin.ai.share_overview_hint")}</p>
                      </div>
                    )}
                    <div class="flex flex-col gap-1">
                      <Switch isSelected={hideNames} label={t("admin.ai.hide_names")} />
                      <p class="text-xs text-muted">{t("admin.ai.hide_names_hint")}</p>
                    </div>
                    <Switch
                      isSelected={allowControl}
                      label={t("admin.ai.allow_control")}
                    />
                    {allowControl() && (
                      <div class="flex flex-col gap-2 rounded-xl border border-separator p-3">
                        <Switch
                          isSelected={allowSensitive}
                          label={t("admin.ai.allow_sensitive")}
                        />
                        <p class="text-xs text-muted">
                          {t("admin.ai.allow_sensitive_hint")}
                        </p>
                        {allowSensitive() && (
                          <Alert status="warning">
                            <Alert.Indicator />
                            <Alert.Content>
                              <Alert.Description>
                                {t("admin.ai.allow_sensitive_warning")}
                              </Alert.Description>
                            </Alert.Content>
                          </Alert>
                        )}
                      </div>
                    )}
                    {isAdmin() && (
                      <div class="flex flex-col gap-1">
                        <span class="text-sm font-medium">{t("admin.ai.extra")}</span>
                        <TextArea
                          variant={FIELD}
                          aria-label={t("admin.ai.extra")}
                          class="min-h-[6rem] w-full"
                          placeholder={t("admin.ai.extra_placeholder")}
                          value={() => extra()}
                          onInput={(e) => extra.set(e.currentTarget.value)}
                        />
                      </div>
                    )}
                  </>
                )}
                <div>
                  <Button
                    variant="primary"
                    isPending={saving()}
                    isDisabled={!isAdmin() || limitInvalid()}
                    onPress={save}
                  >
                    <Icon icon={Save} size={16} />
                    {t("common.action.save")}
                  </Button>
                </div>
              </div>
            </Panel>
        )}
      </Loaded>
      {preview && usage && cfg() && cfg()!.provider !== "none" && (
        <div class="flex flex-col gap-5 [&>*]:min-w-0">
          <AiUsagePanel of={usage} />
          <AiSharePanel of={preview} />
        </div>
      )}
      </div>
    </div>
  );
}
