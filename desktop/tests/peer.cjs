const fs = require("node:fs");
const { execFileSync } = require("node:child_process");

module.exports = function peer(t) {
  const folder = fs.mkdtempSync("/tmp/owc-");
  const owc = (...args) => execFileSync(process.env.OWC_TEST_PEER, ["--data", folder, ...args], {
    encoding: "utf8", timeout: 30000, env: { ...process.env, OWC_DIRECT_ONLY: "1" }, stdio: "pipe",
  });
  owc("network", "create", "--yes", "--disk-bytes", "0");
  t.after(() => {
    owc("peer", "stop");
    fs.rmSync(folder, { recursive: true });
  });
  return owc;
};
