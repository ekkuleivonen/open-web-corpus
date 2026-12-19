const fs = require("node:fs");
const { execFileSync } = require("node:child_process");

module.exports = function peer(t) {
  const folder = fs.mkdtempSync("/tmp/owc-");
  const owc = (...args) => execFileSync(process.env.OWC_TEST_PEER, ["--data", folder, ...args], {
    encoding: "utf8", timeout: 30000, env: { ...process.env, OWC_DIRECT_ONLY: "1" }, stdio: "pipe",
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
