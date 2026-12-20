// i18n: strict
// Settings › Assistant: what the AI provider cost this month (GET ai/usage, docs/ai-costs.md).
import { ProgressBar } from "@rivetjs/ui/progress-bar";
import { api } from "../api/client.ts";
import { formatCalendarDate, money } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { Loaded, Panel, SectionTitle, useLoad, type Load } from "./common.tsx";
import type { AiUsage } from "../api/types.ts";

export const useAiUsage = (): Load<AiUsage> => useLoad(() => api.aiUsage());

/** Providers bill in US dollars. */
export const usd = (v: number): string => (v > 0 && v < 0.01 ? `<${money(0.01, "$")}` : money(v, "$"));

const monthName = (m: string): string => {
  const [y, mo] = m.split("-").map(Number);
  return formatCalendarDate(new Date(y!, mo! - 1, 1), { month: "long", year: "numeric" });
};

export function AiUsagePanel(props: { of: Load<AiUsage> }) {
  return (
    <Panel>
      <SectionTitle title={t("admin.ai.usage.title")} />
      <Loaded of={props.of} keepData>
        {(v) => (
          <div class="flex flex-col gap-4 text-sm">
            <div>
              <p class="flex flex-wrap items-baseline gap-x-2">
                <span class="text-2xl font-semibold tabular-nums">{usd(v().cost)}</span>
                {v().limit != null && <span class="text-muted">{t("admin.ai.usage.of_limit", { limit: usd(v().limit!) })}</span>}
              </p>
              <p class="text-xs text-muted">{t("admin.ai.usage.today", { cost: usd(v().today) })}</p>
            </div>
            {v().limit != null && (
              <ProgressBar
                aria-label={t("admin.ai.usage.title")}
                size="sm"
                color={v().limit_reached ? "danger" : "accent"}
                value={Math.min(100, (v().cost / v().limit!) * 100)}
              >
                <ProgressBar.Track>
                  <ProgressBar.Fill />
                </ProgressBar.Track>
              </ProgressBar>
            )}
            {v().limit_reached && <p class="font-medium text-danger">{t("admin.ai.usage.reached")}</p>}
            {v().models.length === 0 ? (
              <p class="text-muted">{t("admin.ai.usage.none")}</p>
            ) : (
              <ul class="flex flex-col gap-3">
                {v().models.map((m) => (
                  <li class="flex items-start justify-between gap-3">
                    <div class="min-w-0">
                      <p class="break-words" dir="auto">{m.model}</p>
                      <p class="text-xs text-muted">{t("admin.ai.usage.model_row", { provider: `\u2068${m.provider}\u2069`, n: m.requests, tokens: m.input + m.output })}</p>
                      {m.unpriced === m.requests && <p class="text-xs text-muted">{t("admin.ai.usage.no_price")}</p>}
                    </div>
                    {m.unpriced < m.requests && <span class="shrink-0 tabular-nums">{usd(m.cost)}</span>}
                  </li>
                ))}
              </ul>
            )}
            {v().unpriced > 0 && <p class="text-xs text-muted">{t("admin.ai.usage.unpriced", { n: v().unpriced })}</p>}
            {v().earlier.length > 0 && (
              <details>
                <summary class="cursor-pointer rounded-sm text-xs font-medium outline-none focus-visible:ring-2 focus-visible:ring-focus">{t("admin.ai.usage.earlier")}</summary>
                <ul class="mt-1.5 flex flex-col gap-1">
                  {v().earlier.map((e) => (
                    <li class="flex justify-between gap-3">
                      <span>{monthName(e.month)}</span>
                      <span class="tabular-nums">{usd(e.cost)}</span>
                    </li>
                  ))}
                </ul>
              </details>
            )}
            <p class="text-xs text-muted">{t("admin.ai.usage.note")}</p>
          </div>
        )}
      </Loaded>
    </Panel>
  );
}
