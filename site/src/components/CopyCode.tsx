import { signal } from "@rivetjs/reactivity";
import { Icon } from "@rivetjs/kit/icon";
import { Check, Copy } from "lucide";
import { Button } from "@rivetjs/ui/button";

/** A command or address with a copy button (the one browser behaviour this page needs besides Tabs / Accordion). */
export function CopyCode(props: { code: string }) {
  const copied = signal(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.code);
      copied.set(true);
      setTimeout(() => copied.set(false), 1600);
    } catch {
      // Clipboard blocked (insecure origin or permission): the text stays selectable.
    }
  };
  return (
    <div class="code mt-4 flex items-center justify-between gap-3 !py-2 !pe-2">
      <code class="min-w-0 overflow-x-auto">{props.code}</code>
      <Button
        isIconOnly
        size="sm"
        variant="ghost"
        class="shrink-0 !text-[oklch(0.95_0.006_80)]"
        aria-label={copied() ? "Copied" : `Copy ${props.code}`}
        onPress={copy}
      >
        {copied() ? <Icon icon={Check} size={16} /> : <Icon icon={Copy} size={16} />}
      </Button>
    </div>
  );
}
