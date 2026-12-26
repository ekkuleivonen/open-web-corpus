import createDOMPurify, { type WindowLike } from "dompurify";

const FORBID_TAGS = [
  "script",
  "style",
  "iframe",
  "object",
  "embed",
  "link",
  "meta",
  "base",
  "canvas",
  "video",
  "audio",
  "source",
  "track",
  "noscript",
  "template",
  "applet",
  "frame",
  "frameset",
  "image",
];

const ADD_FORBID_CONTENTS = ["object", "embed", "canvas"];

const FORBID_ATTR = [
  "style",
  "srcset",
  "ping",
  "src",
  "poster",
  "background",
  "bgcolor",
  "color",
  "action",
  "formaction",
  "dynsrc",
  "lowsrc",
  "target",
  "rel",
  "popover",
  "xlink:href",
];

const INERT = "form, button, input, select, optgroup, option, textarea, img";
const INERT_NAMESPACE = "urn:owc:inert";
export const STAND_IN = "owc-stand-in";
export const HIDDEN = "[data-owc-hidden]";
const HIDING_STYLE = /(?:^|;)\s*(?:display\s*:\s*none|visibility\s*:\s*hidden)/i;

const BUTTON_WORDS: Record<string, string> = { submit: "Submit", reset: "Reset", button: "", image: "Submit" };
const ELEMENT_NODE = 1;
const TEXT_NODE = 3;
const SHOW_TEXT = 4;
const FOLLOWING = 4;
const FARTHEST_TITLE_PIXELS = 700;
const SPACER_PIXELS = 2;
const LARGEST_IMAGE_PIXELS = 480;
const SMALLEST_LABELLED_PIXELS = [72, 24];
const GROUPS = "div, span, section, form, nav, header, footer";
const CONTROL = "a, button, input, select, svg";
const NOT_A_CONTROL_ROW = "h1, h2, h3, h4, h5, h6, p, li, table, article, pre, img, textarea";
const LONGEST_ROW = 220;
const LONGEST_CONTROL = 60;
const USUAL_LINK = 26;
const CHROME = "nav, header, footer, aside, [role=navigation]";
const INLINE = "a, button, span, label, time, b, strong, i, em, small";
const LONG_LIST = 60;
const MOST_CRUMBS = 9;
const SMALLEST_PICTURE_PIXELS = 64;
const FARTHEST_ABOVE_TITLE = 6;
const MOST_WORDS_BY_PICTURE = 120;
const SHORTEST_DETAIL = 3;
const FEWEST_CARDS = 3;
const LONGEST_CARD = 420;
const MOST_CARD_PICTURES = 3;
const FEWEST_MENU_LINKS = 5;
const COUNTS = ["one", "two", "three", "four", "five"];
const DRAWN = "path, circle, rect, line, ellipse, polygon, polyline, text";
const WIDEST_MAIN_PICTURE = 2.5;
const SMALLEST_DIAGRAM = 100;
const FEWEST_DIAGRAM_SHAPES = 20;
const RIGHT_TO_LEFT = /[\p{Script=Hebrew}\p{Script=Arabic}\p{Script=Syriac}\p{Script=Thaana}]/gu;
const DIRECTION_SAMPLE = 20_000;
const SVG = "http://www.w3.org/2000/svg";
const SVG_STYLES = /(?:^|;)\s*(fill|stroke|stroke-width|stroke-dasharray|stroke-linejoin|text-anchor)\s*:\s*([\w\s#.,()%-]+?)\s*(?=;|$)/gi;
const LEVELS_AROUND_TITLE = 3;
const FEWEST_DETAILS = 40;
const MOST_WORDS_TO_PICTURE = 120;
const FEWEST_TEASERS = 3;
const MOST_TEASER_PARTS = 4;
const LONGEST_TEASER = 500;
const LONGEST_TEASER_CAPTION = 60;
const LONGEST_CELL = 40;
const FEWEST_TILES = 3;
const LONGEST_TILE = 160;
const SHORT_ITEM = 20;
const FEWEST_JOINED_ROWS = 4;
const PAINTS = ["fill", "stroke", "stop-color"];
const KEPT_PAINT = /^(?:none|transparent|inherit|url\(#[^)]*\))$/i;

function resolveHttpUrl(href: string, baseUrl: string): string | null {
  const trimmed = href.trim();
  if (!trimmed) return null;
  try {
    const resolved = new URL(trimmed, baseUrl);
    if (resolved.protocol !== "http:" && resolved.protocol !== "https:") {
      return null;
    }
    return resolved.toString();
  } catch {
    return null;
  }
}

function rewriteLinks(root: Element, baseUrl: string) {
  for (const anchor of root.querySelectorAll("a")) {
    const resolved = resolveHttpUrl(anchor.getAttribute("href") ?? "", baseUrl);
    if (resolved) {
      anchor.setAttribute("href", resolved);
      anchor.setAttribute("data-owc-url", resolved);
    } else {
      anchor.removeAttribute("href");
    }
  }
}

function makeInert(element: Element): Element {
  const inert = element.ownerDocument.createElementNS(INERT_NAMESPACE, element.localName);
  for (const { name, value } of element.attributes) inert.setAttribute(name, value);
  inert.append(...element.childNodes);
  element.replaceWith(inert);
  return inert;
}

function standIn(element: Element, text: string): HTMLElement {
  const added = element.ownerDocument.createElement(STAND_IN);
  added.textContent = text;
  element.append(added);
  return added;
}

function pixels(element: Element, name: string): number | null {
  const value = /^\s*(\d+(?:\.\d+)?)(?:px)?\s*$/.exec(element.getAttribute(name) ?? "");
  return value && Number(value[1]);
}

function frameImage(image: Element) {
  const [width, height] = [pixels(image, "width"), pixels(image, "height")];
  const alt = image.getAttribute("alt")?.trim();
  const frame = standIn(image, image.hasAttribute("data-owc-told") ? "" : (alt ?? ""));
  if (alt) frame.title = alt;
  if (Math.min(width ?? Infinity, height ?? Infinity) <= SPACER_PIXELS) {
    frame.textContent = "";
    frame.setAttribute("data-owc-image", "spacer");
    frame.style.width = `${width ?? 0}px`;
  } else if (width && height && (alt !== "" || image.hasAttribute("data-owc-main"))) {
    if (width < SMALLEST_LABELLED_PIXELS[0] || height < SMALLEST_LABELLED_PIXELS[1]) frame.textContent = "";
    frame.setAttribute("data-owc-image", "sized");
    frame.style.width = `${Math.min(width, LARGEST_IMAGE_PIXELS)}px`;
    frame.style.aspectRatio = `${width} / ${height}`;
  } else {
    frame.setAttribute("data-owc-image", "unsized");
  }
}

function nameButton(button: Element) {
  if (button.textContent?.trim() || button.querySelector("img") || button.querySelector("svg:not([data-owc-blank])")) return;
  standIn(button, button.getAttribute("aria-label") || button.getAttribute("title") || "");
}

function fillField(field: Element) {
  if (field.localName === "select") {
    const chosen = field.querySelector("option[selected]") ?? field.querySelector("option");
    chosen?.setAttribute("data-owc-chosen", "");
    return;
  }
  const type = (field.getAttribute("type") ?? "text").toLowerCase();
  if (field.localName === "textarea") {
    if (!field.textContent?.trim()) standIn(field, field.getAttribute("placeholder") ?? "");
  } else if (Object.hasOwn(BUTTON_WORDS, type)) {
    field.setAttribute("data-owc-button", "");
    standIn(field, field.getAttribute("value") || field.getAttribute("alt") || BUTTON_WORDS[type]);
  } else if (!["hidden", "checkbox", "radio"].includes(type)) {
    const value = type === "password" ? null : field.getAttribute("value");
    standIn(field, value || field.getAttribute("placeholder") || "");
  }
}

function keepSvgStyle(element: Element) {
  if (element.namespaceURI !== SVG) return;
  for (const [, name, value] of (element.getAttribute("style") ?? "").matchAll(SVG_STYLES)) {
    if (!/url/i.test(value)) element.setAttribute(name.toLowerCase(), value);
  }
}

function channelsOf(paint: string): number[] {
  if (/^white$/i.test(paint)) return [255, 255, 255];
  const hex = /^#([\da-f]{3}|[\da-f]{6})$/i.exec(paint)?.[1];
  const channels = hex
    ? (hex.length === 3 ? [...hex].map((digit) => digit + digit) : hex.match(/../g)!).map((pair) => parseInt(pair, 16))
    : (/^rgba?\(\s*(\d+)[\s,]+(\d+)[\s,]+(\d+)/i.exec(paint)?.slice(1).map(Number) ?? []);
  return channels;
}

function isColourful(paint: string): boolean {
  const channels = channelsOf(paint);
  return channels.length === 3 && Math.max(...channels) - Math.min(...channels) > 40;
}

function sizeDiagram(svg: Element) {
  const [, , width, height] = (svg.getAttribute("viewBox") ?? "").trim().split(/[\s,]+/).map(Number);
  const labelled = [...svg.querySelectorAll("text")].some(words);
  if (!(width >= SMALLEST_DIAGRAM && height >= SMALLEST_DIAGRAM) || svg.closest("a, button") || svg.parentElement?.closest("svg")) return;
  if (!labelled && svg.querySelectorAll(DRAWN).length < FEWEST_DIAGRAM_SHAPES) return;
  svg.setAttribute("data-owc-diagram", "");
  if (!pixels(svg, "height")) (svg as SVGElement).style.width = `${Math.round(width)}px`;
  for (const shape of svg.querySelectorAll("[fill]")) {
    const channels = channelsOf(shape.getAttribute("fill")!.trim());
    if (channels.length === 3 && Math.min(...channels) > 200 && !shape.matches("text, tspan")) shape.setAttribute("data-owc-ground", "");
  }
}

function repaintIcons(root: Element) {
  for (const svg of root.querySelectorAll("svg")) sizeDiagram(svg);
  for (const element of root.querySelectorAll("svg, svg *")) {
    for (const name of PAINTS) {
      const paint = element.getAttribute(name)?.trim();
      if (paint && !KEPT_PAINT.test(paint) && !isColourful(paint)) element.setAttribute(name, "currentColor");
    }
    if (element.localName !== "svg") continue;
    if (!element.hasAttribute("fill")) element.setAttribute("fill", "currentColor");
    if (!element.querySelector(DRAWN)) element.setAttribute("data-owc-blank", "");
  }
}

function words(node: Node): string {
  return (node.textContent ?? "").replace(/\s+/g, " ").trim();
}

function rowControls(root: Element) {
  for (const group of root.querySelectorAll(GROUPS)) {
    const parts = [...group.children];
    if (parts.length < 2 || group.closest("pre") || group.querySelector(NOT_A_CONTROL_ROW)) continue;
    if ([...group.childNodes].some((node) => node.nodeType === TEXT_NODE && words(node))) continue;
    if (words(group).length > LONGEST_ROW || parts.some((part) => words(part).length > LONGEST_CONTROL)) continue;
    const controls = parts.filter((part) => part.matches(CONTROL) || part.querySelector(CONTROL));
    if (controls.length >= 2 && controls.length * 2 > parts.length) group.setAttribute("data-owc-row", "");
  }
}

function rowLinkLists(root: Element) {
  for (const list of root.querySelectorAll("ul")) {
    const items = [...list.children];
    const nested = Boolean(list.parentElement?.closest("li, article"));
    if (items.length < (nested ? 1 : 3) || list.querySelector(NOT_A_CONTROL_ROW.replace(" li,", " ul, ol,"))) continue;
    const lengths = items.map((item) => words(item).length);
    const linked = items.filter((item) => item.querySelector("a, button")).length;
    if (Math.max(...lengths) > LONGEST_CONTROL || linked * 2 <= items.length) continue;
    if (lengths.reduce((sum, length) => sum + length, 0) / items.length <= USUAL_LINK) list.setAttribute("data-owc-row", "");
  }
}

function keepLines(root: Element) {
  const walker = root.ownerDocument.createTreeWalker(root, SHOW_TEXT);
  while (walker.nextNode()) {
    const { data, parentElement } = walker.currentNode as Text;
    if (/\S[^\S\n]*\n[^\S\n]*\n\S/.test(data) && !parentElement!.closest("pre, textarea")) parentElement!.setAttribute("data-owc-lines", "");
  }
}

function partWords(root: Element) {
  for (const element of root.querySelectorAll("a, button, label, time, span")) {
    const before = element.previousSibling;
    if (before?.nodeType !== ELEMENT_NODE || !(before as Element).matches(INLINE) || !/[\p{L}\p{N}.!?)]$/u.test(before.textContent ?? "") || element.closest("pre")) continue;
    if (!/^[\p{L}\p{N}(]/u.test(element.textContent ?? "")) continue;
    const phrases = /\p{Ll}$/u.test(words(before)) && /^\p{Lu}/u.test(words(element)) && `${words(before)}${words(element)}`.includes(" ");
    const counted = /\p{L}{3}$/u.test(words(before)) && /^\d/.test(words(element));
    if (element.localName !== "span" || phrases || counted || (before as Element).matches("a, button")) element.setAttribute("data-owc-gap", "");
  }
}

function markCrumbs(root: Element) {
  const named = '[class*="breadcrumb" i], [id*="breadcrumb" i], [aria-label*="breadcrumb" i], [itemtype$="/BreadcrumbList"]';
  for (const trail of root.querySelectorAll(named)) {
    const list = trail.matches("ol, ul") ? trail : trail.querySelector("ol, ul");
    const steps = [...(list?.children ?? [])];
    if (steps.length < 2 || steps.length > MOST_CRUMBS || steps.some((step) => step.localName !== "li" || step.querySelector("ul, ol, p"))) continue;
    list!.setAttribute("data-owc-crumbs", "");
  }
}

function pictures(element: Element): Element[] {
  const images = element.matches("img") ? [element] : [...element.querySelectorAll("img")];
  return images.filter((image) => {
    const [width, height] = [pixels(image, "width"), pixels(image, "height")];
    if (!width && !height && image.hasAttribute("alt") && !image.getAttribute("alt")!.trim()) return false;
    return Math.min(width ?? Infinity, height ?? Infinity) >= SMALLEST_PICTURE_PIXELS;
  });
}

function describesPicture(element: Element): boolean {
  const picture = mainPicture(element);
  return Boolean(picture && (picture.getAttribute("alt")?.trim() || pixels(picture, "width") || pixels(picture, "height")));
}

function mainPicture(element: Element): Element | undefined {
  const [first] = pictures(element);
  const [width, height] = first ? [pixels(first, "width"), pixels(first, "height")] : [];
  return width && height && width / height > WIDEST_MAIN_PICTURE ? undefined : first;
}

function holdsOnlyPicture(element: Element | null | undefined): element is Element {
  return Boolean(
    element?.matches("div, figure, section, picture, img, a, span") &&
      !element.querySelector("h1, h2, h3, p, table, nav") &&
      words(element).length <= MOST_WORDS_BY_PICTURE &&
      mainPicture(element),
  );
}

function pair(picture: Element, details: Element) {
  const first = picture.nextElementSibling === details ? picture : details;
  picture.parentElement!.setAttribute("data-owc-pair", "");
  first.setAttribute("data-owc-side", "start");
  (first === picture ? details : picture).setAttribute("data-owc-side", "end");
  mainPicture(picture)!.setAttribute("data-owc-main", "");
}

function markTitle(root: Element, name: string) {
  const shown = (heading: Element) => words(heading) !== "" && !heading.closest(HIDDEN);
  if ([...root.querySelectorAll("h1")].some(shown)) return;
  const plain = (text: string) => text.replace(/\s+/g, "").toLowerCase();
  const named = [...root.querySelectorAll("h2")].filter(
    (heading) => shown(heading) && !heading.closest(CHROME) && plain(name).startsWith(plain(words(heading))),
  );
  if (named.length === 1) named[0].setAttribute("data-owc-title", "");
}

function pairPictureWithTitle(root: Element) {
  const title = [...root.querySelectorAll("h1, [data-owc-title]")].find((heading) => words(heading) && !heading.closest(HIDDEN));
  if (!title || (title.closest("header") && !title.closest("main, article"))) return;
  let side = title.parentElement;
  for (let level = 0; side && side !== root && side.parentElement && level < FARTHEST_ABOVE_TITLE; level += 1) {
    const details = side;
    const beside = [details.previousElementSibling, details.nextElementSibling].find(
      (other) => holdsOnlyPicture(other) && describesPicture(other),
    );
    if (beside && words(details).length > words(title).length + SHORTEST_DETAIL) {
      pair(beside, details);
      return;
    }
    side = details.parentElement;
  }
  let around = title.parentElement;
  for (let level = 0; around && around !== root && level < LEVELS_AROUND_TITLE; level += 1, around = around.parentElement) {
    for (const picture of around.querySelectorAll("div, figure")) {
      const details = picture.nextElementSibling;
      if (!(title.compareDocumentPosition(picture) & FOLLOWING) || !holdsOnlyPicture(picture) || !describesPicture(picture)) continue;
      const between = root.ownerDocument.createRange();
      between.setStartAfter(title);
      between.setEndBefore(picture);
      if (between.toString().replace(/\s+/g, " ").length > MOST_WORDS_TO_PICTURE) return;
      if (!details || words(details).length < FEWEST_DETAILS || details.querySelector("h1, h2, h3, article")) return;
      pair(picture, details);
      return;
    }
  }
}

function layOutTeasers(root: Element) {
  const teasers: [Element, Element][] = [];
  for (const holder of root.querySelectorAll("div, article, li, section, a")) {
    const parts = [...holder.children];
    if (parts.length < 2 || parts.length > MOST_TEASER_PARTS || !holder.querySelector("img")) continue;
    if (holder.closest(`${CHROME}, table, [data-owc-cards], [data-owc-pair]`) || words(holder).length > LONGEST_TEASER) continue;
    const picture = parts.find((part) => holdsOnlyPicture(part) && words(part).length <= LONGEST_TEASER_CAPTION);
    if (!picture || holder.querySelectorAll("h2, h3, h4").length !== 1) continue;
    if (parts.some((part) => part !== picture && (part.matches("h2, h3, h4") || part.querySelector("h2, h3, h4")))) teasers.push([holder, picture]);
  }
  if (teasers.length < FEWEST_TEASERS) return;
  for (const [holder, picture] of teasers) {
    holder.setAttribute("data-owc-teaser", "");
    picture.setAttribute("data-owc-side", "start");
    mainPicture(picture)!.setAttribute("data-owc-main", "");
  }
}

function hideRepeatedPictures(root: Element) {
  for (const holder of root.querySelectorAll("figure, a, [data-owc-side], [data-owc-cards] > *")) {
    const main = holder.querySelector("img[data-owc-main]");
    if (!main) continue;
    const alt = main.getAttribute("alt")?.trim() ?? "";
    for (const image of holder.querySelectorAll("img:not([data-owc-main])")) {
      const same = image.getAttribute("alt")?.trim() ?? "";
      if ((same === "" || same === alt) && pictures(image).length > 0) image.setAttribute("data-owc-repeat", "");
    }
  }
}

function rowCells(root: Element) {
  const shape = (cell: Element) => [...cell.children].map(({ localName }) => localName).join();
  for (const group of root.querySelectorAll("div, ul")) {
    const cells = [...group.children];
    if (cells.length < 3 || cells[0].children.length < 2 || group.closest("pre, table, [data-owc-cards]")) continue;
    if (words(group).length > LONGEST_ROW || group.querySelector("h1, h2, h3, h4, p, button, input")) continue;
    if (cells.every((cell) => cell.localName === cells[0].localName && shape(cell) === shape(cells[0]) && words(cell).length <= LONGEST_CELL)) {
      group.setAttribute("data-owc-row", "cells");
    }
  }
}

function layOutTiles(root: Element) {
  for (const list of root.querySelectorAll("ul")) {
    const tiles = [...list.children];
    if (tiles.length < FEWEST_TILES && !list.previousElementSibling?.matches("[data-owc-tiles]")) continue;
    if (list.closest(CHROME) || list.closest("[data-owc-tiles]")) continue;
    const inner = tiles.map((tile) => tile.querySelector("ul"));
    const short = (sub: Element | null) =>
      sub !== null && !sub.querySelector("ul") && sub.children.length > 1 && [...sub.children].every((item) => words(item).length <= SHORT_ITEM);
    if (inner.filter(short).length * 4 < tiles.length * 3 || tiles.some((tile) => words(tile).length > LONGEST_TILE)) continue;
    list.setAttribute("data-owc-tiles", "");
    for (const sub of inner) sub?.setAttribute("data-owc-row", "");
  }
}

function joinTables(root: Element) {
  for (const table of root.querySelectorAll("table")) {
    let left: Element = table;
    while (left.parentElement && left.parentElement !== root && !left.nextElementSibling && !left.previousElementSibling) left = left.parentElement;
    const right = left.nextElementSibling;
    const other = right?.matches("table") ? right : right?.querySelector("table");
    if (!right || !other || left.parentElement!.children.length !== 2 || right.querySelectorAll("table").length > 1) continue;
    const rows = (table as HTMLTableElement).rows.length;
    if (rows < FEWEST_JOINED_ROWS || rows !== (other as HTMLTableElement).rows.length || words(right) !== words(other)) continue;
    left.parentElement!.setAttribute("data-owc-joined", "");
  }
}

function builtAlike(one: Element, other: Element): boolean {
  const [left, right] = [one, other].map((element) => new Set([...element.querySelectorAll("*")].map(({ localName }) => localName)));
  const shared = [...left].filter((name) => right.has(name)).length;
  return shared * 2 > left.size + right.size - shared;
}

function layOutCards(root: Element) {
  for (const group of root.querySelectorAll("ul, ol, div, section")) {
    if (group.children.length < FEWEST_CARDS || !group.querySelector("img") || group.closest(`${CHROME}, table, [data-owc-cards]`)) continue;
    const items = [...group.children].filter(({ localName }) => localName === group.children[0].localName);
    if (items.length < FEWEST_CARDS || items.length * 5 < group.children.length * 4) continue;
    const lengths = new Map(items.map((item) => [item, words(item).length]));
    if (Math.max(...lengths.values()) > LONGEST_CARD) continue;
    const cards = items.filter((item) => {
      const length = lengths.get(item)!;
      const shown = pictures(item).length;
      return length > 3 && shown > 0 && shown <= MOST_CARD_PICTURES && item.querySelector("a, h2, h3, h4, figcaption") && builtAlike(item, items[items.length - 1]);
    });
    if (cards.length < FEWEST_CARDS || cards.length * 4 < items.length * 3) continue;
    group.setAttribute("data-owc-cards", "");
    for (const card of cards) pictures(card)[0].setAttribute("data-owc-main", "");
  }
}

function drawStars(root: Element) {
  for (const rating of root.querySelectorAll('[class*="rating" i], [class*="star" i], [aria-label*="out of 5"]')) {
    if (words(rating) || rating.querySelector("img, svg, owc-stand-in") || rating.closest("svg")) continue;
    const names = [...rating.classList].map((name) => name.toLowerCase());
    const label = rating.getAttribute("aria-label") ?? "";
    const counted = names.length > 1 && names.some((name) => /star|rating/.test(name)) ? names.map((name) => COUNTS.indexOf(name) + 1).find(Boolean) : 0;
    const stars = counted || Number(/(?:^|\s)([0-5](?:\.\d+)?) (?:stars? )?out of 5(?!\d)/.exec(label)?.[1] ?? 0);
    if (!stars) continue;
    const drawn = standIn(rating, "");
    rating.prepend(drawn);
    drawn.setAttribute("data-owc-stars", "★".repeat(Math.round(stars)).padEnd(COUNTS.length, "☆"));
    drawn.title = `Drawn by OWC from the page’s “${counted ? rating.className : label}”`;
  }
}

function gatherMenus(root: Element) {
  const named = new Map([...root.querySelectorAll("[id]")].map((element) => [element.id, element]));
  for (const opener of root.querySelectorAll('[aria-haspopup="true"], [aria-haspopup="menu"], [aria-expanded="false"]')) {
    const controlled = opener.getAttribute("aria-controls");
    let menu = controlled ? named.get(controlled) : opener.nextElementSibling;
    if (!controlled && opener.matches("input")) while (menu?.matches("label")) menu = menu.nextElementSibling;
    if (!menu || menu.contains(opener) || menu.closest("[data-owc-menu]") || menu.querySelector("h1, main, article, table, img")) continue;
    const links = [...menu.querySelectorAll("a, button")];
    const linked = links.reduce((length, link) => length + words(link).length, 0);
    if (links.length < FEWEST_MENU_LINKS || linked * 2 < words(menu).length) continue;
    for (const inner of menu.querySelectorAll("*")) for (const name of ["data-owc-menu", "data-owc-row"]) inner.removeAttribute(name);
    menu.setAttribute("data-owc-menu", "");
  }
  for (const list of root.querySelectorAll("ul, ol")) {
    if (list.children.length > LONG_LIST && list.closest(CHROME) && !list.closest("[data-owc-menu]")) list.setAttribute("data-owc-long", "");
  }
}

function markToldPictures(root: Element) {
  for (const image of root.querySelectorAll("img[alt]")) {
    const alt = words(image.ownerDocument.createTextNode(image.getAttribute("alt")!));
    if (alt && words(image.closest("figure, li, a") ?? image).includes(alt)) image.setAttribute("data-owc-told", "");
  }
}

function hideMarked(root: Element, styled: ReadonlySet<Node>): number {
  for (const element of root.querySelectorAll("*")) {
    const ways = [
      element.hasAttribute("hidden") && "hidden",
      element.matches("dialog:not([open])") && "dialog",
      styled.has(element) && "style",
    ].filter(Boolean);
    if (ways.length === 0) continue;
    element.setAttribute("data-owc-hidden", ways.join(" "));
    element.removeAttribute("hidden");
    if (ways.includes("dialog")) element.setAttribute("open", "");
  }
  return [...root.querySelectorAll(HIDDEN)].filter((element) => words(element) && !element.parentElement!.closest(HIDDEN)).length;
}

export function asWritten(copy: Element) {
  for (const added of copy.querySelectorAll(STAND_IN)) added.remove();
  for (const element of [copy, ...copy.querySelectorAll("*")]) {
    const ways = element.getAttribute("data-owc-hidden") ?? "";
    if (ways.includes("hidden")) element.setAttribute("hidden", "");
    if (ways.includes("dialog")) element.removeAttribute("open");
    element.removeAttribute("style");
    for (const name of element.getAttributeNames()) if (name.startsWith("data-owc-")) element.removeAttribute(name);
  }
}

function holdsWords(template: HTMLTemplateElement): boolean {
  const copy = template.content.cloneNode(true) as DocumentFragment;
  for (const code of copy.querySelectorAll("script, style")) code.remove();
  return words(copy) !== "";
}

export function openingPlace(root: Element): Element | null {
  const title = [...root.querySelectorAll("h1, [data-owc-title]")].find(
    (heading) => words(heading) && !heading.closest(HIDDEN) && (!heading.closest("header") || heading.closest("main, article, [role=main]")),
  );
  const main = root.querySelector("main, [role=main]");
  if (!title || !main || !main.contains(title)) return title ?? main;
  const place = title.closest("[data-owc-pair]") ?? title;
  const top = (element: Element) => element.getBoundingClientRect().top;
  if (top(title) - top(main) > FARTHEST_TITLE_PIXELS) return main;
  return top(title) - top(place) > FARTHEST_TITLE_PIXELS ? title : place;
}

function directionOf(root: Element): string {
  const sample = words(root).slice(0, DIRECTION_SAMPLE);
  const letters = sample.match(/\p{L}/gu)?.length ?? 0;
  return (sample.match(RIGHT_TO_LEFT)?.length ?? 0) * 2 > letters ? "rtl" : "";
}

export type ReadPage = { nodes: ChildNode[]; lang: string; dir: string; hidden: number; embedded: number };

export function readPage(rawHtml: string, baseUrl: string, targetWindow: Window = window): ReadPage {
  const purify = createDOMPurify(targetWindow as unknown as WindowLike);
  const styled = new Set<Node>();
  let embedded = 0;
  let name = "";
  purify.addHook("uponSanitizeElement", (node, { tagName }) => {
    if (node.nodeType !== ELEMENT_NODE) return;
    const element = node as Element;
    keepSvgStyle(element);
    if (tagName === "title" && element.namespaceURI !== SVG) name ||= words(element);
    if (HIDING_STYLE.test(element.getAttribute("style") ?? "")) styled.add(element);
    if (tagName === "template" && element.hasAttribute("shadowrootmode") && holdsWords(element as HTMLTemplateElement)) embedded += 1;
  });
  const page = purify.sanitize(rawHtml, {
    USE_PROFILES: { html: true, svg: true },
    CUSTOM_ELEMENT_HANDLING: { tagNameCheck: (name: string) => name.includes("-") && !name.startsWith("owc-") },
    FORBID_TAGS,
    ADD_FORBID_CONTENTS,
    FORBID_ATTR,
    ALLOW_DATA_ATTR: false,
    SAFE_FOR_XML: false,
    WHOLE_DOCUMENT: true,
    RETURN_DOM: true,
  }) as HTMLElement | null;
  const body = page?.querySelector("body");
  if (!page || !body) return { nodes: [], lang: "", dir: "", hidden: 0, embedded };

  const hidden = hideMarked(body, styled);
  rewriteLinks(body, baseUrl);
  repaintIcons(body);
  rowControls(body);
  rowLinkLists(body);
  rowCells(body);
  layOutTiles(body);
  joinTables(body);
  markCrumbs(body);
  markTitle(body, name);
  pairPictureWithTitle(body);
  layOutCards(body);
  layOutTeasers(body);
  hideRepeatedPictures(body);
  drawStars(body);
  gatherMenus(body);
  markToldPictures(body);
  keepLines(body);
  partWords(body);
  for (const element of [...body.querySelectorAll(INERT)].reverse()) {
    const inert = makeInert(element);
    if (inert.localName === "img") frameImage(inert);
    if (inert.localName === "button") nameButton(inert);
    if (["input", "select", "textarea"].includes(inert.localName)) fillField(inert);
  }
  return { nodes: [...body.childNodes], lang: page.lang || body.lang, dir: page.dir || body.dir || directionOf(body), hidden, embedded };
}
