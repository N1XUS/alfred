// i18n: strict
// Settings: notice on sections a non-admin can only read.
import { Alert } from "@rivetjs/ui/alert";
import { t } from "../../lib/i18n.ts";

export function AdminOnly() {
  return (
    <Alert status="warning" class="mb-4">
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Title>{t("settings.admin_only.title")}</Alert.Title>
        <Alert.Description>{t("settings.admin_only.body")}</Alert.Description>
      </Alert.Content>
    </Alert>
  );
}
