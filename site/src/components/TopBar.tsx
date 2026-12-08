import { buttonVariants } from "@rivetjs/ui/button";

const links = [
  { href: "#ask", label: "Assistant" },
  { href: "#house", label: "3D home" },
  { href: "#heating", label: "Heating" },
  { href: "#privacy", label: "Privacy" },
  { href: "#specs", label: "Specs" },
];

/** Slim sticky bar: wordmark, section links (wide screens), one call to action. */
export function TopBar() {
  return (
    <header class="topbar">
      <div class="scroll-progress" aria-hidden="true" />
      <nav class="wrap flex h-14 items-center gap-6" aria-label="Main">
        <a href="#top" class="flex items-center gap-2.5 font-display text-[1.0625rem] font-semibold tracking-tight">
          <img src="/icon.svg" alt="" width="24" height="24" class="size-6 rounded-[0.4rem]" />
          Alfred
        </a>
        <ul class="ms-auto hidden items-center gap-6 text-sm md:flex">
          {links.map((link) => (
            <li>
              <a class="topbar__link underline-grow" href={link.href}>
                {link.label}
              </a>
            </li>
          ))}
        </ul>
        <a href="#install" class={buttonVariants({ variant: "primary", size: "sm", class: "press ms-auto md:ms-0" })}>
          Get started
        </a>
      </nav>
    </header>
  );
}
