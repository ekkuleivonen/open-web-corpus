export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    const call = JSON.stringify({ tool: event.toolName, input: event.input });
    if ((await ctx.ui.confirm(session.title, call, { signal: ctx.signal })) !== true) {
      return { block: true, reason: "This tool call was not approved in OWC." };
    }
  });
  for (const [name, server] of Object.entries(session.servers)) {
    pi.registerMcpServer(name, { ...server, exposure: "direct" });
  }
}
