// i18n: strict
// Developer tools (admins): States, Actions, Template, Events. For debugging what the assistant built and for
// plugin authors; every call goes through the hub's normal, permission-checked endpoints.
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { Tabs } from "@rivetjs/ui/tabs";
import { ShieldAlert } from "lucide";
import { isAdmin } from "../api/store.ts";
import { Empty, PageHeader } from "../components/common.tsx";
import { ActionsTab } from "../components/dev/ActionsTab.tsx";
import { EventsTab } from "../components/dev/EventsTab.tsx";
import { StatesTab } from "../components/dev/StatesTab.tsx";
import { TemplateTab } from "../components/dev/TemplateTab.tsx";
import { t } from "../lib/i18n.ts";

const TABS = ["states", "actions", "template", "events"] as const;
type DevTab = (typeof TABS)[number];
const isTab = (v: unknown): v is DevTab => TABS.includes(v as DevTab);

/** `tab`: the tab to open first (`#/developer/<tab>`, like Settings: the URL does not follow later tab changes). */
export function Developer(props: { tab?: string }) {
  const tab = signal<string | number | null>(untrack(() => (isTab(props.tab) ? props.tab : "states")));
  const admin = computed(() => isAdmin());
  return (
    <div>
      <PageHeader title={t("developer.page.title")} subtitle={t("developer.page.subtitle")} />
      {() =>
        !admin() ? (
          <Empty icon={ShieldAlert} title={t("developer.page.admins_only")} description={t("developer.page.admins_only_body")} />
        ) : (
          <Tabs class="w-full" selectedKey={tab}>
            <Tabs.List aria-label={t("developer.page.title")}>
              <Tabs.Tab id="states">{t("developer.tab.states")}</Tabs.Tab>
              <Tabs.Tab id="actions">{t("developer.tab.actions")}</Tabs.Tab>
              <Tabs.Tab id="template">{t("developer.tab.template")}</Tabs.Tab>
              <Tabs.Tab id="events">{t("developer.tab.events")}</Tabs.Tab>
            </Tabs.List>
            <Tabs.Panel id="states" class="pt-5">
              {() => <StatesTab />}
            </Tabs.Panel>
            <Tabs.Panel id="actions" class="pt-5">
              {() => <ActionsTab />}
            </Tabs.Panel>
            <Tabs.Panel id="template" class="pt-5">
              {() => <TemplateTab />}
            </Tabs.Panel>
            <Tabs.Panel id="events" class="pt-5">
              {() => <EventsTab />}
            </Tabs.Panel>
          </Tabs>
        )
      }
    </div>
  );
}
