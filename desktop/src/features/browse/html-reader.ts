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

const BUTTON_WORDS: Record<string, string> = { submit: "Submit", reset: "Reset", button: "", image: "Submit" };
const ELEMENT_NODE = 1;
const TEXT_NODE = 3;
const SHOW_TEXT = 4;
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
  const frame = standIn(image, alt ?? "");
  if (alt) frame.title = alt;
  if (Math.min(width ?? Infinity, height ?? Infinity) <= SPACER_PIXELS) {
    frame.textContent = "";
    frame.setAttribute("data-owc-image", "spacer");
    frame.style.width = `${width ?? 0}px`;
  } else if (width && height && alt !== "") {
    if (width < SMALLEST_LABELLED_PIXELS[0] || height < SMALLEST_LABELLED_PIXELS[1]) frame.textContent = "";
    frame.setAttribute("data-owc-image", "sized");
    frame.style.width = `${Math.min(width, LARGEST_IMAGE_PIXELS)}px`;
    frame.style.aspectRatio = `${width} / ${height}`;
  } else {
    frame.setAttribute("data-owc-image", "unsized");
  }
}

function nameButton(button: Element) {
  if (button.textContent?.trim() || button.querySelector("svg, img")) return;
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

function isColourful(paint: string): boolean {
  const hex = /^#([\da-f]{3}|[\da-f]{6})$/i.exec(paint)?.[1];
  const channels = hex
    ? (hex.length === 3 ? [...hex].map((digit) => digit + digit) : hex.match(/../g)!).map((pair) => parseInt(pair, 16))
    : (/^rgba?\(\s*(\d+)[\s,]+(\d+)[\s,]+(\d+)/i.exec(paint)?.slice(1).map(Number) ?? []);
  return channels.length === 3 && Math.max(...channels) - Math.min(...channels) > 40;
}

function repaintIcons(root: Element) {
  for (const element of root.querySelectorAll("svg, svg *")) {
    for (const name of PAINTS) {
      const paint = element.getAttribute(name)?.trim();
      if (paint && !KEPT_PAINT.test(paint) && !isColourful(paint)) element.setAttribute(name, "currentColor");
    }
    if (element.localName === "svg" && !element.hasAttribute("fill")) element.setAttribute("fill", "currentColor");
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
    if (before?.nodeType !== ELEMENT_NODE || !/[\p{L}\p{N}.!?)]$/u.test(before.textContent ?? "") || element.closest("pre")) continue;
    if (!/^[\p{L}\p{N}(]/u.test(element.textContent ?? "")) continue;
    const phrases = /\p{Ll}$/u.test(words(before)) && /^\p{Lu}/u.test(words(element)) && `${words(before)}${words(element)}`.includes(" ");
    if (element.localName !== "span" || phrases || (before as Element).matches("a, button")) element.setAttribute("data-owc-gap", "");
  }
}

export function openingPlace(root: Element): Element | null {
  const title = [...root.querySelectorAll("h1")].find(
    (heading) => words(heading) && !heading.closest("[hidden]") && (!heading.closest("header") || heading.closest("main, article, [role=main]")),
  );
  const main = root.querySelector("main, [role=main]");
  if (!title || !main || !main.contains(title)) return title ?? main;
  const apart = title.getBoundingClientRect().top - main.getBoundingClientRect().top;
  return apart > FARTHEST_TITLE_PIXELS ? main : title;
}

export type ReadPage = { nodes: ChildNode[]; lang: string; dir: string };

export function readPage(rawHtml: string, baseUrl: string, targetWindow: Window = window): ReadPage {
  const page = createDOMPurify(targetWindow as unknown as WindowLike).sanitize(rawHtml, {
    USE_PROFILES: { html: true, svg: true },
    CUSTOM_ELEMENT_HANDLING: { tagNameCheck: (name: string) => name.includes("-") && !name.startsWith("owc-") },
    FORBID_TAGS,
    ADD_FORBID_CONTENTS,
    FORBID_ATTR,
    ALLOW_DATA_ATTR: false,
    WHOLE_DOCUMENT: true,
    RETURN_DOM: true,
  }) as HTMLElement | null;
  const body = page?.querySelector("body");
  if (!page || !body) return { nodes: [], lang: "", dir: "" };

  rewriteLinks(body, baseUrl);
  repaintIcons(body);
  rowControls(body);
  rowLinkLists(body);
  keepLines(body);
  partWords(body);
  for (const element of [...body.querySelectorAll(INERT)].reverse()) {
    const inert = makeInert(element);
    if (inert.localName === "img") frameImage(inert);
    if (inert.localName === "button") nameButton(inert);
    if (["input", "select", "textarea"].includes(inert.localName)) fillField(inert);
  }
  return { nodes: [...body.childNodes], lang: page.lang || body.lang, dir: page.dir || body.dir };
}
