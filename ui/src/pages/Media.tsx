// i18n: strict
// Media page (Advanced → Views): the shared media browser over every media source, with "Play on…" any player.
import { MediaBrowser } from "../components/MediaBrowser.tsx";
import { PageHeader } from "../components/common.tsx";
import { t } from "../lib/i18n.ts";

export function Media() {
  return (
    <div class="flex min-h-[70vh] flex-col">
      <PageHeader title={t("media.title")} subtitle={t("media.subtitle")} />
      <MediaBrowser class="flex-1" />
    </div>
  );
}
