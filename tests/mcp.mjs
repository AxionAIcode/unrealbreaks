// A small MCP server for tests/plugins.rs.  node mcp.mjs <new|old|strict> [port]
// new: 2026-07-28 without a handshake. old: with one. strict: old, and quits when the first message isn't the handshake.
import { createInterface } from "node:readline";
import { createServer } from "node:http";
const [mode, port] = process.argv.slice(2), fresh = mode === "new";
const TOOLS = [
  { name: "add", description: "Adds two numbers", inputSchema: { type: "object", properties: { a: { type: "number" }, b: { type: "number" } } }, annotations: { readOnlyHint: true } },
  { name: "say.env", description: "Shows a variable" }, { name: "fail", description: "Always fails" }, { name: "slow", description: "Never answers" }, { name: "die", description: "Ends the server" }];
let ready = fresh;
function answer(m) {
  const ok = result => ({ jsonrpc: "2.0", id: m.id, result }), no = (code, message) => ({ jsonrpc: "2.0", id: m.id, error: { code, message } });
  if (m.id === undefined) { if (m.method === "notifications/initialized") ready = true; return null; }
  if (fresh && m.params?._meta?.["io.modelcontextprotocol/protocolVersion"] !== "2026-07-28") return no(-32022, "Unsupported protocol version");
  if (m.method === "server/discover" && fresh) return ok({ resultType: "complete", supportedVersions: ["2026-07-28"], capabilities: { tools: {} } });
  if (m.method === "initialize" && !fresh) return ok({ protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "t", version: "1" } });
  if (!ready) return no(-32600, "Handshake first");
  if (m.method === "tools/list") return m.params.cursor ? ok({ tools: TOOLS.slice(2) }) : ok({ tools: TOOLS.slice(0, 2), nextCursor: "2" });
  if (m.method === "tools/call") {
    const { name, arguments: a } = m.params, text = (text, isError) => ok({ content: [{ type: "text", text }], isError });
    if (name === "add") return text(String(a.a + a.b));
    if (name === "say.env") return text(`${process.env.UB_TEST_GREETING ?? ""} ${process.env.CLAUDE_PLUGIN_ROOT ? "root" : ""}`);
    if (name === "fail") return text("It broke", true);
    if (name === "slow") return null;
    if (name === "die") process.exit(3);
  }
  return no(-32601, "Method not found");
}
if (port) {
  createServer(async (q, r) => {
    let b = ""; for await (const c of q) b += c;
    const m = JSON.parse(b), end = (code, v, h = {}) => { r.writeHead(code, { "content-type": "application/json", ...h }); r.end(v ? JSON.stringify(v) : ""); };
    if (q.headers.authorization !== "Bearer test-token-1") return end(401);
    if (fresh && (q.headers["mcp-protocol-version"] !== "2026-07-28" || q.headers["mcp-method"] !== m.method)) return end(400, { jsonrpc: "2.0", id: null, error: { code: -32020, message: "Header mismatch" } });
    if (!fresh && m.method === "server/discover") return end(400);
    if (!fresh && m.method !== "initialize" && q.headers["mcp-session-id"] !== "s1") return end(404);
    const a = answer(m);
    if (!a) return m.id === undefined ? end(202) : undefined;
    if (m.method !== "tools/call") return end(200, a, m.method === "initialize" ? { "mcp-session-id": "s1" } : {});
    r.writeHead(200, { "content-type": "text/event-stream" });
    r.end(`: hello\n\ndata: {"jsonrpc":"2.0","method":"notifications/progress"}\n\nevent: message\ndata: ${JSON.stringify(a)}\n\n`);
  }).listen(+port, "127.0.0.1", () => console.log("up"));
} else {
  console.error("starting");
  let first = true;
  createInterface({ input: process.stdin }).on("line", l => {
    const m = JSON.parse(l);
    if (mode === "strict" && first && m.method !== "initialize") process.exit(1);
    first = false;
    const a = answer(m); if (a) console.log(JSON.stringify(a));
  }).on("close", () => process.exit(0));
}
