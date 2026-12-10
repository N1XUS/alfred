// i18n: strict
import { toast } from "@rivetjs/ui/toast";
import { t } from "./i18n.ts";

/** Copy text to the clipboard and toast `label`; when the browser refuses, toast `failure`. Returns success. */
export async function copy(text: string, label = t("common.action.copied"), failure = t("common.toast.copy_failed")): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
    return true;
  } catch {
    toast.warning(failure);
    return false;
  }
}
