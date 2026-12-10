import { toast } from "@rivetjs/ui/toast";

/** Copy text to the clipboard and toast `label`; when the browser refuses, toast `failure`. Returns success. */
export async function copy(text: string, label = "Copied", failure = "Copy failed: select the text and copy it manually"): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
    return true;
  } catch {
    toast.warning(failure);
    return false;
  }
}
