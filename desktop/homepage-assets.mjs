import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { icons } from "lucide-react";
import { build } from "vite";

process.chdir(import.meta.dirname);
const out = "../site/public/preview/";
const graph = "src/features/browse/";
const [bundle] = await build({
  configFile: false,
  publicDir: false,
  build: { write: false, lib: { entry: graph + "links-layout.ts", formats: ["iife"], name: "owcPreview" } },
});
const symbols = {};
for (const name of [
  "Globe", "Compass", "SquareTerminal", "Workflow", "Server", "ScrollText", "ChevronDown", "ChevronRight",
  "ChevronLeft", "FolderOpen", "FileText", "Clock3", "Search", "Play", "ArrowLeft", "Laptop", "Cloud", "Monitor",
]) {
  symbols[name] = renderToStaticMarkup(createElement(icons[name], { className: "symbol", "aria-hidden": true }));
}
const world = JSON.parse(readFileSync("src/features/network/world.json", "utf8"));
const paths = Object.fromEntries(Object.entries(world).map(([code, [, path]]) => [code, path]));
copyFileSync(graph + "links-graph.css", out + "links-graph.css");
writeFileSync(out + "assets.js", [
  bundle.output[0].code.trim(),
  `owcPreview.icons = ${JSON.stringify(symbols, null, 2)};`,
  `owcPreview.countries = ${JSON.stringify(paths, null, 2)};`,
  "",
].join("\n"));
const licences = new Map();
for (const name of ["d3-dispatch", "d3-force", "d3-quadtree", "d3-timer", "lucide-react"]) {
  const text = readFileSync(`node_modules/${name}/LICENSE`, "utf8").trim();
  if (!licences.has(text)) licences.set(text, []);
  licences.get(text).push(name);
}
const notices = Array.from(licences, ([text, names]) => `${names.join(", ")}\n${text}\n`);
writeFileSync(out + "licences.txt", notices.join("\n") + "\nMap: Natural Earth (public domain)\n");
