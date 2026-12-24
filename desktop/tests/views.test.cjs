const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const loader = require("./loader.cjs");

async function flush() {
  for (let i = 0; i < 6; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

function setFieldValue(element, value) {
  const proto =
    element instanceof window.HTMLTextAreaElement
      ? window.HTMLTextAreaElement.prototype
      : window.HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value").set;
  setter.call(element, value);
  element.dispatchEvent(new window.Event("input", { bubbles: true }));
}

function setupDom(t) {
  const { window } = new JSDOM("<main></main>");
  global.window = window;
  global.document = window.document;
  global.HTMLElement = window.HTMLElement;
  global.HTMLInputElement = window.HTMLInputElement;
  global.HTMLTextAreaElement = window.HTMLTextAreaElement;
  global.Element = window.Element;
  global.Node = window.Node;
  global.Event = window.Event;
  global.KeyboardEvent = window.KeyboardEvent;
  global.MouseEvent = window.MouseEvent;
  global.IS_REACT_ACT_ENVIRONMENT = true;
  Object.defineProperty(global, "navigator", { value: { userAgent: "Linux" }, configurable: true });
  const { createRoot } = require("react-dom/client");
  const { MutationCache, notifyManager, QueryClient, QueryClientProvider } = require("@tanstack/react-query");
  notifyManager.setScheduler(queueMicrotask);
  const globalMutationErrors = [];
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
    mutationCache: new MutationCache({
      onError: (error, _variables, _context, mutation) => {
        if (mutation.meta?.inlineError) return;
        globalMutationErrors.push(error);
      },
    }),
  });
  const root = createRoot(document.querySelector("main"));

  t.after(async () => {
    await act(async () => root.unmount());
    client.clear();
    window.close();
    delete global.window;
    delete global.document;
    delete global.HTMLElement;
    delete global.HTMLInputElement;
    delete global.HTMLTextAreaElement;
    delete global.Element;
    delete global.Node;
    delete global.Event;
    delete global.KeyboardEvent;
    delete global.MouseEvent;
    delete global.IS_REACT_ACT_ENVIRONMENT;
  });

  return {
    root,
    client,
    globalMutationErrors,
    render: async (node) => {
      await act(async () => {
        root.render(createElement(QueryClientProvider, { client }, node));
      });
      await flush();
    },
  };
}

test("SqlCode renders syntax-highlighted tokens for keywords, strings, numbers and comments in SSR and DOM", () => {
  const { SqlCode } = loader({})("@/features/query/sql-code");
  const html = renderToStaticMarkup(
    createElement(SqlCode, {
      sql: "SELECT site, url FROM pages WHERE site = 'acme.example' AND status = 200 -- active",
    }),
  );

  assert.match(html, /class="sql-tok-keyword">SELECT<\/span>/);
  assert.match(html, /class="sql-tok-keyword">FROM<\/span>/);
  assert.match(html, /class="sql-tok-string">&#x27;acme\.example&#x27;<\/span>/);
  assert.match(html, /class="sql-tok-number">200<\/span>/);
  assert.match(html, /class="sql-tok-comment">-- active<\/span>/);
  const columns = renderToStaticMarkup(createElement(SqlCode, { sql: "SELECT name, path, text FROM dom" }));
  assert.match(columns, /sql-tok-name">name<.*sql-tok-name">path<.*sql-tok-name">text</);
});

test("parseRestrictDeleteError matches only exact backend RESTRICT error prefix", () => {
  const { parseRestrictDeleteError } = loader({ "@/lib/control": { control: {} } })("@/features/views/view-helpers");
  assert.deepEqual(
    parseRestrictDeleteError("ok_pages", "cannot delete views.ok_pages: depended on by views.a, views.b."),
    ["a", "b"],
  );
  assert.equal(parseRestrictDeleteError("ok_pages", "network error while checking dependencies"), null);
  assert.equal(
    parseRestrictDeleteError("ok_pages", "cannot delete views.other: depended on by views.a"),
    null,
  );
});

test("control.tables skips information_schema and views schema rows and quotes DESCRIBE identifiers", async () => {
  const sqlCalls = [];
  const invoke = async (command, args) => {
    if (command === "sql") {
      sqlCalls.push(args.sql);
      if (args.sql === "SHOW TABLES") {
        return {
          columns: ["table_catalog", "table_schema", "table_name", "table_type"],
          rows: [
            ["datafusion", "public", "pages", "BASE TABLE"],
            ["datafusion", "public", 'odd"name', "BASE TABLE"],
            ["datafusion", "views", "broken_view", "VIEW"],
            ["datafusion", "information_schema", "tables", "VIEW"],
          ],
          coverage: "local",
          indexingUncertain: false,
        };
      }
      if (args.sql === 'DESCRIBE "pages"') {
        return {
          columns: ["column_name", "data_type"],
          rows: [["url", "Utf8"], ["status", "Int64"]],
          coverage: "local",
          indexingUncertain: false,
        };
      }
      if (args.sql === 'DESCRIBE "odd""name"') {
        return {
          columns: ["column_name", "data_type"],
          rows: [["id", "UInt64"]],
          coverage: "local",
          indexingUncertain: false,
        };
      }
      throw new Error(`Unexpected SQL: ${args.sql}`);
    }
    if (command === "list_views") return [];
    throw new Error(`Unexpected command: ${command}`);
  };

  const controlMod = loader({
    "@tauri-apps/api/core": { invoke },
    "@/lib/sql": loader({})("@/lib/sql"),
  })("@/lib/control/index");

  const tables = await controlMod.control.tables();
  assert.deepEqual(sqlCalls, ["SHOW TABLES", 'DESCRIBE "pages"', 'DESCRIBE "odd""name"']);
  assert.deepEqual(tables, [
    { name: "pages", columns: [{ name: "url", type: "text" }, { name: "status", type: "integer" }] },
    { name: 'odd"name', columns: [{ name: "id", type: "integer" }] },
  ]);
});

test("buildSqlSchema includes active views under views namespace and skips broken views", () => {
  const { buildSqlSchema } = loader({
    "@/components/layout/resizable": { ResizeHandle: () => null, useResizableSize: () => ({}) },
  })("@/features/query/sql-editor");

  const schema = buildSqlSchema(
    [{ name: "pages", columns: [{ name: "url", type: "text" }] }],
    [
      {
        name: "ok_pages",
        sql: "SELECT url FROM pages",
        description: "",
        updated_at: 1,
        author: "peer-a",
        columns: [{ name: "url", data_type: "Utf8", description: null }],
        uses: [],
        used_by: [],
        error: null,
      },
      {
        name: "broken_view",
        sql: "SELECT * FROM views.missing",
        description: "",
        updated_at: 1,
        author: "peer-a",
        columns: [],
        uses: ["missing"],
        used_by: [],
        error: "depends on missing view",
      },
    ],
  );

  assert.deepEqual(schema, {
    pages: ["url"],
    views: {
      ok_pages: ["url"],
    },
  });
});

test("TableBrowser shows Views without column descriptions or extra insert row, and quotes column identifiers on click", async (t) => {
  const dom = setupDom(t);
  const { SQL_FUNCTIONS } = loader({})("@/features/query/sql-functions");
  const { TableBrowser } = loader({
    "./queries": {
      useTables: () => ({
        data: [
          { name: "pages", columns: [{ name: "url", type: "text" }, { name: "site", type: "text" }] },
          { name: "dom", columns: [{ name: "text", type: "text" }] },
        ],
        error: null,
      }),
      useFunctions: () => ({ data: SQL_FUNCTIONS.filter((item) => item.name === "css") }),
    },
  })("@/features/query/table-browser");

  const views = [
    {
      name: "products",
      sql: 'SELECT site, price AS "Unit Price" FROM pages',
      description: "Product prices",
      updated_at: 1700000000000,
      author: "peer-1",
      columns: [
        { name: "Unit Price", data_type: "Float64", description: "Should not appear in SQL bench sidebar" },
        { name: "ProductID", data_type: "Utf8", description: "Unique SKU" },
      ],
      uses: [],
      used_by: [],
      error: null,
    },
    {
      name: "broken_rollup",
      sql: "SELECT * FROM views.gone",
      description: "Broken downstream view",
      updated_at: 1700000000000,
      author: "peer-1",
      columns: [],
      uses: ["gone"],
      used_by: [],
      error: "views.gone is missing",
    },
  ];

  const previewedViews = [];
  const inspectedViews = [];
  const inserted = [];

  await dom.render(
    createElement(TableBrowser, {
      views,
      onPreview: () => {},
      onPreviewView: (view) => previewedViews.push(view.name),
      onInspectView: (view) => inspectedViews.push(view.name),
      onInsert: (text) => inserted.push(text),
    }),
  );

  const sections = [...document.querySelectorAll("section")];
  assert.equal(sections.length, 4);
  assert.match(sections[0].textContent, /Corpus/);
  assert.match(sections[1].textContent, /Parsed/);
  assert.match(sections[2].textContent, /^Functionscss/);
  assert.match(sections[3].className, /border-t/);
  assert.match(sections[3].textContent, /Views/);
  assert.match(sections[3].textContent, /views\.products/);
  assert.match(sections[3].textContent, /views\.broken_rollup/);
  await act(async () => sections[2].querySelector("button").click());
  const example = [...sections[2].querySelectorAll("li button")].find((btn) => btn.textContent === "css('article h2')");
  await act(async () => example.click());
  assert.deepEqual(inserted.splice(0), ["css('article h2')"]);
  assert.ok(document.querySelector('[aria-label="Broken view views.broken_rollup"]'));

  const productsToggle = [...document.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("views.products"),
  );
  await act(async () => productsToggle.click());

  assert.doesNotMatch(document.body.textContent, /Should not appear in SQL bench sidebar/);
  assert.doesNotMatch(document.body.textContent, /Unique SKU/);
  assert.doesNotMatch(document.body.textContent, /Insert views\.products/);

  const unitPriceBtn = [...document.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Unit Price"),
  );
  const productIdBtn = [...document.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("ProductID"),
  );
  await act(async () => {
    unitPriceBtn.click();
    productIdBtn.click();
  });

  await act(async () => document.querySelector('[aria-label="Preview views.products"]').click());
  await act(async () => document.querySelector('[aria-label="Inspect views.products"]').click());

  assert.deepEqual(inserted, ['"Unit Price"', '"ProductID"']);
  assert.deepEqual(previewedViews, ["products"]);
  assert.deepEqual(inspectedViews, ["products"]);
});

test("ViewsWorkspace renders highlighted SQL without FYI clutter, requires two-step delete confirmation, handles upfront used_by cascade, and shows non-dependency errors cleanly", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 1, networkId: "net-1" };
  let viewsState = [
    {
      name: "ok_pages",
      sql: "SELECT site, url FROM pages WHERE status = 200",
      description: "## Healthy pages\n\nIncludes **200 OK** captures from `pages`.",
      updated_at: 1700000000000,
      author: "12D3KooWAuthorOne12345",
      columns: [
        { name: "site", data_type: "Utf8", description: "Registrable site name" },
        { name: "url", data_type: "Utf8", description: "Canonical URL" },
      ],
      uses: [],
      used_by: ["broken_summary"],
      error: null,
    },
    {
      name: "broken_summary",
      sql: "SELECT site, count(*) AS total FROM views.ok_pages GROUP BY site",
      description: "Per-site page totals",
      updated_at: 1700000001000,
      author: "12D3KooWAuthorTwo12345",
      columns: [
        { name: "site", data_type: "Utf8", description: null },
        { name: "total", data_type: "Int64", description: "Count of healthy pages" },
      ],
      uses: ["ok_pages"],
      used_by: [],
      error: "upstream column mismatch",
    },
  ];

  const deleteCalls = [];
  const openedSql = [];
  const openedAgent = [];
  let failBrokenSummaryWithDiskError = true;

  const controlMock = {
    listViews: async () => [...viewsState],
    saveView: async () => {
      throw new Error("not used");
    },
    deleteView: async (_scope, request) => {
      deleteCalls.push(request);
      if (request.name === "broken_summary" && failBrokenSummaryWithDiskError) {
        throw new Error("disk full while checking dependent metadata");
      }
      if (!request.cascade) {
        throw new Error("cannot delete views.ok_pages: depended on by views.broken_summary");
      }
      viewsState = [];
      return ["ok_pages", "broken_summary"];
    },
  };

  const load = loader({
    "./resizable": loader({})("@/components/layout/resizable"),
    "@/lib/control": { control: controlMock },
    "@/lib/native": { copyText: () => {}, isMac: false, shortcut: (k) => `Ctrl+${k}` },
    "@/features/peer/queries": {
      useStatus: () => ({ isSuccess: true, data: { generation: 1, peer: { networkId: "net-1", fleetId: "fleet-1" } } }),
    },
    "@/features/query/queries": { useTables: () => ({ data: [] }) },
    "@/app/research": {
      useOptionalResearch: () => ({
        scope,
        openSql: (sql) => openedSql.push(sql),
        openAgent: (opts) => openedAgent.push(opts),
        openBrowse: () => {},
      }),
    },
    "@tanstack/react-router": { useNavigate: () => () => {} },
  });

  const { ViewsWorkspace } = load("@/features/views/views-screen");
  await dom.render(createElement(ViewsWorkspace, { scope }));

  assert.doesNotMatch(document.body.textContent, /Plain SQL view/);
  assert.doesNotMatch(document.body.textContent, /12D3KooWAuthor/);
  assert.match(document.body.textContent, /2 views/);
  assert.match(document.body.textContent, /views\.broken_summary/);
  assert.match(document.body.textContent, /views\.ok_pages/);
  assert.ok(document.querySelector('[aria-label="Broken view views.broken_summary"]'));

  const okItem = [...document.querySelectorAll("aside button")].find((btn) =>
    btn.textContent.includes("views.ok_pages"),
  );
  await act(async () => okItem.click());

  assert.ok(document.querySelector("section h2").textContent.includes("views.ok_pages"));
  assert.ok(document.querySelector("section strong").textContent === "200 OK");
  assert.match(document.body.textContent, /Registrable site name/);
  assert.ok(document.querySelector("pre .sql-tok-keyword") !== null);
  assert.ok(document.querySelector("pre .sql-tok-number") !== null);

  const openSqlBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Open in SQL"));
  await act(async () => openSqlBtn.click());
  assert.deepEqual(openedSql, ["SELECT *\nFROM views.ok_pages\nLIMIT 100"]);

  const askAgentBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Ask Agent"));
  await act(async () => askAgentBtn.click());
  assert.equal(openedAgent.length, 1);
  assert.equal(openedAgent[0].contexts[0].kind, "view");
  assert.equal(openedAgent[0].contexts[0].name, "ok_pages");
  assert.equal(openedAgent[0].contexts[0].label, "views.ok_pages");
  assert.match(openedAgent[0].contexts[0].description, /Registrable site name/);

  const deleteBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Delete");
  await act(async () => deleteBtn.click());
  await flush();

  assert.equal(deleteCalls.length, 0);
  assert.match(document.body.textContent, /Delete views\.ok_pages on all your computers\?/);
  assert.match(document.body.textContent, /Used by views\.broken_summary/);

  const depJump = [...document.querySelectorAll("section button")].find(
    (btn) => btn.textContent.trim() === "views.broken_summary",
  );
  await act(async () => depJump.click());
  assert.match(document.body.textContent, /Broken view/);
  assert.match(document.body.textContent, /upstream column mismatch/);

  const deleteBrokenBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Delete");
  await act(async () => deleteBrokenBtn.click());
  await flush();
  assert.equal(deleteCalls.length, 0);
  assert.match(document.body.textContent, /Delete views\.broken_summary on all your computers\?/);

  const confirmNormalBtn = [...document.querySelectorAll("button")].find(
    (btn) => btn.textContent.trim() === "Delete view",
  );
  await act(async () => confirmNormalBtn.click());
  await flush();

  assert.deepEqual(deleteCalls, [{ name: "broken_summary", cascade: false }]);
  assert.match(document.body.textContent, /Could not delete view: disk full while checking dependent metadata/);
  assert.doesNotMatch(document.body.textContent, /Delete with dependents/);
  assert.equal(dom.globalMutationErrors.length, 0);

  await act(async () => okItem.click());
  const deleteOkBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Delete");
  await act(async () => deleteOkBtn.click());
  await flush();

  const confirmCascadeBtn = [...document.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Delete with dependents"),
  );
  await act(async () => confirmCascadeBtn.click());
  await flush();

  assert.deepEqual(deleteCalls.at(-1), { name: "ok_pages", cascade: true });
  assert.equal(document.querySelector("aside"), null);
});

const savedView = {
  name: "prices",
  sql: "SELECT site, price FROM pages",
  description: "Prices by site",
  updated_at: 1700000000000,
  author: "peer-1",
  columns: [
    { name: "site", data_type: "Utf8", description: "Shop" },
    { name: "price", data_type: "Float64", description: "In pounds" },
  ],
  uses: [],
  used_by: [],
  error: null,
};

async function saveDialog(t, { views = [], save, ...props }) {
  const dom = setupDom(t);
  const scope = { generation: 3, networkId: "net-3" };
  const requests = [];
  const saved = [];
  let closed = false;
  const box = ({ children }) => createElement("div", null, children);
  const { SaveViewDialog } = loader({
    "@/lib/control": {
      control: {
        listViews: async () => views,
        saveView: async (_scope, request) => {
          requests.push(request);
          return save(request);
        },
      },
    },
    "@/components/ui/dialog": { Dialog: box, DialogContent: box, DialogHeader: box, DialogTitle: box, DialogFooter: box },
  })("@/features/views/save-view-dialog");
  await dom.render(createElement(SaveViewDialog, {
    scope,
    onClose: () => { closed = true; },
    onSaved: (name) => saved.push(name),
    ...props,
  }));
  return {
    requests,
    saved,
    closed: () => closed,
    name: async (value) => act(async () => setFieldValue(document.querySelector("#view-name"), value)),
    submit: async () => {
      await act(async () => {
        document.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
      });
      await flush();
    },
  };
}

test("a new view never replaces one with the same name until that is confirmed", async (t) => {
  const ui = await saveDialog(t, {
    sql: "SELECT url FROM pages",
    save: (request) => {
      if (request.create_only) throw new Error("views.top_urls already exists");
      return { ...savedView, name: request.name };
    },
  });
  await ui.name("top_urls");
  await ui.submit();
  assert.equal(ui.requests.length, 1);
  assert.equal(ui.requests[0].create_only, true);
  assert.equal(ui.closed(), false);
  assert.ok(document.querySelector('[role="alert"]'));

  await ui.submit();
  assert.equal(ui.requests[1].create_only, false);
  assert.deepEqual(ui.saved, ["top_urls"]);
  assert.equal(ui.closed(), true);
});

test("saving an edited view keeps its description and the notes on columns it still has", async (t) => {
  const ui = await saveDialog(t, {
    views: [savedView],
    editing: "prices",
    sql: "SELECT site, currency FROM pages",
    save: (request) => ({ ...savedView, sql: request.sql, columns: [{ name: "site" }, { name: "currency" }] }),
  });
  await ui.submit();
  const { dry_run, create_only, description, column_descriptions, sql } = ui.requests.at(-1);
  assert.deepEqual({ dry_run, create_only, description, column_descriptions, sql }, {
    dry_run: false,
    create_only: false,
    description: "Prices by site",
    column_descriptions: { site: "Shop" },
    sql: "SELECT site, currency FROM pages",
  });
  assert.deepEqual(ui.saved, ["prices"]);
});

test("SQL the peer refuses is not saved, and a changed name makes a new view", async (t) => {
  let valid = false;
  const ui = await saveDialog(t, {
    views: [savedView],
    editing: "prices",
    sql: "SELECT nope FROM pages",
    save: (request) => {
      if (!valid) throw new Error("No field named nope");
      return { ...savedView, name: request.name };
    },
  });
  await ui.submit();
  assert.ok(ui.requests.every((request) => request.dry_run));
  assert.match(document.querySelector('[role="alert"]').textContent, /No field named nope/);
  assert.equal(ui.closed(), false);

  valid = true;
  await ui.name("prices_2");
  await ui.submit();
  assert.equal(ui.requests.at(-1).create_only, true);
  assert.deepEqual(ui.requests.at(-1).column_descriptions, {});
});

test("Edit opens a view's SQL for editing, and a column note is saved without touching anything else", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 1, networkId: "net-1" };
  const opened = [];
  const requests = [];
  const { ViewsWorkspace } = loader({
    "./resizable": loader({})("@/components/layout/resizable"),
    "@/lib/control": { control: { listViews: async () => [savedView], saveView: async (_scope, request) => { requests.push(request); return savedView; } } },
    "@/lib/native": { copyText: () => {}, isMac: false, shortcut: (key) => key },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: false }) },
    "@/app/research": { useOptionalResearch: () => ({ scope, openSql: (sql, options) => opened.push([sql, options]) }) },
    "@tanstack/react-router": { useNavigate: () => () => {} },
  })("@/features/views/views-screen");
  await dom.render(createElement(ViewsWorkspace, { scope }));

  const edit = [...document.querySelectorAll("button")].find((button) => button.textContent.trim() === "Edit");
  await act(async () => edit.click());
  assert.deepEqual(opened, [[savedView.sql, { view: "prices" }]]);

  await act(async () => document.querySelector('[aria-label="Edit note on price"]').click());
  const note = document.querySelector('[aria-label="Note on price"]');
  await act(async () => setFieldValue(note, "In euros"));
  await act(async () => note.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  await flush();
  assert.deepEqual(requests, [{
    name: "prices",
    sql: savedView.sql,
    description: savedView.description,
    column_descriptions: { site: "Shop", price: "In euros" },
    dry_run: false,
    create_only: false,
  }]);
});
