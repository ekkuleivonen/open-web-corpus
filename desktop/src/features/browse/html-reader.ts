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
  "form",
  "input",
  "button",
  "select",
  "textarea",
  "svg",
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
];

const ADD_FORBID_CONTENTS = [
  "object",
  "embed",
  "canvas",
  "select",
  "textarea",
];

const FORBID_ATTR = [
  "style",
  "srcset",
  "ping",
  "src",
  "poster",
  "background",
  "action",
  "formaction",
  "dynsrc",
  "lowsrc",
  "target",
  "rel",
];

const LANDMARK_LABELS: Record<string, string> = {
  NAV: "Navigation",
  ASIDE: "Aside",
  FOOTER: "Footer",
  HEADER: "Header",
};

const LINK_MENU_THRESHOLD = 30;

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

function wrapInDetails(doc: Document, element: Element, label: string) {
  const parent = element.parentNode;
  if (!parent) return;
  const details = doc.createElement("details");
  details.setAttribute("class", "owc-folded");
  const summary = doc.createElement("summary");
  summary.textContent = label;
  parent.insertBefore(details, element);
  details.appendChild(summary);
  details.appendChild(element);
}

function replaceImages(doc: Document, root: Element) {
  const images = Array.from(root.querySelectorAll("img"));
  for (const img of images) {
    const alt = (img.getAttribute("alt") ?? "").trim();
    if (alt) {
      const placeholder = doc.createElement("span");
      placeholder.setAttribute("class", "owc-img-placeholder");
      placeholder.setAttribute("role", "img");
      placeholder.setAttribute("aria-label", alt);
      placeholder.textContent = alt;
      img.replaceWith(placeholder);
    } else {
      img.remove();
    }
  }

  const pictures = Array.from(root.querySelectorAll("picture"));
  for (const picture of pictures) {
    const parent = picture.parentNode;
    if (!parent) continue;
    while (picture.firstChild) {
      parent.insertBefore(picture.firstChild, picture);
    }
    picture.remove();
  }
}

function rewriteLinks(root: Element, baseUrl: string) {
  const anchors = Array.from(root.querySelectorAll("a"));
  for (const anchor of anchors) {
    const rawHref = anchor.getAttribute("href");
    if (!rawHref) {
      anchor.removeAttribute("href");
      anchor.removeAttribute("data-owc-url");
      continue;
    }
    const resolved = resolveHttpUrl(rawHref, baseUrl);
    if (resolved) {
      anchor.setAttribute("href", resolved);
      anchor.setAttribute("data-owc-url", resolved);
    } else {
      anchor.removeAttribute("href");
      anchor.removeAttribute("data-owc-url");
    }
  }
}

function foldLandmarks(doc: Document, root: Element) {
  const landmarks = Array.from(root.querySelectorAll("nav, aside, footer, header"));
  for (const element of landmarks) {
    if (!element.isConnected || element.closest("details.owc-folded")) continue;
    const tag = element.tagName.toUpperCase();
    if (tag === "HEADER" && element.querySelector("h1")) continue;
    const text = (element.textContent ?? "").trim();
    if (!text) continue;
    const label = LANDMARK_LABELS[tag];
    if (label) {
      wrapInDetails(doc, element, label);
    }
  }
}

function foldLinkMenus(doc: Document, root: Element) {
  const candidates = Array.from(root.querySelectorAll("ul, ol, div, section"));
  for (const element of candidates) {
    if (!element.isConnected || element.closest("details.owc-folded")) continue;
    if (element.querySelector("h1, h2, h3, h4, h5, h6, article, p")) continue;
    const linkCount = element.querySelectorAll("a").length;
    if (linkCount <= LINK_MENU_THRESHOLD) continue;
    wrapInDetails(doc, element, `Links (${linkCount})`);
  }
}

export function prepareReadableHtml(rawHtml: string, baseUrl: string, windowLike?: Window): string {
  if (!rawHtml) return "";
  const targetWindow = windowLike ?? (typeof window !== "undefined" ? window : undefined);
  if (!targetWindow) {
    throw new Error("A window object is required to prepare readable HTML.");
  }

  const purify = createDOMPurify(targetWindow as unknown as WindowLike);
  const body = purify.sanitize(rawHtml, {
    USE_PROFILES: { html: true },
    FORBID_TAGS,
    ADD_FORBID_CONTENTS,
    FORBID_ATTR,
    ALLOW_DATA_ATTR: false,
    RETURN_DOM: true,
  });

  if (!body) return "";
  const doc = body.ownerDocument;
  if (!doc) return "";

  replaceImages(doc, body);
  rewriteLinks(body, baseUrl);
  foldLandmarks(doc, body);
  foldLinkMenus(doc, body);

  return body.innerHTML;
}
