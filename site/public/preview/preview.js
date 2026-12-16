(() => {
  const root = document.getElementById("try-owc");
  const $ = (s) => root.querySelector(s),
    all = (s) => Array.from(root.querySelectorAll(s));
  const { icons, siteLayout, countries: paths } = owcPreview;
  const items = {
    network: ["Network", icons.Globe, network, "Northern Atlas"],
    explore: ["Explore", icons.Compass, explore],
    query: ["Query", icons.SquareTerminal, query, "Read-only SQL over indexed data on this network"],
    crawls: ["Crawls", icons.Workflow, crawls, "Active first, then newest"],
    fleet: ["My fleet", icons.Server, fleet, "Northern Atlas"],
    logs: ["Logs", icons.ScrollText, logs, "This computer · Northern Atlas · Newest first"],
  };
  const button = (action, txt, css = "act", attrs = "") =>
    `<button type="button" class="${css}" data-action="${action}" ${attrs}>${txt}</button>`;
  const segments = (cmd, labels, k) =>
    `<div class="segments">${labels.map((v, i) => button(cmd + ":" + i, v, "", `aria-pressed="${i === k}"`)).join("")}</div>`;
  const right = icons.ChevronRight,
    down = icons.ChevronDown;
  const esc = (x) => String(x).replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  const num = (n) => Number(n).toLocaleString("en-US");
  const linkedSites = [
    ["atlas", 0],
    ["openmaps", 741],
    ["library", 546],
    ["weather", 402],
    ["trails", 287],
    ["museum", 186],
    ["rail", 98],
    ["maps", 67],
    ["news", 24],
  ];
  const sites = linkedSites.map(([s]) => s + ".test");
  const places = ["Helsinki", "Espoo", "Hanko", "Jyväskylä", "Oulu", "Porvoo", "Tampere", "Turku"];
  const section = [
    "places",
    "cities",
    "collections",
    "forecast",
    "routes",
    "exhibitions",
    "stations",
    "places",
    "local",
  ];
  const slug = (i) => places[i].toLowerCase().replaceAll("ä", "a");
  const time = [
    "16 Dec 2026, 02:35:28 UTC",
    "15 Dec 2026, 03:05:47 UTC",
    "14 Dec 2026, 03:36:06 UTC",
    "13 Dec 2026, 04:06:25 UTC",
    "12 Dec 2026, 04:36:44 UTC",
  ];
  const coverage = "Coverage: 184,290 of 184,290 archived captures.";
  let workspace = "explore",
    layer = 0,
    centreIndex = 0,
    site = 0,
    city = 0,
    day = 0,
    tag = "h1",
    tree = 0,
    activeTable = 0,
    draft = null,
    ran = true,
    member = 1,
    log = 0,
    crawl = 0,
    interval = 24,
    metric = 0,
    region = "",
    dispose = () => {},
    selectedSite = -1;
  const currentSite = () => sites[site],
    centre = () => sites[centreIndex],
    url = (i = city) => `https://${currentSite()}/${section[site]}/${slug(i)}`;
  const box = $("#workspace");
  const layers = ["Sites", "Pages", "Captures", "Elements"];
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const preview = $(".mini");

  function settle() {
    preview.style.removeProperty("transform");
  }
  root.addEventListener("pointermove", (e) => {
    if (e.pointerType !== "mouse" || reduced.matches) {
      settle();
      return;
    }
    if (e.buttons) return;
    const r = root.getBoundingClientRect();
    const x = Math.max(-1, Math.min(1, (2 * (e.clientX - r.left)) / r.width - 1));
    const y = Math.max(-1, Math.min(1, (2 * (e.clientY - r.top)) / r.height - 1));
    preview.style.transform = `rotateX(${2 * y}deg) rotateY(${-2.8 * x}deg)`;
  });
  root.addEventListener("pointerdown", (e) => {
    if (e.pointerType !== "mouse") settle();
  });
  root.addEventListener("pointerleave", settle);
  root.addEventListener("pointercancel", settle);
  root.addEventListener("keydown", settle);
  window.addEventListener("blur", settle);
  document.addEventListener("visibilitychange", settle);
  reduced.addEventListener("change", settle);
  $(".computer").insertAdjacentHTML("beforeend", down);
  $("#switch").innerHTML = Object.entries(items)
    .map(([key, [name, svg]]) => button("go:" + key, svg + name, ""))
    .join("");

  function display(slide = false) {
    dispose();
    dispose = () => {};
    all("#switch button").forEach((b) => {
      if (b.dataset.action === "go:" + workspace) b.setAttribute("aria-current", "page");
      else b.removeAttribute("aria-current");
    });
    const [title, symbol, render, subtitle] = items[workspace];
    const options = Object.entries(items)
      .map(([key, [name]]) => `<option value="${key}" ${key === workspace ? "selected" : ""}>${name}</option>`)
      .join("");
    $("#title").innerHTML = `
      <div class="app-title desktop">${title}</div>
      <label class="menu phone">${symbol}${title}${down}<select aria-label="Workspace">${options}</select></label>
      <div class="subhead">${subtitle ?? layers[layer]}</div>`;
    $("#title select").onchange = (e) => {
      go(e.target.value);
      $("#title select").focus({ preventScroll: true });
    };
    $("#actions").innerHTML = "";
    box.replaceChildren();
    render();
    if (slide) {
      $(".plane")?.classList.add("slide");
      box.tabIndex = -1;
      box.focus({ preventScroll: true });
    }
  }

  function go(key) {
    workspace = key;
    display();
  }

  function view(n) {
    layer = n;
    workspace = "explore";
    display(true);
  }

  function explore() {
    const names = [centre(), url(), time[day]];
    const rails = names
      .slice(0, layer)
      .map((name, i) =>
        button(
          "back:" + i,
          `${[icons.Globe, icons.FileText, icons.Clock3][i]}<span>${layers[i]} · ${name}</span>${icons.ChevronLeft}`,
          "rail",
          `title="Back to ${layers[i]}"`,
        ),
      )
      .join("");
    box.innerHTML = `<div class="group">${rails}<div class="plane"></div></div>`;
    const pane = $(".plane");
    if (layer === 0) {
      pane.innerHTML = `
        <div class="stack sites">
          <form class="flex" role="search">
            <input class="field" aria-label="Search sample sites" type="search" maxlength="120"
              value="${centre()}" autocapitalize="none" spellcheck="false">
            <button class="act primary" type="submit">${icons.Search}Search</button>
          </form>
          <div class="note">Site · ${coverage}</div>
          <div class="hint" aria-live="polite"></div>
          <div class="site-graph" role="group" aria-label="Sites linked from ${centre()}"></div>
        </div>`;
      $(".sites form").onsubmit = (e) => {
        e.preventDefault();
        const val = $(".sites input")
          .value.toLowerCase()
          .trim()
          .replace(/^https?:\/\//, "")
          .replace(/^www\./, "")
          .split("/")[0];
        const found = sites.findIndex((s) => s === val || s === val + ".test");
        if (found >= 0) {
          site = centreIndex = found;
          selectedSite = -1;
          display();
          $(".centre").focus({ preventScroll: true });
          return;
        }
        dispose();
        const matches = sites.filter((s) => s.includes(val));
        $(".hint").textContent = matches.length
          ? "Choose a sample site."
          : "No matching sample sites. Try one of these:";
        const choices = matches.length ? matches : sites;
        const buttons = choices.map((name) =>
          button("search:" + sites.indexOf(name), icons.Globe + name + right, "item"),
        );
        $(".site-graph, .suggestions").outerHTML = `<div class="scroll suggestions">${buttons.join("")}</div>`;
      };
      graph();
      return;
    }
    if (layer === 1) {
      const rows = places
        .map((s, i) =>
          button("city:" + i, `${icons.FileText}<span class="mono truncate">${url(i)}</span>${right}`, "item"),
        )
        .join("");
      pane.innerHTML = `
        <div class="scroll pad">
          <div class="mono">${currentSite()}</div>
          <div class="note">Hosts · ${coverage}</div>
          <div class="filetree">
            <details open>
              <summary>${right}${icons.FolderOpen}${currentSite()}</summary>
              <div class="stem">
                <details open>
                  <summary>${right}${icons.FolderOpen}${section[site]}/</summary>
                  <div class="stem">${rows}</div>
                </details>
              </div>
            </details>
          </div>
        </div>`;
      return;
    }
    if (layer === 2) {
      const events = time
        .map((t, i) =>
          button(
            "capture:" + i,
            `<span class="bullet ${i === 3 ? "bad" : ""}"></span>
             <span>${t}<br>${i === 3 ? '<span class="amber">HTTP 503 · Unavailable</span>' : "HTTP 200 · html"}</span>
             <span class="minor">${["Unchanged", "Changed", "", "", ""][i]}</span>${right}`,
            "item event",
          ),
        )
        .join("");
      pane.innerHTML = `
        <div class="scroll pad">
          <div class="mono truncate" title="${url()}">${url()}</div>
          <div class="note">Captures · ${coverage}</div>
          <div class="quiet">Newest first · Changes compare document bytes with the next capture below.</div>
          <div class="timeline">${events}</div>
        </div>`;
      return;
    }
    const info = `
      <div class="meta">
        <span>URL</span><span class="mono">${url()}</span>
        <span>Observed</span><span>${time[day]}</span>
        <span>Outcome</span><span class="mono">${day === 3 ? "HTTP 503" : "HTTP 200 · text/html"}</span>
      </div><hr class="rule">`;
    if (day === 3) {
      pane.innerHTML = `
        <div class="scroll pad">${info}
          <div class="amber">The site was unavailable. No document was saved.</div><br>
          ${button("back:2", icons.ArrowLeft + "Other captures")}
        </div>`;
      return;
    }
    const html = (n, key = "", v = "") =>
      `<span class="code">&lt;<b>${n}</b>${key ? ` <em>${key}</em>=<u>"${v}"</u>` : ""}&gt;</span>`;
    const branch = (txt, body) =>
      `<details open><summary>${right}${txt}</summary><div class="stem">${body}</div></details>`;
    const leaf = (n, label, text) =>
      button("pick:" + n, down + label, "item" + (tag === n ? " picked" : ""), `aria-pressed="${tag === n}"`) +
      `<div class="leaf mono"><span class="minor">text</span> ${esc(text)}</div>`;
    const htmlTree = branch(
      html("html", "lang", "en"),
      branch(
        html("body"),
        branch(
          html("main", "id", "place"),
          leaf("h1", html("h1", "class", "place-name"), heading(city)) +
            leaf("p", html("p", "class", "summary"), description(city)),
        ),
      ),
    );
    const jsonTree = branch(
      '<span class="code">{ }</span> Object',
      ["name", "country"]
        .map((k, i) =>
          button(
            "pick:" + k,
            `<span class="code"><b>"${k}"</b>: <u>"${i ? "Finland" : places[city]}"</u></span>`,
            "item" + (tag === k ? " picked" : ""),
            `aria-pressed="${tag === k}"`,
          ),
        )
        .join(""),
    );
    pane.innerHTML = `
      <div class="scroll pad">${info}${segments("tree", ["DOM", "Embedded JSON"], tree)}
        <div class="tree">${tree ? jsonTree : htmlTree}</div>
      </div>
      <div class="tail">
        <span class="minor" id="match-label">${matchLabel()}</span>
        ${button("match", icons.SquareTerminal + "Find matching elements in SQL", "act primary")}
      </div>`;
  }

  function heading(i) {
    return (
      places[i] +
      ["", " on the map", " collections", " weather", " trails", " exhibitions", " station", " maps", " news"][site] +
      (day >= 2 && i === city ? " · Finland" : "")
    );
  }

  function description(i) {
    return i === 0
      ? day < 2
        ? "Finland’s capital sits on the shore of the Gulf of Finland."
        : "The capital of Finland."
      : `Explore ${places[i]}, Finland.`;
  }

  function matchLabel() {
    return `${tree ? "$." + tag : "&lt;" + tag + "&gt;"} · Across ${currentSite()}`;
  }

  function graph() {
    const el = $(".site-graph"),
      hint = $(".hint");
    const ids = [centreIndex, ...linkedSites.map((r, i) => i).filter((i) => i !== centreIndex)];
    const sources = ids
      .slice(1)
      .map((id, i) =>
        centreIndex ? Math.floor([205, 154, 131, 92, 67, 47, 31, 12][i] / Math.sqrt(centreIndex)) : linkedSites[id][1],
      );
    const name = (i) => sites[ids[i]],
      total = (i) => num(sources[i - 1]);
    const hintText = (i) =>
      i > 0
        ? `${name(i)} · Linked from ${total(i)} URLs on ${centre()}`
        : i === 0
          ? `${centre()} · Open pages`
          : "Choose a site to open its pages. Arrows count distinct source URLs.";
    const centreContours =
        "M-3 32C15 30 27 39 50 29S77 21 96 24M-3 26C16 23 27 34 47 24S70 14 96 18M-3 20C18 16 26 29 44 19S72 8 97 12M-3 15C20 9 24 24 41 13S71 2 96 6M-3 10C18 3 24 18 38 8S70 -5 95 0M0 5C20 -2 19 13 36 2S68 -12 95 -6M7 0C19 -6 21 5 34 -4S57 -15 82 -16",
      big =
        "M-1 11C9 11 9 5 17 -2M-2 17C17 17 10 0 26 0M-1 23C22 21 12 4 33 4M-2 29C14 29 20 23 23 16S31 9 42 9M3 35C35 31 20 13 44 15M10 39C38 35 25 19 44 21M20 42C40 37 31 26 43 26",
      small =
        "M-2 14C15 14 9 -2 25 -2M-2 23C22 23 12 4 39 4M-3 32C32 32 16 12 46 12M5 41C38 41 24 20 45 20M20 46C44 43 30 28 48 28";
    const nodes = ids
      .map((id, i) => {
        const hash = Array.from(name(i)).reduce((v, c) => (v * 31 + c.charCodeAt(0)) >>> 0, 7);
        const face = i
          ? `<svg viewBox="0 0 40 40" aria-hidden="true"><path d="${sources[i - 1] >= sources[0] / 4 ? big : small}" transform="rotate(${(hash % 63) - 31} 20 20)" vector-effect="non-scaling-stroke"/></svg>`
          : `<svg viewBox="0 0 92 92" aria-hidden="true"><path d="${centreContours}"/><path d="${centreContours}" transform="rotate(180 46 46)"/></svg>`;
        return `<button type="button" class="${i ? "linked" : "centre"}" aria-pressed="${selectedSite === id}" aria-label="Open pages on ${name(i)}" title="${hintText(i)}">${face}<span class="truncate">${name(i)}</span></button>`;
      })
      .join("");
    const marker = (id, color) =>
      `<marker id="${id}" markerUnits="userSpaceOnUse" markerWidth="7" markerHeight="8" refX="7" refY="4" orient="auto"><path d="M0 0L7 4L0 8Z" fill="${color}"/></marker>`;
    const edges = sources.map(
      (count) => `
      <g><line stroke="var(--edge)" marker-end="url(#plain)"/>
        <text text-anchor="middle" dy="0.35em">${count}</text>
      </g>`,
    );
    el.innerHTML = `<svg aria-hidden="true">
      <defs>${marker("plain", "var(--edge)")}${marker("hot", "var(--blue)")}</defs>
      ${edges.join("")}
    </svg>${nodes}`;
    const buttons = all(".site-graph button"),
      lines = all(".site-graph line"),
      labels = all(".site-graph text");
    let layout,
      held = -1,
      drag = null,
      busy = false,
      frame = 0,
      last = 0,
      visible = true,
      done = false;
    function draw(t = performance.now(), instant = false) {
      cancelAnimationFrame(frame);
      if (!layout || !visible || document.hidden || done) return;
      if (!reduced.matches) frame = requestAnimationFrame(draw);
      if (!instant && t - last < (layout.moving() ? 15 : 58)) return;
      last = t;
      const points = layout.tick(t, reduced.matches);
      points.forEach(({ x, y, ux, uy, labelWidth, sources: pos }, i) => {
        const b = buttons[i];
        b.style.transform = `translate3d(${x}px,${y}px,0)`;
        if (!i) return;
        b.style.setProperty("--label-width", labelWidth + "px");
        const line = lines[i - 1],
          label = labels[i - 1],
          r = layout.points[i].radius + (i === held ? 5 : 0);
        for (const [key, val] of Object.entries({ x1: points[0].x, y1: points[0].y, x2: x + ux * r, y2: y + uy * r }))
          line.setAttribute(key, val);
        label.style.visibility = pos ? "visible" : "hidden";
        if (pos) {
          label.setAttribute("x", pos.x);
          label.setAttribute("y", pos.y);
        }
      });
    }
    function resize() {
      if (!el.clientWidth || !el.clientHeight || done) return;
      layout = siteLayout(sources, el.clientWidth, el.clientHeight, false);
      layout.tick(0, true);
      layout.pin(held);
      layout.points.forEach((p, i) => {
        buttons[i].style.setProperty("--radius", p.radius + "px");
        buttons[i].classList.toggle("above", p.above);
      });
      draw(performance.now(), true);
    }
    function hold(i) {
      if (done || drag || held === i) return;
      held = i;
      hint.textContent = hintText(i);
      buttons.forEach((b, k) => {
        b.dataset.active = k === i;
      });
      lines.forEach((l, k) => {
        const hot = k + 1 === i;
        l.parentElement.dataset.active = hot;
        l.setAttribute("stroke", hot ? "var(--blue)" : "var(--edge)");
        l.setAttribute("stroke-width", hot ? "2" : "1");
        l.setAttribute("marker-end", hot ? "url(#hot)" : "url(#plain)");
      });
      layout?.pin(i);
      draw(performance.now(), true);
    }
    buttons.forEach((b, i) => {
      b.onfocus = () => hold(i);
      b.onblur = () => hold(-1);
      b.onpointerenter = (e) => {
        if (e.pointerType !== "touch") hold(i);
      };
      b.onpointerleave = () => hold(buttons.findIndex((v) => v.matches(":focus-visible")));
      b.onpointerdown = (e) => {
        if (e.button || drag) return;
        hold(i);
        busy = false;
        drag = { x: e.clientX, y: e.clientY, id: e.pointerId };
        b.setPointerCapture(e.pointerId);
      };
      b.onpointermove = (e) => {
        if (drag?.id !== e.pointerId) return;
        const dx = e.clientX - drag.x,
          dy = e.clientY - drag.y;
        if (!busy && Math.hypot(dx, dy) < 5) return;
        busy = true;
        drag.x = e.clientX;
        drag.y = e.clientY;
        layout.pin(i, dx, dy);
        draw(performance.now(), true);
      };
      b.onpointerup =
        b.onlostpointercapture =
        b.onpointercancel =
          (e) => {
            if (drag?.id === e.pointerId) {
              drag = null;
              hold(-1);
            }
          };
      b.onclick = (e) => {
        if (e.detail && busy) return;
        site = selectedSite = ids[i];
        view(1);
      };
    });
    hint.textContent = hintText(-1);
    resize();
    const ro = new ResizeObserver(resize),
      io = new IntersectionObserver(([v]) => {
        visible = v.isIntersecting;
        draw(performance.now(), true);
      });
    ro.observe(el);
    io.observe(el);
    document.addEventListener("visibilitychange", resize);
    reduced.addEventListener("change", resize);
    dispose = () => {
      done = true;
      cancelAnimationFrame(frame);
      ro.disconnect();
      io.disconnect();
      document.removeEventListener("visibilitychange", resize);
      reduced.removeEventListener("change", resize);
    };
  }
  const tables = ["hosts", "pages", "captures", "documents", "dom", "links", "json", "csv", "crawls"];
  const patterns = sites.map((s) => s + "/*"),
    statuses = [
      "crawling",
      "indexing",
      "completed",
      "completed",
      "completed",
      "failed",
      "completed",
      "completed",
      "completed",
    ];
  const totalSaved = [3039, 11809, 11273, 10737, 10201, 9665, 9129, 8593, 8057];

  function sample(index) {
    const rows = places.map((_, i) => i);
    const p = (i) => "https://atlas.test/places/" + slug(i);
    const basic = [
      [
        "site, host, pages, captures",
        sites.map((s, i) => [s, s, num(7210 - i * 346), num(12034 - i * 486)]),
        "ORDER BY pages DESC",
      ],
      ["url, last_attempt_http_status", rows.map((i) => [p(i), 200]), "WHERE site = 'atlas.test'"],
      [
        "url, http_status, flagged",
        time.map((t, i) => [p(0), i === 3 ? 503 : 200, i === 3 ? "true" : "false"]),
        `WHERE url = '${p(0)}'\nORDER BY observed_at DESC`,
      ],
      ["capture_id, parse_error", rows.map((i) => [`${(2183737469 + i).toString(16)}…`, "NULL"]), ""],
      ["name, text", rows.map((i) => ["h1", places[i]]), "WHERE name = 'h1'"],
      ["raw_href, anchor_text", rows.map((i) => ["/places/" + slug(i), places[i]]), ""],
      ["path, raw", rows.map((i) => ['["name"]', JSON.stringify(places[i])]), `WHERE path = '["name"]'`],
      ["row_index, raw", rows.map((i) => [i, places[i] + ",Finland"]), ""],
      [
        "pattern, status, archived",
        sites.map((s, i) => [patterns[i], statuses[i], num(totalSaved[i])]),
        "ORDER BY started_at DESC",
      ],
    ][index];
    return {
      sql: `SELECT ${basic[0]}\nFROM ${tables[index]}\n${basic[2] ? basic[2] + "\n" : ""}LIMIT ${basic[1].length}`,
      cols: basic[0].split(", "),
      rows: basic[1],
    };
  }

  function matchingElements() {
    const compare = tree ? `e.path = '["${tag}"]'` : `e.kind = 'element' AND e.name = '${tag}'`;
    const rows = places.map((name, i) => [
      url(i),
      tree ? JSON.stringify(tag === "name" ? name : "Finland") : tag === "h1" ? heading(i) : description(i),
    ]);
    return {
      sql: `SELECT c.url, e.${tree ? "raw" : "text"}\nFROM captures c JOIN ${tree ? "json" : "dom"} e USING (capture_id)\nWHERE c.site = '${currentSite()}'\n  AND ${compare}\nORDER BY c.observed_at DESC, c.capture_id\nLIMIT 8`,
      cols: ["url", tree ? "raw" : "text"],
      rows,
    };
  }

  function table(cols, rows, numeric = false) {
    const cells = (data, tag) =>
      data.map((v, i) => `<${tag}${numeric && i ? ' class="r"' : ""}>${esc(v)}</${tag}>`).join("");
    return `<table class="${numeric ? "numbers" : "mono"}">
      <thead><tr>${cells(cols, "th")}</tr></thead>
      <tbody>${rows.map((row) => `<tr>${cells(row, "td")}</tr>`).join("")}</tbody>
    </table>`;
  }

  function query() {
    const q = draft || sample(activeTable);
    const sql = esc(q.sql).replace(/'[^']*'|\b(SELECT|WHERE|ORDER BY|LIMIT|USING|DESC|JOIN|FROM|AND)\b|\d+/g, (v) =>
      v.startsWith("'") ? `<em>${v}</em>` : /^\d/.test(v) ? `<i>${v}</i>` : `<b>${v}</b>`,
    );
    $("#actions").innerHTML =
      (draft ? button("return", icons.ArrowLeft + '<span class="wide">Back to </span>Explore') : "") +
      button("run", icons.Play + "Run", "act primary");
    const menu = tables
      .map(
        (t, i) =>
          ([0, 4, 8].includes(i) ? `<div class="minor">${{ 0: "Corpus", 4: "Parsed", 8: "Other" }[i]}</div>` : "") +
          button(
            "table:" + i,
            `${right}<span class="mono expand">${t}</span><span class="minor">${[8, 7, 21, 3, 15, 7, 9, 4, 11][i]}</span>`,
            "item" + (i === activeTable && !draft ? " picked" : ""),
          ),
      )
      .join("");
    const options = tables.map(
      (name, i) => `<option value="${i}" ${!draft && i === activeTable ? "selected" : ""}>${name}</option>`,
    );
    const result = ran
      ? `<div class="table-wrap">${table(q.cols, q.rows)}</div>`
      : `
      <div class="pad">
        <div class="note">Or start from one of these</div>
        <div class="flex" style="flex-wrap:wrap">
          ${button("table:0", "Hosts by page count")}${button("table:2", "Latest captures")}
        </div>
      </div>`;
    box.innerHTML = `
      <div class="group">
        <div class="plane">
          <pre class="sql">${sql}</pre>
          <div class="runinfo split">
            <span>${ran ? q.rows.length + " sample rows" : "SQL draft · Select Run to see sample results"}</span>
            <span class="narrow-table">
              <select class="field" aria-label="Sample table" id="table-picker">
                ${draft ? '<option value="-1">Explore draft</option>' : ""}${options.join("")}
              </select>
            </span>
          </div>
          ${result}
        </div>
        <div class="panel qside scroll">${menu}</div>
      </div>`;
    $("#table-picker").onchange = (e) => {
      if (+e.target.value >= 0) selectTable(+e.target.value);
      $("#table-picker").focus({ preventScroll: true });
    };
  }

  function selectTable(i) {
    activeTable = i;
    draft = null;
    ran = true;
    display();
  }
  const countries = [
    "US",
    "FI",
    "CA",
    "GB",
    "SE",
    "DE",
    "FR",
    "AU",
    "IN",
    "BR",
    "JP",
    "ZA",
    "IT",
    "ES",
    "PL",
    "NO",
    "AR",
    "MX",
    "NL",
    "NZ",
    "KR",
    "PT",
  ];
  const geoNames = new Intl.DisplayNames("en", { type: "region" });
  const amounts = [20, 12, 9, 8, 7, 6, 5, 5, 4, 3, 3, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1];
  const metrics = ["Peers", "CPU", "Memory", "Additional storage"];
  const unit = ["", " cores", " GiB", " GiB"];
  const values = (i) => [
    amounts[i],
    amounts[i] * ((i % 5) + 2),
    amounts[i] * (8 + (i % 4) * 4),
    amounts[i] * (80 + (i % 7) * 40),
  ];

  function network() {
    const selected = countries.indexOf(region);
    const sums = metrics.map((_, k) => amounts.reduce((n, a, i) => n + values(i)[k], [1, 4, 8, 120][k]));
    const cap = Math.max(...amounts.map((_, i) => values(i)[metric]));
    const fmt = (n, k) => (k > 1 && n >= 1024 ? `${(n / 1024).toFixed(1)} TiB` : num(n) + unit[k]);
    const fig = selected === -1 ? sums : values(selected);
    const facts = [
      selected < 0 ? ["Known IP countries", countries.length] : ["Peers", fig[0]],
      ...metrics.slice(1).map((name, i) => [name, fmt(fig[i + 1], i + 1)]),
    ];
    const svg = Object.entries(paths)
      .map(([k, d]) => {
        const i = countries.indexOf(k),
          n = i < 0 ? null : values(i)[metric];
        const fill = i < 0 ? "#222" : `color-mix(in srgb, var(--blue) ${22 + (78 * n) / cap}%,var(--desk))`;
        return `<path d="${d}" fill-rule="evenodd" fill="${fill}" ${i < 0 ? "" : `data-place="${k}"`}
          ${k === region ? 'stroke="#fff" stroke-width="4"' : ""}>
          <title>${geoNames.of(k)} · ${i < 0 ? "No reports" : fmt(n, metric)}</title>
        </path>`;
      })
      .join("");
    const options = countries.map(
      (k) => `<option value="${k}" ${region === k ? "selected" : ""}>${geoNames.of(k)}</option>`,
    );
    box.innerHTML = `
      <div class="scroll pad" style="height:100%">
        <div class="large">${sums[0]} peers from 66 fleets reported in the last 6 hours</div>
        <div class="note">Self-reported figures may be incomplete. Reporting doesn’t mean a peer is online.</div>
        <div class="facts">${facts.map(([k, v]) => `<div><span class="quiet">${k}</span><b>${v}</b></div>`).join("")}</div>
        <hr class="rule">
        <div class="split">${segments("metric", metrics, metric)}<span class="minor wide">By IP country</span></div>
        <svg class="world" role="img" aria-label="${metrics[metric]} by IP country" viewBox="0 0 2000 1060"
          stroke="var(--desk)" stroke-width="1.6">${svg}</svg>
        <div class="minor split">
          <span>Grey: no reading</span><span class="flex">0<span class="scale"></span>${fmt(cap, metric)}</span>
        </div>
        <div class="split" style="margin-top:9px">
          <div class="flex">
            <span class="wide">Show figures for</span>
            <select id="place" class="field" aria-label="Show figures for">
              <option value="">Whole network</option>${options.join("")}
            </select>
          </div>
          <span class="minor">Unknown · 1 peer</span>
        </div>
        <div class="note">Map: Natural Earth · Sample IP countries</div>
      </div>`;
    $("#place").onchange = (e) => {
      region = e.target.value;
      display();
      $("#place").focus({ preventScroll: true });
    };
  }
  const peers = [
    ["Studio laptop", icons.Laptop, 8, 8, 4, 16, 12, 6, 512, 360, 100],
    ["Helsinki", icons.Server, 16, 14, 7, 64, 48, 24, 2048, 978, 480],
    ["Frankfurt", icons.Cloud, 4, 4, 2, 8, 6, 3, 256, 136, 60],
    ["Office", icons.Monitor, 12, 10, 5, 32, 24, 10, 1024, 550, 256],
  ];

  function fleet() {
    const p = peers[member];
    const list = peers
      .map(([n, s], i) =>
        button(
          "peer:" + i,
          s +
            `<span>${n}<span class="minor">${i ? "Last seen just now" : "This computer<br>Connected peer"}</span></span>`,
          "choice" + (member === i ? " picked" : ""),
        ),
      )
      .join("");
    const rows = ["CPU", "Memory", "Storage"].map((k, i) => [
      k,
      ...p.slice(i * 3 + 2, i * 3 + 5).map((a) => num(a) + (i ? " GiB" : " cores")),
    ]);
    box.innerHTML = `
      <div class="group vertical">
        <div class="people">${list}</div>
        <div class="panel pad scroll">
          <div class="label">${p[1]}<strong>${p[0]}</strong></div>
          <div class="note">${member ? "Last seen just now" : "This computer · Connected peer"}</div>
          <hr class="rule">
          <div class="minor">Computer resources</div>
          ${table(["Resource", "Capacity", "Available", "Contribution"], rows, true)}
          <p class="note">Contribution is an estimate, not usage or a reservation. Storage means additional space.</p>
          <hr class="rule">
          <div class="minor">Roles</div>
          <p>Fetch pages · Answer queries · Parse captures · Store captures · Store indexes</p>
          <div class="minor">Active crawls</div>
          <p class="mono">${member === 2 ? "openmaps.test/*" : "atlas.test/*"}</p>
        </div>
      </div>`;
  }

  function crawls() {
    const rows = sites
      .map((s, i) =>
        button(
          "crawl:" + i,
          `<span class="mono truncate">${patterns[i]}</span><span><span class="bullet" style="background:${i === 5 ? "#fa6068" : i < 2 ? "var(--blue)" : "var(--green)"}"></span> ${statuses[i]}</span><span class="mono r">${num(totalSaved[i])}</span>`,
          "col" + (i === crawl ? " picked" : ""),
        ),
      )
      .join("");
    box.innerHTML = `
      <div class="group vertical">
        <div class="scroll list expand">
          <div class="col minor"><span>Pattern</span><span>Status</span><span class="r">Saved</span></div>
          ${rows}
        </div>
        <div class="aside scroll">
          <div class="split">Activity<span class="mono truncate">${sites[crawl]}</span></div>
          <div class="note">Indexed captures by fetch time</div>
          <div id="charts"></div><div class="chip" id="reading"></div>
        </div>
      </div>`;
    const n = 48;
    const series = [[], []];
    const limits = [80, 8];
    for (let i = 0; i < n; i++) {
      const v = 4 + 2.4 * Math.sin(i / 4.2 + crawl) + 1.2 * Math.sin(i / 2 + crawl);
      series[0].push(Math.round(v * 8 + 9 + 5 * Math.sin(i * 1.76)));
      series[1].push(Math.round(v));
    }
    if (!crawl) {
      series[0][24] = 24;
      series[1][24] = 2;
    }
    const x = (i) => 18 + (196 * i) / (n - 1);
    $("#charts").innerHTML = series
      .map((values, k) => {
        const col = k ? "var(--green)" : "var(--blue)",
          name = k ? "Fetching peers" : "Captures",
          max = limits[k],
          y = (v) => 4 + 54 * (1 - v / max);
        const ticks = [0, max / 2, max].map(
          (v) => `
          <path d="M18 ${y(v)}H214" stroke="#343434"/>
          <text x="13" y="${y(v) + 3}" text-anchor="end" font-size="9" fill="#aaa">${v}</text>`,
        );
        const points = values.map((v, i) => `${x(i)},${y(v)}`).join("L");
        return `
          <div class="split">
            <span><span class="bar" style="background:${col}"></span>${name}</span><span id="v${k}"></span>
          </div>
          <svg class="chart" role="slider" tabindex="0" aria-label="${name} by interval" aria-valuemin="1"
            aria-valuemax="${n}" viewBox="0 0 220 75" preserveAspectRatio="none">
            ${ticks.join("")}
            <path fill="none" stroke="${col}" stroke-width="1.45" d="M${points}"/>
            <path class="cursor" stroke-dasharray="2 2" stroke="silver"/>
            <circle r="3" class="point" fill="${col}" stroke="#111"/>
            <g font-size="9" fill="#aaa"><text x="18" y="71">01:48</text><text x="214" y="71" text-anchor="end">02:35</text></g>
          </svg>`;
      })
      .join("");
    const charts = all(".chart");
    const show = () => {
      const v = 108 + interval,
        label = `${String(Math.floor(v / 60)).padStart(2, "0")}:${String(v % 60).padStart(2, "0")} UTC`;
      charts.forEach((plot, k) => {
        const value = series[k][interval],
          dot = plot.querySelector("circle");
        dot.setAttribute("cx", x(interval));
        dot.setAttribute("cy", 4 + 54 * (1 - value / limits[k]));
        plot.querySelector(".cursor").setAttribute("d", `M${x(interval)} 3V60`);
        plot.setAttribute("aria-valuenow", interval + 1);
        plot.setAttribute("aria-valuetext", label + " · " + value);
        $("#v" + k).textContent = value;
      });
      $("#reading").textContent = `${label} · ${series[0][interval]} captures · ${series[1][interval]} fetching peers`;
    };
    charts.forEach((plot) => {
      plot.onpointermove = plot.onpointerdown = (e) => {
        const r = plot.getBoundingClientRect();
        interval = Math.max(
          0,
          Math.min(n - 1, Math.round(((((e.clientX - r.left) / r.width) * 220 - 18) / 196) * (n - 1))),
        );
        show();
      };
      plot.onkeydown = (e) => {
        if (["ArrowRight", "ArrowLeft"].includes(e.key)) {
          e.preventDefault();
          interval = Math.max(0, Math.min(n - 1, interval + (e.key === "ArrowRight" ? 1 : -1)));
          show();
        }
      };
    });
    show();
  }

  function logs() {
    const rows = Array.from({ length: 18 }, (_, i) => {
      const fetch = i % 3 === 0;
      return {
        time: `02:35:${String(58 - 2 * i).padStart(2, "0")}.000`,
        what: ["fetch", "archive", "parse"][i % 3],
        took_ms: [132, 35, 18][i % 3] + i,
        site: "atlas.test",
        ...(fetch ? { address: "https://atlas.test/places/" + slug(i / 3), status: 200, bytes: 28431 + 89 * i } : {}),
      };
    });
    const r = rows[log];
    const buttons = rows
      .map((p, i) =>
        button(
          "log:" + i,
          `<span>${p.time.slice(0, 8)}</span><span>${p.what}</span><span class="mono quiet truncate">${p.address || p.site}</span>`,
          "logs col" + (log === i ? " picked" : ""),
        ),
      )
      .join("");
    const fields = Object.entries(r).map(([k, v]) => {
      const label = k === "took_ms" ? "Took (ms)" : k[0].toUpperCase() + k.slice(1);
      return `<span>${label}</span><span class="mono">${v}</span>`;
    });
    box.innerHTML = `
      <div class="group vertical">
        <div class="list scroll expand">
          <div class="col logs minor"><span>Time (UTC)</span><span>Event</span><span>Details</span></div>
          ${buttons}
        </div>
        <div class="aside scroll">
          <div class="note">Entry</div>
          <div class="meta">${fields.join("")}</div><hr class="rule">
          <details>
            <summary>${right} Raw entry</summary>
            <pre class="logdata">${esc(JSON.stringify(r, null, 2))}</pre>
          </details>
        </div>
      </div>`;
  }
  root.addEventListener("click", (e) => {
    const hit = e.target.closest("[data-action],[data-place]");
    if (!hit) return;
    if (hit.dataset.place) {
      region = region === hit.dataset.place ? "" : hit.dataset.place;
      display();
      return;
    }
    const [cmd, value] = hit.dataset.action.split(":"),
      i = Number(value),
      byKey = e.detail === 0;
    const listScroll = $(".list")?.scrollTop;
    switch (cmd) {
      case "go":
        go(value);
        break;
      case "back":
        view(i);
        if (!i)
          all(".site-graph button")
            .find((b) => b.getAttribute("aria-pressed") === "true")
            ?.focus({ preventScroll: true });
        break;
      case "search":
        site = centreIndex = i;
        selectedSite = -1;
        view(0);
        break;
      case "city":
        city = i;
        view(2);
        break;
      case "capture":
        day = i;
        tag = "h1";
        tree = 0;
        view(3);
        break;
      case "tree":
        tree = i;
        tag = i ? "name" : "h1";
        display();
        break;
      case "pick":
        tag = value;
        all(".tree .item").forEach((b) => {
          b.classList.toggle("picked", b === hit);
          b.setAttribute("aria-pressed", b === hit);
        });
        $("#match-label").innerHTML = matchLabel();
        break;
      case "match":
        draft = matchingElements();
        ran = false;
        go("query");
        if (byKey) $("[data-action=run]").focus({ preventScroll: true });
        break;
      case "return":
        go("explore");
        if (byKey) $(".tree .picked")?.focus({ preventScroll: true });
        break;
      case "run":
        ran = true;
        display();
        root.dispatchEvent(new Event("preview-query", { bubbles: true }));
        break;
      case "table":
        selectTable(i);
        break;
      case "peer":
        member = i;
        display();
        break;
      case "metric":
        metric = i;
        display();
        break;
      case "crawl":
        crawl = i;
        display();
        break;
      case "log":
        log = i;
        display();
        break;
    }
    if (listScroll && ["crawl", "log"].includes(cmd)) $(".list").scrollTop = listScroll;
    if (byKey && ["metric", "table", "run", "peer", "tree", "crawl", "log"].includes(cmd))
      $(`[data-action="${hit.dataset.action}"]`)?.focus({ preventScroll: true });
  });
  root.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && workspace === "explore" && layer) {
      e.preventDefault();
      view(layer - 1);
    } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && workspace === "query") {
      e.preventDefault();
      $("[data-action=run]").click();
    }
  });
  display();
})();
