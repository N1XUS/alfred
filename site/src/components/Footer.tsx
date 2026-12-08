/** Minimal footer. */
export function Footer() {
  return (
    <footer class="overflow-hidden">
      <div class="wrap flex flex-col gap-3 py-10 text-sm text-muted sm:flex-row sm:items-center sm:justify-between">
        <a href="#top" class="flex items-center gap-2 font-display font-semibold text-foreground">
          <img src="/icon.svg" alt="" width="20" height="20" class="size-5 rounded-[0.3rem]" loading="lazy" />
          Alfred
        </a>
        <p>A self-hosted smart-home hub. Runs on your Raspberry Pi.</p>
      </div>
      <p class="wordmark" aria-hidden="true">
        Alfred
      </p>
    </footer>
  );
}
