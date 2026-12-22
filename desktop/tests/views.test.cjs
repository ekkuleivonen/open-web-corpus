const assert = require("node:assert/strict");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");
const { act, createElement } = require("react");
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
    render: async (node) => {
      await act(async () => {
        root.render(createElement(QueryClientProvider, { client }, node));
      });
      await flush();
    },
  };
}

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
            ["datafusion", "public", "odd\"name", "BASE TABLE"],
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
    "@/components/code-editor": { CodeEditor: () => null },
    "@/components/layout/resizable": { ResizeHandle: () => null, useResizableSize: () => ({}) },
    "./sql-theme": { sqlHighlighting: [] },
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

test("TableBrowser renders horizontal separator, Views section, column descriptions, broken badge and actions", async (t) => {
  const dom = setupDom(t);
  const { TableBrowser } = loader({
    "./queries": {
      useTables: () => ({
        data: [
          { name: "pages", columns: [{ name: "url", type: "text" }, { name: "site", type: "text" }] },
          { name: "dom", columns: [{ name: "text", type: "text" }] },
        ],
        error: null,
      }),
    },
  })("@/features/query/table-browser");

  const views = [
    {
      name: "ok_pages",
      sql: "SELECT site, url FROM pages WHERE status = 200",
      description: "Healthy pages only",
      updated_at: 1700000000000,
      author: "peer-1",
      columns: [
        { name: "site", data_type: "Utf8", description: "Registered site host" },
        { name: "url", data_type: "Utf8", description: null },
      ],
      uses: [],
      used_by: ["site_counts"],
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
  assert.equal(sections.length, 3);
  assert.match(sections[0].textContent, /Corpus/);
  assert.match(sections[1].textContent, /Parsed/);
  assert.match(sections[2].className, /border-t/);
  assert.match(sections[2].textContent, /Views/);
  assert.match(sections[2].textContent, /views\.ok_pages/);
  assert.match(sections[2].textContent, /views\.broken_rollup/);
  assert.ok(document.querySelector('[aria-label="Broken view views.broken_rollup"]'));

  const okToggle = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("views.ok_pages"));
  await act(async () => okToggle.click());

  assert.match(document.body.textContent, /Registered site host/);
  assert.match(document.body.textContent, /Insert views\.ok_pages/);

  const insertQualifiedBtn = [...document.querySelectorAll("button")].find(
    (btn) => btn.textContent.trim() === "Insert views.ok_pages",
  );
  await act(async () => insertQualifiedBtn.click());

  const siteColumnBtn = [...document.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Registered site host"),
  );
  await act(async () => siteColumnBtn.click());

  await act(async () => document.querySelector('[aria-label="Preview views.ok_pages"]').click());
  await act(async () => document.querySelector('[aria-label="Inspect views.ok_pages"]').click());

  assert.deepEqual(inserted, ["views.ok_pages", "site"]);
  assert.deepEqual(previewedViews, ["ok_pages"]);
  assert.deepEqual(inspectedViews, ["ok_pages"]);
});

test("ViewsWorkspace renders explore mode, Markdown, dependencies, broken banner, Ask Agent, and cascade delete", async (t) => {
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

  const controlMock = {
    listViews: async () => [...viewsState],
    saveView: async () => {
      throw new Error("not used");
    },
    deleteView: async (_scope, request) => {
      deleteCalls.push(request);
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
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: { generation: 1, peer: { networkId: "net-1", fleetId: "fleet-1" } } }) },
    "@/features/peer/fleet": { useKnownPeers: () => () => null },
    "@/features/query/queries": { queryKeys: { tables: ["tables"] } },
    "@/app/tabs": {
      useOptionalTabs: () => ({
        scope,
        openSqlTab: (sql) => openedSql.push(sql),
        openAgentTab: (opts) => openedAgent.push(opts),
        openBrowseTab: () => {},
      }),
    },
    "@tanstack/react-router": { useNavigate: () => () => {} },
  });

  const { ViewsWorkspace } = load("@/features/views/views-screen");
  await dom.render(createElement(ViewsWorkspace, { scope }));

  assert.match(document.body.textContent, /Plain SQL views — run live over the corpus, store no extra rows/);
  assert.match(document.body.textContent, /views\.broken_summary/);
  assert.match(document.body.textContent, /views\.ok_pages/);
  assert.match(document.body.textContent, /Broken/);

  const okItem = [...document.querySelectorAll("aside button")].find((btn) =>
    btn.textContent.includes("views.ok_pages"),
  );
  await act(async () => okItem.click());

  assert.ok(document.querySelector("section h2").textContent.includes("views.ok_pages"));
  assert.ok(document.querySelector("section strong").textContent === "200 OK");
  assert.match(document.body.textContent, /Registrable site name/);

  const openSqlBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Open in SQL"));
  await act(async () => openSqlBtn.click());
  assert.deepEqual(openedSql, ["SELECT *\nFROM views.ok_pages\nLIMIT 100"]);

  const askAgentBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Ask Agent"));
  await act(async () => askAgentBtn.click());
  assert.equal(openedAgent.length, 1);
  assert.equal(openedAgent[0].contexts[0].label, "views.ok_pages");
  assert.match(openedAgent[0].contexts[0].summary, /Registrable site name/);

  const deleteBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Delete");
  await act(async () => deleteBtn.click());
  await flush();

  assert.deepEqual(deleteCalls, [{ name: "ok_pages", cascade: false }]);
  assert.match(document.body.textContent, /Other views depend on views\.ok_pages/);
  assert.match(document.body.textContent, /views\.broken_summary/);

  const depJump = [...document.querySelectorAll("section button")].find(
    (btn) => btn.textContent.trim() === "views.broken_summary",
  );
  await act(async () => depJump.click());
  assert.match(document.body.textContent, /Broken view dependency/);
  assert.match(document.body.textContent, /upstream column mismatch/);

  await act(async () => okItem.click());
  const deleteAgainBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Delete");
  await act(async () => deleteAgainBtn.click());
  await flush();

  const confirmCascadeBtn = [...document.querySelectorAll("button")].find((btn) =>
    btn.textContent.includes("Delete with dependents"),
  );
  await act(async () => confirmCascadeBtn.click());
  await flush();

  assert.deepEqual(deleteCalls.at(-1), { name: "ok_pages", cascade: true });
  assert.match(document.body.textContent, /No views saved yet/);
});

test("ViewsWorkspace create flow validates SQL via dry_run, edits column descriptions, and saves", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 2, networkId: "net-2" };
  let viewsState = [];
  const saveCalls = [];

  const controlMock = {
    listViews: async () => [...viewsState],
    saveView: async (_scope, request) => {
      saveCalls.push(request);
      if (request.sql.includes("INVALID")) {
        throw new Error("syntax error near INVALID");
      }
      const view = {
        name: request.name,
        sql: request.sql,
        description: request.description,
        updated_at: 1700000005000,
        author: "peer-local",
        columns: [
          {
            name: "site",
            data_type: "Utf8",
            description: request.column_descriptions.site ?? null,
          },
          {
            name: "page_count",
            data_type: "Int64",
            description: request.column_descriptions.page_count ?? null,
          },
        ],
        uses: [],
        used_by: [],
        error: null,
      };
      if (!request.dry_run) {
        viewsState = [view];
      }
      return view;
    },
    deleteView: async () => [],
  };

  const load = loader({
    "./resizable": loader({})("@/components/layout/resizable"),
    "@/lib/control": { control: controlMock },
    "@/lib/native": { copyText: () => {}, isMac: false, shortcut: (k) => `Ctrl+${k}` },
    "@/features/peer/queries": { useStatus: () => ({ isSuccess: true, data: { generation: 2, peer: { networkId: "net-2", fleetId: "fleet-2" } } }) },
    "@/features/peer/fleet": { useKnownPeers: () => () => null },
    "@/features/query/queries": { queryKeys: { tables: ["tables"] } },
    "@/app/tabs": { useOptionalTabs: () => null },
    "@tanstack/react-router": { useNavigate: () => () => {} },
  });

  const { ViewsWorkspace } = load("@/features/views/views-screen");
  await dom.render(createElement(ViewsWorkspace, { scope }));

  const newViewBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("New view"));
  await act(async () => newViewBtn.click());

  const nameInput = document.querySelector('[aria-label="View name"]');
  const descInput = document.querySelector('[aria-label="Description (Markdown)"]');
  const sqlInput = document.querySelector('[aria-label="SQL definition"]');

  await act(async () => {
    setFieldValue(nameInput, "site_totals");
    setFieldValue(descInput, "Counts pages per site.");
    setFieldValue(sqlInput, "SELECT INVALID FROM pages");
  });

  const validateBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Validate"));
  await act(async () => validateBtn.click());
  await flush();

  assert.equal(saveCalls.length, 1);
  assert.equal(saveCalls[0].dry_run, true);
  assert.match(document.body.textContent, /syntax error near INVALID/);

  await act(async () => {
    setFieldValue(sqlInput, "SELECT site, count(*) AS page_count FROM pages GROUP BY site");
  });
  await act(async () => validateBtn.click());
  await flush();

  assert.equal(saveCalls.length, 2);
  assert.equal(saveCalls[1].dry_run, true);
  assert.match(document.body.textContent, /SQL is valid\. 2 columns inferred/);

  const siteDescInput = document.querySelector('[aria-label="Description for site"]');
  const countDescInput = document.querySelector('[aria-label="Description for page_count"]');
  assert.ok(siteDescInput);
  assert.ok(countDescInput);

  await act(async () => {
    setFieldValue(siteDescInput, "Site domain");
    setFieldValue(countDescInput, "Total captured pages");
  });

  const form = document.querySelector("form");
  await act(async () => {
    form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  await flush();

  assert.equal(saveCalls.length, 3);
  assert.equal(saveCalls[2].dry_run, false);
  assert.deepEqual(saveCalls[2].column_descriptions, {
    site: "Site domain",
    page_count: "Total captured pages",
  });
  assert.match(document.body.textContent, /views\.site_totals/);
  assert.match(document.body.textContent, /Total captured pages/);
});

test("SaveViewDialog prefills SQL from SQL bench, validates, and saves view", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 3, networkId: "net-3" };
  const requests = [];
  const savedViews = [];
  let closed = false;

  const controlMock = {
    saveView: async (_scope, request) => {
      requests.push(request);
      return {
        name: request.name,
        sql: request.sql,
        description: request.description,
        updated_at: 1700000010000,
        author: "peer-local",
        columns: [{ name: "url", data_type: "Utf8", description: request.column_descriptions.url ?? null }],
        uses: [],
        used_by: [],
        error: null,
      };
    },
  };

  const { SaveViewDialog } = loader({
    "@/lib/control": { control: controlMock },
    "@/features/query/queries": { queryKeys: { tables: ["tables"] } },
    "@/components/ui/dialog": {
      Dialog: ({ open, children }) => (open ? createElement("div", { role: "dialog" }, children) : null),
      DialogContent: ({ children }) => createElement("div", null, children),
      DialogHeader: ({ children }) => createElement("header", null, children),
      DialogTitle: ({ children }) => createElement("h2", null, children),
      DialogDescription: ({ children }) => createElement("p", null, children),
    },
  })("@/features/views/save-view-dialog");

  await dom.render(
    createElement(SaveViewDialog, {
      open: true,
      scope,
      initialSql: "SELECT url FROM pages LIMIT 10",
      onClose: () => {
        closed = true;
      },
      onSaved: (view) => savedViews.push(view),
    }),
  );

  assert.equal(document.querySelector('[aria-label="SQL definition"]').value, "SELECT url FROM pages LIMIT 10");
  await act(async () => {
    setFieldValue(document.querySelector('[aria-label="View name"]'), "top_urls");
    setFieldValue(document.querySelector('[aria-label="Description (Markdown)"]'), "Top ten URLs.");
  });

  const validateBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Validate"));
  await act(async () => validateBtn.click());
  await flush();
  assert.equal(requests.length, 1);
  assert.equal(requests[0].dry_run, true);

  const form = document.querySelector("form");
  await act(async () => {
    form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  await flush();

  assert.equal(requests.length, 2);
  assert.equal(requests[1].dry_run, false);
  assert.equal(requests[1].name, "top_urls");
  assert.equal(savedViews.length, 1);
  assert.equal(closed, true);
});
