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
import { Panel, FIELD, Loaded, useLoad } from "../../components/common.tsx";
import { Pick } from "../../components/Pick.tsx";
import { AdminOnly } from "./AdminOnly.tsx";

const PROVIDERS: { value: AiProvider; label: string; model: string }[] = [
  { value: "none", label: "Disabled", model: "" },
  { value: "anthropic", label: "Anthropic", model: "claude-opus-5-5" },
  { value: "openai", label: "OpenAI-compatible", model: "gpt-4o-mini" },
  { value: "ollama", label: "Ollama (local)", model: "llama3.1" },
];

export function AiSection() {
  const provider = signal<string>("none");
  const model = signal("");
  const baseUrl = signal("");
  const apiKey = signal("");
  const allowControl = signal(false);
  const allowSensitive = signal(false);
  const extra = signal("");
  const effort = signal("");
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
      extra.set(c.system_prompt_extra ?? "");
      effort.set(c.effort ?? "");
      void loadModels();
    },
  });
  const cfg = loader.data;

  const save = async () => {
    saving.set(true);
    const body = {
      ...(cfg() ?? {}), // keep fields this form does not edit (newer hubs may add some)
      provider: provider() as AiProvider,
      model: model().trim(),
      base_url: baseUrl().trim(),
      api_key_set: cfg()?.api_key_set ?? false,
      allow_control: allowControl(),
      allow_sensitive: allowControl() && allowSensitive(),
      system_prompt_extra: extra(),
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
      "Could not save AI settings",
      "AI settings saved",
    );
    saving.set(false);
    if (c) {
      cfg.set(c);
      apiKey.set("");
      void loadModels();
    }
  };

  return (
    <div>
      {!isAdmin() && <AdminOnly />}
      <Loaded of={loader}>
        {() => (
            <Panel class="max-w-2xl">
              <div class="flex flex-col gap-4">
                <Pick
                  label="Provider"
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
                      label="Model"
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
                          ? "Loading available models…"
                          : modelsError()
                            ? /key not set/i.test(modelsError())
                              ? "Add your API key and save to pick a model from the list."
                              : `Couldn't list models: ${modelsError()}`
                            : models()?.length === 0
                              ? "The provider returned no models; type an id."
                              : "Pick from the list or type any model id."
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
                          </div>
                        </ComboBox.Item>
                      )}
                    </ComboBox>
                    {() =>
                      provider() === "anthropic" && efforts().length > 0 ? (
                        <Pick
                          label="Effort"
                          description="Higher effort thinks longer: smarter, slower and pricier. Model default suits most homes."
                          items={[
                            { value: "", label: "Model default" },
                            ...efforts().map((e) => ({
                              value: e,
                              label:
                                e === "xhigh"
                                  ? "Extra high"
                                  : e[0].toUpperCase() + e.slice(1),
                            })),
                          ]}
                          value={effort}
                        />
                      ) : null
                    }
                    {provider() !== "anthropic" && isAdmin() && (
                      <TextField
                        variant={FIELD}
                        label="Base URL"
                        value={baseUrl}
                        placeholder={
                          provider() === "ollama"
                            ? "http://localhost:11434"
                            : "https://api.openai.com/v1"
                        }
                        description="Leave empty for the provider's default."
                      />
                    )}
                    {provider() !== "ollama" && (
                      <TextField
                        variant={FIELD}
                        label="API key"
                        type="password"
                        value={apiKey}
                        autoComplete="off"
                        placeholder={
                          cfg()?.api_key_set
                            ? "•••••••• (saved, leave empty to keep)"
                            : "Paste your key"
                        }
                        description={
                          cfg()?.api_key_set
                            ? "A key is stored on the hub. It is never sent back to the browser."
                            : "Stored on the hub only."
                        }
                      />
                    )}
                    <Switch
                      isSelected={allowControl}
                      label="Allow the assistant to control devices"
                    />
                    {allowControl() && (
                      <div class="flex flex-col gap-2 rounded-xl border border-separator p-3">
                        <Switch
                          isSelected={allowSensitive}
                          label="Allow sensitive actions"
                        />
                        <p class="text-xs text-muted">
                          Off by default. Turning it on lets the assistant
                          unlock doors, disarm alarms, open covers, send
                          notifications and call web requests.
                        </p>
                        {allowSensitive() && (
                          <Alert status="warning">
                            <Alert.Indicator />
                            <Alert.Content>
                              <Alert.Description>
                                Anyone who can talk to the assistant can then
                                unlock doors, disarm alarms, open covers, send
                                notifications and call web requests.
                              </Alert.Description>
                            </Alert.Content>
                          </Alert>
                        )}
                      </div>
                    )}
                    {isAdmin() && (
                      <div class="flex flex-col gap-1">
                        <span class="text-sm font-medium">
                          Extra instructions
                        </span>
                        <TextArea
                          variant={FIELD}
                          aria-label="Extra instructions"
                          class="min-h-[6rem] w-full"
                          placeholder="e.g. Call the living room 'lounge'. Never unlock the front door."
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
                    isDisabled={!isAdmin()}
                    onPress={save}
                  >
                    <Icon icon={Save} size={16} />
                    Save
                  </Button>
                </div>
              </div>
            </Panel>
        )}
      </Loaded>
    </div>
  );
}
