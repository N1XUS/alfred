// i18n: strict
// Settings › Assistant: the AI model Alfred thinks with (admins) and the AI apps that use the home over MCP (everyone:
// their own agent tokens; admins also see the audit). Was two places: Settings › AI and the "AI & MCP" page.
import { Bot, Plug } from "lucide";
import { isAdmin } from "../../api/store.ts";
import { SectionTitle } from "../../components/common.tsx";
import { t } from "../../lib/i18n.ts";
import { McpSection } from "../Mcp.tsx";
import { AiSection } from "./Ai.tsx";

export function AssistantSection() {
  return (
    <div class="flex flex-col gap-8">
      {isAdmin() && (
        <section id="settings-model" class="scroll-mt-4">
          <SectionTitle title={t("settings.assistant.model")} icon={Bot} />
          <AiSection />
        </section>
      )}
      <section id="settings-mcp" class="scroll-mt-4">
        <SectionTitle title={t("settings.assistant.mcp")} icon={Plug} />
        <p class="-mt-1 mb-4 text-sm text-muted">{t("admin.mcp.page_subtitle")}</p>
        <McpSection />
      </section>
    </div>
  );
}
