// node tests/window.mjs <UnrealBreaks built with --features selftest>
// Runs the real window against a scripted provider and an empty home folder.
import { spawn } from "child_process";
import http from "http";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join, resolve } from "path";

const server = http.createServer(async (q, r) => {
  let b = ""; for await (const c of q) b += c;
  if (q.headers.authorization !== "Bearer test-key") { r.writeHead(401); return r.end('{"error":{"message":"bad key"}}'); }
  const body = JSON.parse(b), said = body.messages.findLast(m => m.role === "user").content;
  if (said.includes("PICKY") && body.reasoning_effort) { r.writeHead(400); return r.end('{"error":{"message":"Unsupported value: reasoning_effort does not support high"}}'); }
  const ms = body.messages, user = ms.map(m => m.role).lastIndexOf("user"), step = ms.slice(user).filter(m => m.role === "assistant").length;
  r.writeHead(200, { "content-type": "text/event-stream" });
  const send = (delta, finish_reason = null) => r.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
  const write = (path, content) => { send({ tool_calls: [{ index: 0, id: "c" + step, function: { name: "write_file", arguments: JSON.stringify({ path, content }) } }] }); send({}, "tool_calls"); };
  const say = content => { send({ content }); send({}, "stop"); };
  if (said.includes("CALC")) { if (step) say(`The sum is ${ms.at(-1).content}.`); else { send({ tool_calls: [{ index: 0, id: "k", function: { name: "calc__add", arguments: '{"a":2,"b":3}' } }] }); send({}, "tool_calls"); } }
  else if (said.includes("SLOW")) { send({ content: "Wait" }); await new Promise(r => setTimeout(r, 1200)); say("ed."); }
  else if (/ECHO|PICKY/.test(said)) say(`effort ${body.reasoning_effort}, ${/USE \w+/.exec(said)?.[0] ?? "no skill"}`);
  else if (step === 0) write("index.html", "<h1>Hi</h1>\n"); else if (step === 1) write("css/site.css", "h1 { color: teal }\n"); else { send({ content: "I made a small page." }); send({}, "stop"); }
  r.end("data: [DONE]\n\n");
});
await new Promise(r => server.listen(0, "127.0.0.1", r));

const home = mkdtempSync(join(tmpdir(), "ub-window-"));
writeFileSync(join(home, "config.json"), JSON.stringify({ connection: "test", model: "m", plugins: ["calc"], connections: [{ id: "test", name: "Test", kind: "openai", base_url: `http://127.0.0.1:${server.address().port}/v1`, models: [{ id: "m", name: "m" }] }] }));
mkdirSync(join(home, "skills/shout"), { recursive: true }); writeFileSync(join(home, "skills/shout/SKILL.md"), "---\nname: shout\ndescription: Answers loudly\n---\nUSE CAPITALS in the answer.");
mkdirSync(join(home, "plugins/calc"), { recursive: true }); writeFileSync(join(home, "plugins/calc/.mcp.json"), JSON.stringify({ mcpServers: { calc: { command: process.execPath, args: [join(import.meta.dirname, "mcp.mjs"), "old"] } } }));
const app = spawn(resolve(process.argv[2]), { env: { ...process.env, UB_HOME: home, UB_KEY_TEST: "test-key" }, stdio: ["ignore", "inherit", "inherit"] });
const timer = setTimeout(() => { console.log("FAIL the window didn't finish in 90 seconds"); app.kill(); }, 90000);
app.on("exit", code => {
  clearTimeout(timer);
  const files = existsSync(join(home, "projects/Site/css/site.css")), undone = !readdirSync(join(home, "outputs")).some(d => existsSync(join(home, "outputs", d, "index.html")));
  console.log(`${files ? "ok  " : "FAIL"} the project's files are on disk\n${undone ? "ok  " : "FAIL"} undone files are gone`);
  try { rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch { }
  process.exit(code === 0 && files && undone ? 0 : 1);
});
