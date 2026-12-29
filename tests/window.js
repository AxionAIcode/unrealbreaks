// Put into the page by `--features selftest`: clicks through the real window and reports each step. Started by window.mjs.
addEventListener("load", async () => {
  const say = (line, exit) => ask("selftest", { line, exit });
  let bad = 0;
  const ok = (name, v, x) => { if (!v) bad++; say(`${v ? "ok  " : "FAIL"} ${name}${v || x === undefined ? "" : " " + JSON.stringify(x)}`); };
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const until = async (f, ms = 15000) => { const t = Date.now(); while (Date.now() - t < ms) { if (f()) return true; await sleep(50); } return false; };
  const button = (t, r = document) => [...r.querySelectorAll("button")].find(b => b.offsetParent && b.textContent.trim().startsWith(t));
  const tell = async t => { fill(t); $("#send").click(); await until(() => running.has(cur)); };
  const idle = () => until(() => !running.has(cur));
  const allow = async () => { await until(() => $(".askb [data-a=yes]")); const b = $(".askb [data-a=yes]"); b?.click(); return !!b && until(() => !b.isConnected); };
  onerror = m => ok("no script errors", false, m);
  try {
    ok("the window starts", await until(() => cfg && shown && thread.innerText));
    await tell("MAKE a page");
    ok("asks before writing", await allow() && await allow());
    ok("finishes the reply", await idle() && await until(() => thread.innerText.includes("Undo 2 file changes")), thread.innerText);
    button("Undo 2 file").click(); ok("undoes its files", await until(() => thread.innerText.includes("Undid the changes to 2 files")), thread.innerText);
    thrNav.querySelector(".grp .mini").click(); button("New project", $(".menu")).click();
    $("#dlg input").value = "Site"; button("Create", $("#dlg")).click();
    ok("makes a project", await until(() => folder?.endsWith("Site") && !started), folder);
    await tell("MAKE it"); await allow(); await allow();
    await idle(); ok("the chat is in the project", await until(() => $(`.sub[data-id="${cur}"]`)));
    const row = () => $(`[data-id="${cur}"]`);
    row().querySelector(".mini").click(); button("Rename", $(".menu")).click(); $("#dlg input").value = "Landing"; button("Rename", $("#dlg")).click();
    ok("renames a chat", await until(() => row()?.innerText.includes("Landing")));
    $("#find").value = "landing"; $("#find").oninput({ target: $("#find") }); ok("finds a chat", await until(() => found?.size === 1)); $("#find").value = ""; $("#find").oninput({ target: $("#find") });
    // motion: nothing may push the window sideways, and what slides may not turn back
    const track = async (el, act, ms) => { const xs = []; let side = 0, t0 = performance.now(); act(); while (performance.now() - t0 < ms || (xs.length < 8 && performance.now() - t0 < 8000)) { await new Promise(requestAnimationFrame); xs.push(el.getBoundingClientRect().x); side = Math.max(side, Math.abs(ub.scrollLeft)); } let turns = 0, dir = 0; xs.forEach((x, i) => { const d = i ? x - xs[i - 1] : 0; if (Math.abs(d) > .5) { if (dir && Math.sign(d) !== dir) turns++; dir = Math.sign(d); } }); return [side, turns, xs.length > 5]; };
    let m = await track(drawer, () => openDrawer(2), 1000); ok("settings open smoothly", m[0] === 0 && m[1] === 0 && m[2], m);
    ok("lists skills and plugins", $("#skillList").innerText.includes("shout") && $("#plugList").innerText.includes("calc"), $("#skillList").innerText);
    ok("skills and plugins have their own sections", $("#skillList").checkVisibility() && !$("#plugList").checkVisibility()); openDrawer(3); ok("and both can be opened", await until(() => $("#plugList").checkVisibility() && !$("#skillList").checkVisibility()));
    m = await track(drawer, closeDrawer, 800); ok("and close smoothly", m[0] === 0 && m[1] === 0, m);
    newChat(null); await sleep(400);
    effBtn.click(); ok("the effort picker opens", await until(() => !eff.hidden && effR.max === "3"), effR.max);
    const box = () => `${eff.offsetWidth}x${eff.offsetHeight}`, b3 = box(), mod = conn().models.find(m => m.id === cfg.model), had = mod.efforts;
    mod.efforts = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "<b>own"]; drawEffort(); ok("the picker keeps its size with any number of levels", box() === b3 && effR.max === "9" && !eff.querySelector("b"), [b3, box()]); mod.efforts = had; drawEffort();
    effR.value = 3; effR.oninput(); effR.onchange(); effBtn.click(); ok("shows the effort", await until(() => cfg.effort === "high" && $("#effNow").textContent === "High" && eff.hidden));
    await tell("ECHO"); await idle(); ok("sends the effort", await until(() => thread.innerText.includes("effort high"), 3000), thread.innerText);
    ta.value = "/sh"; ta.dispatchEvent(new Event("input")); ok("offers the skill", slashList.innerText.includes("/shout"), slashList.innerText); slashList.querySelector("button").click(); ok("fills it in", ta.value === "/shout ", ta.value);
    await tell("/shout ECHO"); await idle(); ok("sends the skill's text", await until(() => thread.innerText.includes("USE CAPITALS"), 3000), thread.innerText); ok("shows only what was typed", $$(".m-user").at(-1).innerText === "/shout ECHO");
    const rows = t => { const m = $$(".m-user").at(-1), was = m.textContent, r = document.createRange(); m.textContent = t; r.selectNodeContents(m); const n = new Set([...r.getClientRects()].map(q => Math.round(q.top))).size, w = m.offsetWidth / m.closest(".u-wrap").parentElement.clientWidth; m.textContent = was; return [n, +w.toFixed(2)]; };
    m = ["hey", "what model am I using", "word ".repeat(80).trim()].map(rows); ok("short messages stay on one line, long ones wrap", m[0][0] === 1 && m[1][0] === 1 && m[2][0] > 1 && m[2][1] < .8, m);
    await tell("CALC"); await until(() => $(".askb")); ok("asks before a plugin's tool", $(".askb").innerText.includes("Use this tool?")); await allow(); await idle(); ok("a plugin's tool works", await until(() => thread.innerText.includes("The sum is 5"), 3000), thread.innerText);
    await tell("SLOW"); fill("ECHO after"); send(ta.value); ok("holds the next message", !$("#queued").hidden && $("#queued").innerText.includes("ECHO after")); ok("and sends it afterwards", await until(() => $$(".m-user").at(-1).innerText === "ECHO after" && !running.has(cur)) && $("#queued").hidden);
    const first = cur, n = $$(".u-wrap").length; $$("[data-branch]")[0].click(); ok("branches a chat", await until(() => cur !== first && $$(".u-wrap").length === 1) && n === 5, [n, $$(".u-wrap").length]);
    await tell("ECHO"); await idle(); ok("the branch goes on", $$(".u-wrap").length === 2 && !thread.querySelector(".err"), thread.innerText);
    await tell("PICKY"); await idle(); ok("an effort the model refuses is taken off its list", await until(() => effR.max === "2") && !thread.querySelector(".err"), [effR.max, thread.innerText]);
    dlg("Test", "<p>x</p>", "OK", () => { }); button("Cancel", $("#dlg")).click(); ok("popups leave when closed", await until(() => getComputedStyle($("#dlg")).display === "none", 1500));
    const w = innerWidth; set("zoom", 130); ok("changes the text size", await until(() => innerWidth < w * .85), [w, innerWidth]); set("zoom", 100); ok("and back", await until(() => innerWidth === w), [w, innerWidth]);
    await document.fonts.ready; ok("has its fonts", document.fonts.check('16px "Bricolage Grotesque"') && [...document.fonts].some(f => f.status === "loaded"));
    ok("fits the window", document.documentElement.scrollWidth <= innerWidth);
  } catch (e) { ok("no script errors", false, String(e.stack || e)); }
  say(bad ? `${bad} failed` : "all passed", bad ? 1 : 0);
});
