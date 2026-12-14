// i18n: strict
// Whole pages the hub serves to admins only (its API refuses everyone else): non-admins get the page header and a
// short "administrators only" notice instead of a failing page. The page body is not created for them at all.
import { computed, untrack } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { ShieldAlert } from "lucide";
import { isAdmin } from "../api/store.ts";
import { t } from "../lib/i18n.ts";
import { Empty, PageHeader } from "./common.tsx";

export function AdminOnlyPage(props: { title: string; subtitle?: string; children: () => Content }) {
  const admin = computed(() => isAdmin());
  return (
    <>
      {() =>
        admin()
          ? untrack(props.children)
          : untrack(() => (
              <div>
                <PageHeader title={props.title} subtitle={props.subtitle} />
                <Empty icon={ShieldAlert} title={t("common.admin_only.title")} description={t("common.admin_only.body")} />
              </div>
            ))
      }
    </>
  );
}
