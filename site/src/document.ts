import { bodyAttributes, bodyTags, headTags, htmlAttributes, type DocumentShell } from "@rivetjs/router/server";

const description =
  "Alfred is a self-hosted smart-home hub for the Raspberry Pi. Set it up by asking in plain language, see your house in 3D, and let heating plan ahead. Runs locally, no cloud required.";

/** The HTML around every page: meta, icons, and the route head (title, stylesheets, scripts). */
const document: DocumentShell = (input) => ({
  start:
    `<!doctype html><html${htmlAttributes(input.head, { lang: "en" })}><head><meta charset="utf-8">` +
    `<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">` +
    `<meta name="description" content="${description}">` +
    `<meta name="theme-color" content="#fbfaf8">` +
    `<meta property="og:title" content="Alfred: a home that runs itself, privately">` +
    `<meta property="og:description" content="${description}">` +
    `<meta property="og:type" content="website">` +
    `<link rel="icon" type="image/svg+xml" href="/icon.svg">` +
    `<link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png">` +
    headTags({ ...input.head, title: input.head?.title ?? "Alfred" }, input) +
    `</head><body${bodyAttributes(input.head)}>`,
  end: bodyTags(input.head, input) + "</body></html>",
});
export default document;
