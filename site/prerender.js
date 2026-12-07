import { prerenderBuild } from "@rivetjs/router/static";

const report = await prerenderBuild({ dist: "dist" });
console.log(`Prerendered ${report.pages.length} page(s) into dist/client`);
