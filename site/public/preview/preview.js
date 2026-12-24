(() => {
  const root = document.getElementById("try-owc");
  const $ = (selector) => root.querySelector(selector);
  const all = (selector) => root.querySelectorAll(selector);
  const pages = [
    {
      year: 2014, half: 0, when: "May 2014", from: 7.99, to: 8.99,
      url: "https://deadline.com/2014/05/netflix-raises-price-by-1-but-existing-subs-can-stick-with-the-curent-price-for-2-years-727639/",
      title: "Netflix Raises Price By $1 But Existing Subs Can Stick With The Current Price For 2 Years",
      text: ["", "New customers have to pay $8.99 a month, a $1 increase", " needed “to continue adding more movies and TV shows,” the company says in an email to subscribers today."],
    },
    {
      year: 2015, half: 1, when: "October 2015", from: 8.99, to: 9.99,
      url: "https://deadline.com/2015/10/netflix-raises-standard-service-rate-1-1201570947/",
      title: "Netflix Raises Rate For Standard Service By $1 To $9.99 A Month",
      text: ["The company’s web site shows today that ", "it raised the monthly price for its Standard streaming service by $1 to $9.99 for new subscribers", " in the U.S., Canada, and some Latin American countries."],
    },
    {
      year: 2017, half: 1, when: "October 2017", from: 9.99, to: 10.99,
      url: "https://www.cbsnews.com/news/netflix-price-increase-raising-prices-on-standard-premium-plans/",
      title: "Netflix raises prices ahead of \"Stranger Things\" return",
      text: ["The company confirmed in a statement that it will keep its basic plan price at $7.99 per month. ", "Prices for what it calls its \"standard\" plan will rise by $1 to $10.99 per month", " and \"premium\" plans will rise by $2 to $13.99."],
    },
    {
      year: 2019, half: 0, when: "January 2019", from: 10.99, to: 12.99,
      url: "https://variety.com/2019/digital/news/netflix-us-streaming-price-increases-2019-1203108254/",
      title: "Netflix Hikes Price of U.S. Streaming Service: Standard Plan Jumps to $13 per Month",
      text: ["Netflix’s most popular plan, ", "the Standard tier that offers two HD streams, is increasing 18%, from $10.99 to $12.99 per month.", " The Premium plan, which provides up to four Ultra HD streams, is increasing from $13.99 to $15.99 per month (up 14.3%)."],
    },
    {
      year: 2020, half: 1, when: "October 2020", from: 12.99, to: 13.99,
      url: "https://www.theverge.com/2020/10/29/21540346/netflix-price-increase-united-states-standard-premium-content-product-features",
      title: "Netflix is raising the price of its most popular plan to $14 today, premium tier increasing to $18",
      text: ["Netflix is introducing price hikes for its US subscribers today, ", "increasing its standard plan to $14 a month", " and its premium tier to $18 a month."],
    },
    {
      year: 2022, half: 0, when: "January 2022", from: 13.99, to: 15.49,
      url: "https://wgntv.com/news/netflix-raises-monthly-subscription-prices-for-all-plans/",
      title: "Netflix raises monthly subscription prices for all plans",
      text: ["", "The cost of Netflix’s standard plan, which allows for two simultaneous streams, will now cost you $15.49, up from $13.99.", " Those with the premium plan, allowing for four screens to watch at the same time, will now be paying $19.99, up from $17.99."],
    },
    {
      year: 2025, half: 0, when: "January 2025", from: 15.49, to: 17.99,
      url: "https://variety.com/2025/tv/news/netflix-price-hike-ad-plan-2025-1236280428/",
      title: "Netflix Raising Prices in U.S. Again, Including First Hike on Ad-Supported Tier",
      text: ["Under the new pricing in the U.S., ", "Netflix’s Standard plan without ads will rise by $2.50 — going from $15.49 to $17.99 per month.", " It’s been three years since Netflix upped the pricing of the Standard tier, which provides two simultaneous HD streams."],
    },
    {
      year: 2026, half: 0, when: "March 2026", from: 17.99, to: 19.99,
      url: "https://www.cnbc.com/2026/05/10/netflix-20-dollar-streaming-plan-price.html",
      title: "With Netflix new ad-free standard plan at $20, streaming’s tipping point into old TV is getting closer",
      text: ["The Netflix price hike on its ", "standard ad-free plan to $19.99", " is a sign that the economics of streaming are nearing a tipping point."],
    },
    {
      year: 2026, half: 1, when: "24 December 2026", from: 19.99, to: 19.99,
      url: "https://help.netflix.com/en/node/24926/us",
      title: "Plans and Pricing",
      text: ["Standard with ads : $8.99 / month\n", "Standard : $19.99 / month", "\nPremium : $26.99 / month"],
    },
  ];
  const firstYear = 2012;
  const columns = 30;
  const rows = 20;
  const pitch = 10;
  const size = 7.4;
  const waits = [0, 700, 1100, 2400, 1000];
  const columnOf = (page) => (page.year - firstYear) * 2 + page.half;
  const pageAt = (column) => pages.findLastIndex((page) => columnOf(page) <= column);
  const priceAt = (column) => pages[pageAt(column)]?.to ?? pages[0].from;
  const dollars = (amount) => `$${amount.toFixed(2)}`;
  const chart = $("svg");
  const range = $("input");
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  let selected = pages.length - 1;
  let shown = columns;
  let phase = 6;
  let timer;

  chart.setAttribute("viewBox", `0 0 ${columns * pitch - pitch + size} ${rows * pitch - pitch + size}`);
  const tiles = Array.from({ length: columns }, (_, column) =>
    Array.from({ length: rows }, (_, row) => {
      const tile = document.createElementNS("http://www.w3.org/2000/svg", "rect");
      const place = { x: column * pitch, y: (rows - 1 - row) * pitch, width: size, height: size, rx: 1.4 };
      for (const [name, value] of Object.entries(place)) tile.setAttribute(name, value);
      chart.append(tile);
      return tile;
    }),
  );
  for (let year = firstYear; year < firstYear + columns / 2; year += 4) {
    const label = document.createElement("span");
    label.textContent = year;
    label.style.gridColumn = `${(year - firstYear) * 2 + 1} / span 4`;
    $(".years").append(label);
  }
  range.max = pages.length - 1;

  function draw() {
    const done = shown === columns;
    const page = pages[selected];
    tiles.forEach((column, index) => {
      const lit = index < shown ? Math.round(priceAt(index)) : 0;
      const chosen = done && index === columnOf(page);
      column.forEach((tile, row) => {
        const paidBefore = page.from < page.to && row < Math.round(page.from);
        const state = chosen ? (paidBefore ? "lit chosen" : "lit chosen added") : "lit";
        tile.setAttribute("class", row < lit ? state : "");
      });
    });
    $(".when").textContent = done ? page.when : firstYear + Math.floor(Math.max(0, shown - 1) / 2);
    $(".amount").textContent = dollars(done ? page.to : priceAt(Math.max(0, shown - 1)));
  }

  function choose(index) {
    selected = index;
    const page = pages[selected];
    draw();
    range.value = selected;
    range.setAttribute("aria-valuetext", `${page.when}, ${dollars(page.from)} to ${dollars(page.to)}`);
    $(".where a").href = page.url;
    $(".where a").textContent = page.url.replace(/^https:\/\/(www\.)?/, "");
    $(".article h3").textContent = page.title;
    const [before, marked, after] = page.text;
    const mark = document.createElement("mark");
    mark.textContent = marked;
    $(".article p").replaceChildren(before, mark, after);
  }

  function point(event) {
    if (shown < columns) return;
    const box = chart.getBoundingClientRect();
    const column = Math.floor(((event.clientX - box.left) / box.width) * columns);
    const index = Math.max(0, pageAt(column));
    if (index !== selected) choose(index);
  }

  function show(next) {
    phase = next;
    root.classList.toggle("working", phase < 6);
    for (const part of all("[data-at]")) part.classList.toggle("waiting", phase < Number(part.dataset.at));
    for (const step of all("[data-done]")) step.classList.toggle("running", phase < Number(step.dataset.done));
    $(".approve").hidden = phase !== 3;
    $(".approved").hidden = phase < 4;
  }

  function advance() {
    clearTimeout(timer);
    show(phase + 1);
    if (phase === 5) build();
    else timer = setTimeout(advance, waits[phase]);
  }

  function build() {
    let start;
    const step = (now) => {
      start ??= now;
      shown = Math.min(columns, Math.floor((now - start) / 60) + 1);
      draw();
      if (shown < columns) requestAnimationFrame(step);
      else {
        show(6);
        root.dispatchEvent(new Event("preview-query", { bubbles: true }));
      }
    };
    requestAnimationFrame(step);
  }

  $(".approve").addEventListener("click", () => {
    if (phase === 3) advance();
  });
  $(".plot").addEventListener("pointermove", point);
  $(".plot").addEventListener("pointerdown", (event) => {
    event.preventDefault();
    range.focus({ preventScroll: true });
    point(event);
  });
  range.addEventListener("input", () => {
    if (phase === 6) choose(Number(range.value));
  });
  choose(selected);
  show(6);
  if (reduced.matches) return;
  shown = 0;
  draw();
  show(0);
  new IntersectionObserver(
    ([entry], observer) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      advance();
    },
    { threshold: 0.35 },
  ).observe($(".scene"));
})();
