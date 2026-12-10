// `virtual:alfred-i18n` (scripts/i18n-catalogs.mjs): per-locale catalog URL + share of en strings translated.
declare module "virtual:alfred-i18n" {
  const manifest: Record<string, { url: string; complete: number }>;
  export default manifest;
}
