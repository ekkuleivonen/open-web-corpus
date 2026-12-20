const fs = require("node:fs");
const path = require("node:path");
const { execFileSync, spawn } = require("node:child_process");

const PAGE = `require("node:http")
  .createServer((_, response) => {
    response.setHeader("content-type", "text/html");
    response.end("<!doctype html><h1>OWC test check page</h1>");
  })
  .listen(0, "127.0.0.1", function () {
    require("node:fs").writeFileSync(process.argv[1], String(this.address().port));
  });`;

function checkPage(t) {
  const folder = fs.mkdtempSync("/tmp/owc-check-");
  const portFile = path.join(folder, "port");
  const server = spawn(process.execPath, ["-e", PAGE, portFile], { stdio: "ignore" });
  t.after(() => {
    server.kill();
    fs.rmSync(folder, { recursive: true });
  });
  const pause = new Int32Array(new SharedArrayBuffer(4));
  for (let tries = 0; !fs.existsSync(portFile) || !fs.readFileSync(portFile, "utf8"); tries++) {
    if (tries > 250) throw new Error("the check page did not start");
    Atomics.wait(pause, 0, 0, 20);
  }
  return `http://127.0.0.1:${fs.readFileSync(portFile, "utf8")}/`;
}

module.exports = function peer(t) {
  const folder = fs.mkdtempSync("/tmp/owc-");
  const env = { ...process.env, OWC_DIRECT_ONLY: "1", OWC_BROWSER_CHECK_PAGES: checkPage(t) };
  const owc = (...args) => execFileSync(process.env.OWC_TEST_PEER, ["--data", folder, ...args], {
    encoding: "utf8", timeout: 30000, env, stdio: "pipe",
  });
  owc("network", "create", "--yes");
  t.after(() => {
    owc("peer", "stop");
    fs.rmSync(folder, { recursive: true });
  });
  return owc;
};

module.exports.empty = function empty(query) {
  const tables = ["captures", "pages", "documents", "dom", "json", "csv"];
  const inputs = tables.map((table) => `${table} AS (SELECT * FROM ${table} LIMIT 0)`);
  return `WITH ${inputs.join(", ")} ${query}`;
};
