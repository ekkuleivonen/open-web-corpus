(() => {
  const root = document.getElementById("try-owc");
  const $ = (selector) => root.querySelector(selector);
  const rows = [
    {
      published: "2015-10-08", price: 9.99,
      url: "https://deadline.com/2015/10/netflix-raises-standard-service-rate-1-1201570947/",
      title: "Netflix Raises Rate For Standard Service By $1 To $9.99 A Month",
      text: ["The company’s web site shows today that ", "it raised the monthly price for its Standard streaming service by $1 to $9.99 for new subscribers", " in the U.S., Canada, and some Latin American countries."],
    },
    {
      published: "2017-10-05", price: 10.99,
      url: "https://www.cbsnews.com/news/netflix-price-increase-raising-prices-on-standard-premium-plans/",
      title: "Netflix raises prices ahead of \"Stranger Things\" return",
      text: ["The company confirmed in a statement that it will keep its basic plan price at $7.99 per month. ", "Prices for what it calls its \"standard\" plan will rise by $1 to $10.99 per month", " and \"premium\" plans will rise by $2 to $13.99."],
    },
    {
      published: "2019-01-15", price: 12.99,
      url: "https://variety.com/2019/digital/news/netflix-us-streaming-price-increases-2019-1203108254/",
      title: "Netflix Hikes Price of U.S. Streaming Service: Standard Plan Jumps to $13 per Month",
      text: ["Netflix’s most popular plan, ", "the Standard tier that offers two HD streams, is increasing 18%, from $10.99 to $12.99 per month.", " The Premium plan, which provides up to four Ultra HD streams, is increasing from $13.99 to $15.99 per month (up 14.3%)."],
    },
    {
      published: "2020-10-29", price: 14,
      url: "https://www.theverge.com/2020/10/29/21540346/netflix-price-increase-united-states-standard-premium-content-product-features",
      title: "Netflix is raising the price of its most popular plan to $14 today, premium tier increasing to $18",
      text: ["Netflix is introducing price hikes for its US subscribers today, ", "increasing its standard plan to $14 a month", " and its premium tier to $18 a month."],
    },
    {
      published: "2022-01-14", price: 15.49,
      url: "https://wgntv.com/news/netflix-raises-monthly-subscription-prices-for-all-plans/",
      title: "Netflix raises monthly subscription prices for all plans",
      text: ["", "The cost of Netflix’s standard plan, which allows for two simultaneous streams, will now cost you $15.49, up from $13.99.", " Those with the premium plan, allowing for four screens to watch at the same time, will now be paying $19.99, up from $17.99."],
    },
    {
      published: "2025-01-21", price: 17.99,
      url: "https://variety.com/2025/tv/news/netflix-price-hike-ad-plan-2025-1236280428/",
      title: "Netflix Raising Prices in U.S. Again, Including First Hike on Ad-Supported Tier",
      text: ["Under the new pricing in the U.S., ", "Netflix’s Standard plan without ads will rise by $2.50 — going from $15.49 to $17.99 per month.", " It’s been three years since Netflix upped the pricing of the Standard tier, which provides two simultaneous HD streams."],
    },
    {
      published: "2026-05-10", price: 19.99,
      url: "https://www.cnbc.com/2026/05/10/netflix-20-dollar-streaming-plan-price.html",
      title: "With Netflix new ad-free standard plan at $20, streaming’s tipping point into old TV is getting closer",
      text: ["The Netflix price hike on its ", "standard ad-free plan to $19.99", " is a sign that the economics of streaming are nearing a tipping point."],
    },
  ];
  const firstYear = 2015;
  const firstQuarter = 3;
  const columns = 45;
  const height = 20;
  const pitch = 10;
  const size = 7.4;
  const quarterOf = (published) => Math.floor((Number(published.slice(5, 7)) - 1) / 3);
  const columnOf = (row) => (Number(row.published.slice(0, 4)) - firstYear) * 4 + quarterOf(row.published) - firstQuarter;
  const rowAt = (column) => rows.findLastIndex((row) => columnOf(row) <= column);
  const dollars = (amount) => `$${Number.isInteger(amount) ? amount : amount.toFixed(2)}`;
  const chart = $(".plot");
  const query = $(".query");
  let selected = rows.length - 1;
  let shown = columns;

  query.innerHTML = query.innerHTML.replace(
    /'[^']*'|\b(?:SELECT|FROM|JOIN|USING|WHERE|LIKE|AND|IN|AS|GROUP BY|ORDER BY|DOUBLE)\b/g,
    (part) => (part.startsWith("'") ? `<i>${part}</i>` : `<b>${part}</b>`),
  );
  chart.setAttribute("viewBox", `0 0 ${columns * pitch - pitch + size} ${height * pitch - pitch + size}`);
  const tiles = Array.from({ length: columns }, (_, column) =>
    Array.from({ length: height }, (_, level) => {
      const tile = document.createElementNS("http://www.w3.org/2000/svg", "rect");
      const place = { x: column * pitch, y: (height - 1 - level) * pitch, width: size, height: size, rx: 1.4 };
      for (const [name, value] of Object.entries(place)) tile.setAttribute(name, value);
      chart.append(tile);
      return tile;
    }),
  );
  $(".years").style.gridTemplateColumns = `repeat(${columns}, minmax(0, 1fr))`;
  for (let column = 4 - firstQuarter; column < columns; column += 8) {
    const label = document.createElement("span");
    label.textContent = firstYear + (column + firstQuarter) / 4;
    label.style.gridColumn = `${column + 1} / span 4`;
    $(".years").append(label);
  }
  const lines = rows.map((row, index) => {
    const line = $("tbody").insertRow();
    line.insertCell().textContent = row.published;
    line.insertCell().textContent = row.price;
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = row.url;
    line.insertCell().append(button);
    line.addEventListener("click", () => choose(index));
    line.addEventListener("pointerenter", (event) => {
      if (event.pointerType === "mouse") choose(index);
    });
    button.addEventListener("focus", () => choose(index));
    return line;
  });

  function draw() {
    const done = shown === columns;
    const from = Math.round(rows[selected - 1]?.price ?? 0);
    tiles.forEach((column, index) => {
      const lit = index < shown ? Math.round(rows[rowAt(index)].price) : 0;
      const chosen = done && index === columnOf(rows[selected]);
      column.forEach((tile, level) => {
        const state = chosen ? (level < from ? "lit chosen" : "lit chosen added") : "lit";
        tile.setAttribute("class", level < lit ? state : "");
      });
    });
    lines.forEach((line, index) => {
      line.classList.toggle("waiting", columnOf(rows[index]) >= shown);
      line.classList.toggle("selected", done && index === selected);
      line.querySelector("button").setAttribute("aria-pressed", done && index === selected);
    });
    root.classList.toggle("working", !done);
    root.classList.toggle("running", shown === 0);
    const row = rows[done ? selected : Math.max(0, rowAt(shown - 1))];
    $(".when").textContent = row.published;
    $(".amount").textContent = dollars(row.price);
  }

  function choose(index) {
    if (shown < columns) return;
    selected = index;
    const row = rows[selected];
    draw();
    $(".where a").href = row.url;
    $(".where a").textContent = row.url.replace(/^https:\/\/(www\.)?/, "");
    $(".article h3").textContent = row.title;
    const [before, marked, after] = row.text;
    const mark = document.createElement("mark");
    mark.textContent = marked;
    $(".article p").replaceChildren(before, mark, after);
  }

  function point(event) {
    const box = chart.getBoundingClientRect();
    const column = Math.floor(((event.clientX - box.left) / box.width) * columns);
    const index = Math.max(0, rowAt(column));
    if (index !== selected) choose(index);
  }

  function run() {
    let start;
    const step = (now) => {
      start ??= now;
      shown = Math.max(0, Math.min(columns, Math.floor((now - start - 700) / 45)));
      draw();
      if (shown < columns) requestAnimationFrame(step);
      else root.dispatchEvent(new Event("preview-query", { bubbles: true }));
    };
    requestAnimationFrame(step);
  }

  chart.addEventListener("pointermove", point);
  chart.addEventListener("pointerdown", point);
  choose(selected);
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  shown = 0;
  draw();
  new IntersectionObserver(
    ([entry], observer) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      run();
    },
    { threshold: 0.35 },
  ).observe($(".scene"));
})();
