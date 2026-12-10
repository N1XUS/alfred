// i18n: strict
import { Button } from "@rivetjs/ui/button";
import { Compass } from "lucide";
import { Empty } from "../components/common.tsx";
import { navigate } from "../router.ts";
import { t } from "../lib/i18n.ts";

export function NotFound() {
  return (
    <Empty
      icon={Compass}
      title={t("shell.not_found.title")}
      description={t("shell.not_found.description")}
      action={
        <Button variant="secondary" onPress={() => navigate("/")}>
          {t("shell.not_found.go_home")}
        </Button>
      }
    />
  );
}
