const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement, Fragment } = require("react");
const loader = require("./loader.cjs");

const scope = { generation: 3, networkId: "books" };
const start = "https://books.toscrape.com/catalogue/page-2.html";
const host = "books.toscrape.com/*";
const fixes = [host, "*.books.toscrape.com/*"];
const reason = "A * in the host must be followed by a dot.";
const stopped = "The connected peer is stopped. Start it, then try again.";

async function dialog(t, initial) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require("react-dom/client");
  const { notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  notifyManager.setScheduler(queueMicrotask);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const root = createRoot(document.querySelector("main"));
  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });
  const sent = [], opened = [];
  const reply = Promise.withResolvers();
  const check = Promise.withResolvers();
  const slow = Promise.withResolvers();
  let status = { generation: 3, peer: { networkId: "books" } };
  const control = {
    checkPattern: async (pattern) => pattern === `*${host}` ? check.promise : null,
    patternStart: async (pattern) => pattern === host ? "https://books.toscrape.com/" : null,
    crawlChoices: async (from) => {
      if (from === "quotes.toscrape.com") await slow.promise;
      if (from === "quotes.") throw reason;
      return from.startsWith("quotes") ? [
        { kind: "page", pattern: "quotes.toscrape.com/" },
        { kind: "host", name: "quotes.toscrape.com", pattern: "quotes.toscrape.com/*" },
      ] : [
        { kind: "page", pattern: "books.toscrape.com/catalogue/page-2.html" },
        { kind: "host", name: "books.toscrape.com", pattern: host },
      ];
    },
    watchCrawl: async (scope, key) => {
      sent.push({ scope, key });
      return {};
    },
    requestCrawl: (scope, request) => {
      sent.push({ scope, request });
      return reply.promise;
    },
  };
  const children = ({ children }) => children;
  const imports = {
    "@/lib/control": { control },
    "@/features/peer/queries": { useStatus: () => ({ data: status, isSuccess: true }), peerKeys: { status: ["status"] } },
    "@/features/network/queries": { choicesKey: ["connections"] },
    "@/features/query/run": { clearQuery() {} },
    "@tanstack/react-router": { useNavigate: () => ({ to }) => opened.push(to) },
    "@/components/ui/dialog": { Dialog: children, DialogContent: children, DialogHeader: children, DialogTitle: "h2", DialogDescription: "p" },
    "./history": {}, "./captures": {},
  };
  const load = loader(imports);
  const session = imports["./session"] = imports["@/app/session"] = load("@/app/session");
  for (const name of ["history", "queries", "crawl-form", "watch-crawl"]) imports[`./${name}`] = load(`@/features/crawls/${name}`);
  const { NewCrawlDialog } = load("@/features/crawls/new-crawl-dialog");
  const { NetworkScope } = load("@/app/network-scope");
  const render = (next) => act(async () => {
    status = next;
    root.render(createElement(QueryClientProvider, { client }, createElement(Fragment, null,
      createElement(NetworkScope), createElement(NewCrawlDialog))));
  });
  session.openNewCrawl(scope, initial);
  await render(status);
  const button = (text) => [...document.querySelectorAll("button")].find((b) => b.textContent === text);
  const click = (text) => act(async () => button(text).click());
  const type = (field, value) => act(async () => {
    const input = document.querySelector(`#crawl-${field}`);
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, value);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  return { check, slow, reply, sent, opened, render, button, click, type, session };
}

test("a crawl key is watched from the New crawl dialog and shown in the crawl list", async (t) => {
  const ui = await dialog(t);
  await ui.click("Watch a crawl by its key");
  const input = document.querySelector("#watch-crawl-key");
  const type = (value) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, value);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  await type("not a key");
  await ui.click("Watch crawl");
  assert.match(document.querySelector('[role="alert"]').textContent, /Enter a crawl key/);
  assert.deepEqual(ui.sent, []);
  await type("example.org/other");
  await ui.click("Watch crawl");
  assert.deepEqual(ui.sent, [{ scope, key: "example.org/other" }]);
  assert.equal(ui.session.watchedCrawl.get(), "example.org/other");
  assert.deepEqual(ui.opened, ["/crawls"]);
  assert.ok(document.querySelector("form") === null);
});

test("a pattern cannot be sent before the check or after a refusal, and a fix is checked again", async (t) => {
  const ui = await dialog(t);
  const follows = () => document.querySelector("form").textContent.includes("Follows matching links from the starting address");
  assert.ok(follows());
  await ui.click("Edit");
  assert.ok(follows());
  assert.ok(document.querySelector("#crawl-limit").closest(".grid") === document.querySelector("#crawl-pattern").closest(".grid"));
  await ui.type("pattern", host);
  assert.equal(ui.button("Request crawl").disabled, false);
  await ui.type("pattern", `*${host}`);
  assert.ok(ui.button("Request crawl").disabled);
  await act(async () => ui.check.resolve({ reason, fixes }));
  assert.ok(document.querySelector('[role="alert"]').textContent.includes(reason));
  assert.ok(ui.button(fixes[0]) && ui.button(fixes[1]));
  await ui.click("Request crawl");
  assert.deepEqual(ui.sent, []);
  await ui.click(fixes[1]);
  assert.equal(document.querySelector("#crawl-pattern").value, fixes[1]);
  assert.equal(ui.button("Request crawl").disabled, false);
  await ui.click("Use choices");
  assert.ok(ui.button("Request crawl").disabled);
});

test("the selected pattern, starting address and limit go to the connected peer before the crawl list opens", async (t) => {
  const ui = await dialog(t);
  await ui.type("start", start);
  await act(async () => document.querySelectorAll('input[type="radio"]')[1].click());
  assert.equal(document.querySelector("output").textContent, host);
  await ui.type("limit", "100");
  await ui.click("Request crawl");
  assert.deepEqual(ui.sent, [{ scope, request: { pattern: host, from: start, limit: 100 } }]);
  assert.ok(ui.button("Requesting…").disabled);
  assert.deepEqual(ui.opened, []);
  await act(async () => ui.reply.resolve());
  assert.deepEqual(ui.opened, ["/crawls"]);
  assert.ok(document.querySelector("form") === null);
});

for (const [title, initial] of [
  ["in a new crawl", undefined],
  ["in a repeated crawl", { pattern: host, from: start, limit: null }],
]) test(`typing an address keeps the choices in place and what was picked ${title}`, async (t) => {
  const ui = await dialog(t, initial);
  const picked = () => document.querySelectorAll('input[type="radio"]')[1];
  if (!initial) {
    await ui.type("start", start);
    await act(async () => picked().click());
  }
  const before = picked();
  assert.ok(before.checked);
  await ui.type("start", "quotes.");
  assert.ok(picked() === before && before.checked);
  assert.ok(document.querySelector('[role="alert"]') === null);
  assert.ok(ui.button("Request crawl").disabled);
  await ui.type("start", "quotes.toscrape.com");
  assert.ok(picked() === before && before.checked);
  assert.ok(ui.button("Request crawl").disabled);
  await act(async () => ui.slow.resolve());
  assert.ok(picked() === before && before.checked);
  await ui.click("Request crawl");
  assert.deepEqual(ui.sent[0].request, { pattern: "quotes.toscrape.com/*", from: "quotes.toscrape.com", limit: null });
});

test("a stopped peer leaves its refusal and the draft in the dialog, but changing connections clears both", async (t) => {
  const ui = await dialog(t);
  await ui.type("start", start);
  await ui.render({ generation: 3, peer: null });
  await ui.click("Request crawl");
  await act(async () => ui.reply.reject(stopped));
  const refusal = document.querySelector('[role="alert"]');
  assert.equal(refusal.textContent, stopped);
  assert.ok(refusal.nextElementSibling === ui.button("Request crawl").parentElement);
  assert.equal(ui.button("Request crawl").disabled, false);
  assert.equal(document.querySelector("#crawl-start").value, start);
  assert.deepEqual(ui.opened, []);
  await ui.render({ generation: 4, peer: { networkId: "books" } });
  assert.ok(document.querySelector("form") === null);
});

test("crawl again opens on the choice that matches the saved crawl", async (t) => {
  const checked = () => document.querySelector('input[type="radio"]:checked');
  await dialog(t, { pattern: host, from: start, limit: 10 });
  assert.equal(document.querySelector("#crawl-start").value, start);
  assert.ok(checked() === document.querySelectorAll('input[type="radio"]')[1]);
  assert.equal(document.querySelector("output").textContent, host);
  assert.equal(document.querySelector("#crawl-limit").value, "10");
});

test("crawl again without a starting address starts where its pattern starts", async (t) => {
  await dialog(t, { pattern: host, from: null, limit: null });
  assert.equal(document.querySelector("#crawl-start").value, "https://books.toscrape.com/");
  assert.equal(document.querySelector("output").textContent, host);
});

test("crawl again with a pattern no choice offers opens it for editing", async (t) => {
  const ui = await dialog(t, { pattern: "books.toscrape.com/catalogue/page-*", from: start, limit: null });
  assert.equal(document.querySelector("#crawl-pattern").value, "books.toscrape.com/catalogue/page-*");
  await ui.click("Use choices");
  assert.equal(document.querySelector("output").textContent, "books.toscrape.com/catalogue/page-2.html");
});
