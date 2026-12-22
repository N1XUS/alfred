// i18n: strict
// Host for a `custom:<tag>` dashboard card (docs/custom-cards.md): waits for the element from a dashboard resource,
// creates it, calls setConfig and keeps `hass` current. A card that fails (resources skipped, element never defined,
// setConfig throws) shows a readable error card instead, never a blank or broken page.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Puzzle, TriangleAlert } from "lucide";
import { isAdmin } from "../../api/store.ts";
import type { DashboardCard } from "../../api/types.ts";
import { customTag } from "../../lib/hass.ts";
import { mountCustomCard } from "../../lib/customCards.ts";
import { t } from "../../lib/i18n.ts";

type Phase = "loading" | "ready" | "skipped" | "undefined" | "config" | "invalid";

function errorText(phase: Phase, tag: string, detail: string): string {
  switch (phase) {
    case "invalid":
      return t("dashboards.custom.invalid_type", { type: tag });
    case "undefined":
      return t("dashboards.custom.not_defined", { tag });
    case "config":
      return t("dashboards.custom.config_error", { tag, error: detail });
    default:
      return detail === "safe_url"
        ? t("dashboards.custom.skipped_safe_url")
        : detail === "safe_mode"
          ? t("dashboards.custom.skipped_safe_mode")
          : detail === "disabled"
            ? t("dashboards.custom.skipped_disabled")
            : t("dashboards.custom.skipped_error");
  }
}

export function CustomCard(props: { card: DashboardCard }) {
  const host = ref<HTMLDivElement>();
  const phase = signal<Phase>("loading");
  const detail = signal("");
  const typeName = () => String(props.card.type);
  clientEffect(() => {
    const el = host();
    const card = props.card;
    if (!el) return;
    const tag = customTag(card.type);
    if (!tag) {
      phase.set("invalid");
      return;
    }
    phase.set("loading");
    // The card's config is the card itself (HA shape), visibility included; the element ignores what it doesn't know.
    const config = JSON.parse(JSON.stringify(card)) as Record<string, unknown>;
    return mountCustomCard(el, tag, config, {
      onReady: () => phase.set("ready"),
      onError: (kind, d) => {
        detail.set(d);
        phase.set(kind);
      },
    });
  });
  return (
    <div class="col-span-full min-w-0">
      {() =>
        phase() === "loading" ? (
          <Skeleton class="h-28 rounded-2xl" />
        ) : phase() === "skipped" ? (
          // Members just don't see a card that can't load; admins get the reason.
          isAdmin() ? (
            <div class="flex items-start gap-3 rounded-2xl border border-dashed border-separator p-4 text-sm text-muted">
              <Icon icon={Puzzle} size={16} class="mt-0.5 shrink-0" />
              <p class="min-w-0">
                <span class="font-mono text-xs">{typeName()}</span>
                <span class="block">{errorText("skipped", "", detail())}</span>
              </p>
            </div>
          ) : null
        ) : phase() !== "ready" ? (
          <Alert role="alert" status="danger">
            <Alert.Indicator>
              <Icon icon={TriangleAlert} size={16} />
            </Alert.Indicator>
            <Alert.Content>
              <Alert.Title>{t("dashboards.custom.error_title")}</Alert.Title>
              <Alert.Description class="break-words">{errorText(phase(), customTag(props.card.type) ?? typeName(), detail())}</Alert.Description>
            </Alert.Content>
          </Alert>
        ) : null
      }
      <div ref={host} class="custom-card-host" hidden={phase() !== "ready"} />
    </div>
  );
}
