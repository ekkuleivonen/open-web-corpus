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
const SPACER_PIXELS = 2;
const LARGEST_IMAGE_PIXELS = 480;
const SMALLEST_LABELLED_PIXELS = 24;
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
    if (Math.min(width, height) < SMALLEST_LABELLED_PIXELS) frame.textContent = "";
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

export function readPage(rawHtml: string, baseUrl: string, targetWindow: Window = window): ChildNode[] {
  if (!rawHtml) return [];
  const body = createDOMPurify(targetWindow as unknown as WindowLike).sanitize(rawHtml, {
    USE_PROFILES: { html: true, svg: true },
    CUSTOM_ELEMENT_HANDLING: { tagNameCheck: (name: string) => name.includes("-") && !name.startsWith("owc-") },
    FORBID_TAGS,
    ADD_FORBID_CONTENTS,
    FORBID_ATTR,
    ALLOW_DATA_ATTR: false,
    RETURN_DOM: true,
  });
  if (!body) return [];

  rewriteLinks(body, baseUrl);
  repaintIcons(body);
  for (const element of [...body.querySelectorAll(INERT)].reverse()) {
    const inert = makeInert(element);
    if (inert.localName === "img") frameImage(inert);
    if (inert.localName === "button") nameButton(inert);
    if (["input", "select", "textarea"].includes(inert.localName)) fillField(inert);
  }
  return [...body.childNodes];
}
