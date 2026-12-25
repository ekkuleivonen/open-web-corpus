const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

test("the Pi extension blocks every tool call OWC does not allow, and gives up when Pi stops", async () => {
  const source = fs.readFileSync(path.join(__dirname, "../../crates/ai/src/pi_extension.js"), "utf8");
  const session = { title: "ask", servers: { owc_app: { command: "owc", args: ["mcp"] } } };
  const extension = new Function("session", source.replace("export default", "return"))(session);
  const servers = {};
  let decide;
  extension({
    on: (name, handler) => name === "tool_call" && (decide = handler),
    registerMcpServer: (name, config) => (servers[name] = config),
  });
  assert.deepEqual(servers, { owc_app: { command: "owc", args: ["mcp"], exposure: "direct" } });

  const { signal } = new AbortController();
  const asked = [];
  const call = (answer) =>
    decide({ toolName: "bash", input: { command: "ls" } }, { signal, ui: { confirm: async (...args) => (asked.push(args), answer) } });
  assert.equal(await call(true), undefined);
  for (const answer of [false, undefined, "yes"]) assert.equal((await call(answer)).block, true);
  assert.deepEqual(asked[0], ["ask", '{"tool":"bash","input":{"command":"ls"}}', { signal }]);
  assert.equal(asked[0][2].signal, signal);
});
