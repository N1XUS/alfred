// i18n: strict
// Settings › Assistant: where chat messages go and exactly what goes with them (GET ai/preview, docs/ai-privacy.md).
// The texts come from the hub code that sends them; they follow the saved settings, not the form beside them.
import { Icon } from "@rivetjs/kit/icon";
import { House, Send } from "lucide";
import { api } from "../api/client.ts";
import { t } from "../lib/i18n.ts";
import { Loaded, Panel, SectionTitle, useLoad, type Load } from "./common.tsx";
import type { AiPreview } from "../api/types.ts";

export const useAiPreview = (): Load<AiPreview> => useLoad(() => api.aiPreview());

export function AiSharePanel(props: { of: Load<AiPreview> }) {
  return (
    <Panel>
      <SectionTitle title={t("admin.ai.sent.title")} />
      <Loaded of={props.of} keepData>
        {(v) => (
          <div class="flex flex-col gap-5 text-sm">
            <p class="flex items-center gap-2 font-medium">
              <Icon icon={v().sent_to ? Send : House} size={16} class="shrink-0 text-muted" />
              {v().sent_to ? t("admin.ai.sent.to", { name: v().sent_to! }) : t("admin.ai.sent.home")}
            </p>
            {v().hide_names && <p class="-mt-3 text-xs text-muted">{t("admin.ai.sent.hidden")}</p>}
            <section>
              <h3 class="font-medium">{t("admin.ai.sent.chat")}</h3>
              <p class="mt-1 text-xs text-muted">{t("admin.ai.sent.chat_hint")}</p>
              <Sent label={t("admin.ai.sent.data")} text={v().chat.data} open />
              <Sent label={t("admin.ai.sent.instructions")} text={v().chat.instructions} />
              <Sent label={t("admin.ai.sent.tools", { n: v().chat.tools.length })} text={v().chat.tools.join("\n")} />
            </section>
            <section>
              <h3 class="font-medium">{t("admin.ai.sent.draft")}</h3>
              <p class="mt-1 text-xs text-muted">{t("admin.ai.sent.draft_hint")}</p>
              <Sent label={t("admin.ai.sent.data")} text={v().automation.data} />
            </section>
            <section>
              <h3 class="font-medium">{t("admin.ai.sent.savings")}</h3>
              <p class="mt-1 text-xs text-muted">{t("admin.ai.sent.savings_hint")}</p>
            </section>
            <section>
              <h3 class="font-medium">{t("admin.ai.sent.setup")}</h3>
              <p class="mt-1 text-xs text-muted">{t("admin.ai.sent.setup_hint")}</p>
            </section>
          </div>
        )}
      </Loaded>
    </Panel>
  );
}

function Sent(props: { label: string; text: string; open?: boolean }) {
  return (
    <details class="mt-2" open={props.open}>
      <summary class="cursor-pointer rounded-sm text-xs font-medium outline-none focus-visible:ring-2 focus-visible:ring-focus">{props.label}</summary>
      <pre class="mt-1.5 max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-xl bg-surface-secondary p-3 text-xs" dir="ltr" tabIndex={0}>
        {props.text}
      </pre>
    </details>
  );
}
