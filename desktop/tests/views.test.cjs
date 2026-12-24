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
  assert.match(document.body.textContent, /Delete views\.ok_pages across your fleet\?/);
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
  assert.match(document.body.textContent, /Delete views\.broken_summary across your fleet\?/);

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
  assert.match(document.body.textContent, /No views yet\./);
});

test("ViewsWorkspace create flow enforces create_only overwrite guard, validates via dry_run, and saves", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 2, networkId: "net-2" };
  let viewsState = [
    {
      name: "existing_view",
      sql: "SELECT site FROM pages",
      description: "Already exists",
      updated_at: 1700000000000,
      author: "peer-local",
      columns: [{ name: "site", data_type: "Utf8", description: null }],
      uses: [],
      used_by: [],
      error: null,
    },
  ];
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
        viewsState = [...viewsState.filter((entry) => entry.name !== view.name), view];
      }
      return view;
    },
    deleteView: async () => [],
  };

  const load = loader({
    "./resizable": loader({})("@/components/layout/resizable"),
    "@/lib/control": { control: controlMock },
    "@/lib/native": { copyText: () => {}, isMac: false, shortcut: (k) => `Ctrl+${k}` },
    "@/features/peer/queries": {
      useStatus: () => ({ isSuccess: true, data: { generation: 2, peer: { networkId: "net-2", fleetId: "fleet-2" } } }),
    },
    "@/features/query/queries": { useTables: () => ({ data: [] }) },
    "@/app/research": { useOptionalResearch: () => null },
    "@tanstack/react-router": { useNavigate: () => () => {} },
  });

  const { ViewsWorkspace } = load("@/features/views/views-screen");
  await dom.render(createElement(ViewsWorkspace, { scope }));

  const newViewBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("New view"));
  await act(async () => newViewBtn.click());

  const nameInput = document.querySelector('[aria-label="View name"]');
  const descInput = document.querySelector('[aria-label="Description (Markdown)"]');
  const sqlInput = document.querySelector('[aria-label="SQL definition"]');

  assert.doesNotMatch(document.body.textContent, /Lowercase letters, digits and underscores/);
  assert.doesNotMatch(document.body.textContent, /Plain SQL view/);

  await act(async () => {
    setFieldValue(nameInput, "existing_view");
    setFieldValue(sqlInput, "SELECT site, count(*) AS page_count FROM pages GROUP BY site");
  });

  assert.match(document.body.textContent, /views\.existing_view already exists/);
  const replaceSubmit = document.querySelector('button[type="submit"]');
  assert.equal(replaceSubmit.disabled, true);

  const replaceCheckbox = document.querySelector('input[type="checkbox"]');
  assert.ok(replaceCheckbox !== null);
  await act(async () => replaceCheckbox.click());
  assert.equal(replaceSubmit.disabled, false);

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
  assert.equal(dom.globalMutationErrors.length, 0);

  await act(async () => {
    setFieldValue(sqlInput, "SELECT site, count(*) AS page_count FROM pages GROUP BY site");
  });
  await act(async () => validateBtn.click());
  await flush();

  assert.equal(saveCalls.length, 2);
  assert.equal(saveCalls[1].dry_run, true);
  assert.deepEqual(saveCalls[1].column_descriptions, {});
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
  assert.equal(saveCalls[2].create_only, true);
  assert.deepEqual(saveCalls[2].column_descriptions, {
    site: "Site domain",
    page_count: "Total captured pages",
  });
  assert.match(document.body.textContent, /views\.site_totals/);
  assert.match(document.body.textContent, /Total captured pages/);
});

test("ViewsWorkspace edit flow preserves matching column descriptions when repairing a broken view and drops stale columns", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 4, networkId: "net-4" };
  let viewsState = [
    {
      name: "broken_pages",
      sql: "SELECT site, obsolete_col FROM pages",
      description: "Needs repair",
      updated_at: 1700000000000,
      author: "peer-local",
      columns: [
        { name: "site", data_type: "Utf8", description: "Registrable site host" },
        { name: "obsolete_col", data_type: "Utf8", description: "Removed column" },
      ],
      uses: [],
      used_by: [],
      error: "column obsolete_col not found",
    },
  ];
  const saveCalls = [];

  const controlMock = {
    listViews: async () => [...viewsState],
    saveView: async (_scope, request) => {
      saveCalls.push(request);
      const view = {
        name: request.name,
        sql: request.sql,
        description: request.description,
        updated_at: 1700000020000,
        author: "peer-local",
        columns: [
          { name: "site", data_type: "Utf8", description: request.column_descriptions.site ?? null },
          { name: "url", data_type: "Utf8", description: request.column_descriptions.url ?? null },
        ],
        uses: [],
        used_by: [],
        error: null,
      };
      if (!request.dry_run) viewsState = [view];
      return view;
    },
    deleteView: async () => [],
  };

  const load = loader({
    "./resizable": loader({})("@/components/layout/resizable"),
    "@/lib/control": { control: controlMock },
    "@/lib/native": { copyText: () => {}, isMac: false, shortcut: (k) => `Ctrl+${k}` },
    "@/features/peer/queries": {
      useStatus: () => ({ isSuccess: true, data: { generation: 4, peer: { networkId: "net-4", fleetId: "fleet-4" } } }),
    },
    "@/features/query/queries": { useTables: () => ({ data: [] }) },
    "@/app/research": { useOptionalResearch: () => null },
    "@tanstack/react-router": { useNavigate: () => () => {} },
  });

  const { ViewsWorkspace } = load("@/features/views/views-screen");
  await dom.render(createElement(ViewsWorkspace, { scope }));

  const editBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.trim() === "Edit");
  await act(async () => editBtn.click());

  const sqlInput = document.querySelector('[aria-label="SQL definition"]');
  await act(async () => {
    setFieldValue(sqlInput, "SELECT site, url FROM pages");
  });

  const validateBtn = [...document.querySelectorAll("button")].find((btn) => btn.textContent.includes("Validate"));
  await act(async () => validateBtn.click());
  await flush();

  assert.equal(saveCalls[0].dry_run, true);
  assert.deepEqual(saveCalls[0].column_descriptions, {});
  assert.equal(document.querySelector('[aria-label="Description for site"]').value, "Registrable site host");
  assert.ok(document.querySelector('[aria-label="Description for obsolete_col"]') === null);

  const form = document.querySelector("form");
  await act(async () => {
    form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  await flush();

  assert.equal(saveCalls[1].dry_run, false);
  assert.equal(saveCalls[1].create_only, false);
  assert.deepEqual(saveCalls[1].column_descriptions, { site: "Registrable site host" });
});

test("SaveViewDialog prefills SQL from SQL bench, handles create_only conflict, and saves view", async (t) => {
  const dom = setupDom(t);
  const scope = { generation: 3, networkId: "net-3" };
  const requests = [];
  const savedViews = [];
  let closed = false;

  const controlMock = {
    listViews: async () => [],
    saveView: async (_scope, request) => {
      requests.push(request);
      if (!request.dry_run && request.create_only) {
        throw new Error("views.top_urls already exists");
      }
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
    "@/features/query/queries": { useTables: () => ({ data: [] }) },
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

  assert.doesNotMatch(document.body.textContent, /Plain SQL view/);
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
  assert.equal(requests[1].create_only, true);
  assert.equal(closed, false);
  assert.match(document.body.textContent, /views\.top_urls already exists/);

  const replaceCheckbox = document.querySelector('input[type="checkbox"]');
  await act(async () => replaceCheckbox.click());
  await act(async () => {
    form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  });
  await flush();

  assert.equal(requests.length, 3);
  assert.equal(requests[2].dry_run, false);
  assert.equal(requests[2].create_only, false);
  assert.equal(requests[2].name, "top_urls");
  assert.equal(savedViews.length, 1);
  assert.equal(closed, true);
});
