// 通过模拟 DOM 和 Tauri 调用真实页面逻辑，不启动桌面端。
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

class Element {
  children = [];
  events = {};
  constructor(tag) { this.tag = tag; }
  setAttribute(name, value) {
    assert.notEqual(name, "style");
    this[name] = name === "hidden" ? true : value;
  }
  addEventListener(name, fn) { this.events[name] = fn; }
  append(...children) {
    for (const child of children) {
      if (child instanceof Element) child.parent = this;
      this.children.push(child);
    }
  }
  replaceChildren(...children) { this.children = []; this.append(...children); }
  replaceWith(node) { this.parent.children[this.parent.children.indexOf(this)] = node; }
  set textContent(text) { this.replaceChildren(text); }
  get textContent() { return this.children.map((child) => child.textContent ?? child).join(""); }
  all(tag) {
    return [this, ...this.children.flatMap((child) => child.all?.(tag) ?? [])].filter((n) => n.tag === tag);
  }
  button(label) { return this.all("button").find((b) => b.textContent === label || b["aria-label"] === label); }
  click() { return this.events.click(); }
  change(value) { this.checked = value; return this.events.change(); }
  remove() {}
}

const toasts = new Element("div");
globalThis.document = {
  createElement: (tag) => new Element(tag),
  createElementNS: (_, tag) => new Element(tag),
  querySelector: () => toasts,
};
let invoke;
globalThis.window = { __TAURI__: { core: { invoke: (...args) => invoke(...args) } } };
const { createCheckin } = await import("../../ui/checkin.js");

const one = { mhy_uid: "1", game: "genshin", game_uid: "100000001" };
const two = { mhy_uid: "2", game: "starrail", game_uid: "100000001" };
const today = "2026-07-08";
function setup(t, overrides = {}) {
  t.mock.method(globalThis, "setTimeout", () => {});
  toasts.replaceChildren();
  const awards = Array.from({ length: 31 }, (_, i) => ({
    name: "奖励" + (i + 1), icon: "https://invalid.example/test.png", cnt: 2,
  }));
  const data = {
    today, year_month: "2026-07", auto_checkin_on_startup: false, awards: { genshin: awards, starrail: awards },
    roles: [
      { ...one, account_note: "主号", account_name: "甲", nickname: "<b>荧</b>", region_name: "天空岛",
        selected: true, today_award: awards[3], status: { today, is_sign: false, total_sign_day: 3, sign_cnt_missed: 4 } },
      { ...two, account_name: "乙", nickname: "星", region_name: "星穹列车", selected: false,
        today_award: awards[1], status: { today, is_sign: true, total_sign_day: 2, sign_cnt_missed: 6 } },
    ],
  };
  const calls = [];
  invoke = async (cmd, args) => {
    calls.push([cmd, args]);
    if (cmd in overrides) return overrides[cmd](args);
    if (cmd === "get_checkin_overview") return structuredClone(data);
    if (cmd === "get_checkin_award_icon") return new Uint8Array();
    if (cmd === "set_checkin_preferences") return;
    throw new Error("意外调用 " + cmd);
  };
  const login = t.mock.fn(), open = t.mock.fn();
  const page = createCheckin({ login, open, busyChanged: t.mock.fn() });
  page.element.hidden = false;
  return {
    page, login, open, data, calls, actions: page.actions, body: page.element,
    requests: (name) => calls.filter(([cmd]) => cmd === name).map(([, args]) => args),
  };
}

test("独立的顶级入口在星铁与设置之间，启动接线存在且签到页遵守 CSP", () => {
  const source = (name) => readFileSync(new URL("../../ui/" + name, import.meta.url), "utf8");
  assert.match(source("index.html"), /data-game-branch="starrail"[\s\S]*?<\/section>\s*<button[^>]+id="checkin-switch"[^>]*>[\s\S]*?每日签到\s*<\/button>\s*<button[^>]+id="settings-switch"/);
  assert.match(source("main.js"), /checkin\.onStartup\(preferences\)/);
  assert.doesNotMatch(source("checkin.js"), /innerHTML|\.style\b|\bstyle\s*:|\bfetch\(/);
  assert.doesNotMatch(source("index.html"), /\sstyle=|<style\b/);
});

test("离线打开按累计次数标记奖励，切换角色不会改动勾选或发出签到请求", async (t) => {
  const { page, body, actions, calls } = setup(t);
  await page.load();
  assert.match(body.textContent, /主号 · 甲/);
  assert.match(body.textContent, /<b>荧<\/b>/);
  assert.match(body.textContent, /星穹列车/);
  assert.match(actions.textContent, /今日已签 1 \/ 2/);
  const cells = body.all("li");
  assert.equal(cells.length, 31);
  assert.deepEqual(cells.slice(0, 5).map((cell) => cell["data-state"]),
    ["claimed", "claimed", "claimed", "pending", "future"]);
  for (const cell of cells.slice(0, 3)) assert.equal(cell.all("use")[0].href, "#icon-check");
  assert.match(cells[3].textContent, /今日待领/);
  assert.equal(body.button("为星签到").disabled, true);
  body.all("button").find((b) => b.title === "查看星的签到日历").click();
  assert.equal(body.all("li").filter((cell) => cell["data-state"] === "claimed").length, 2);
  assert.equal(body.all("li").some((cell) => cell["data-state"] === "pending"), false);
  assert.deepEqual(body.all("input").filter((input) => input.type === "checkbox").map((input) => input.checked),
    [false, true, false, false]);
  assert.ok(calls.every(([cmd]) => ["get_checkin_overview", "get_checkin_award_icon"].includes(cmd)));
  assert.deepEqual(calls.filter(([cmd]) => cmd === "get_checkin_award_icon").map(([, args]) => args),
    ["genshin", "starrail"].map((game) => ({ game, icon: "https://invalid.example/test.png" })));
  assert.equal(body.all("img").length, 0);
});

test("跨日保留本月累计但不误报今日已签，跨月清空旧对号", async (t) => {
  const { page, data, body } = setup(t);
  const status = data.roles[0].status;
  status.is_sign = true;
  status.today = "2026-07-07";
  await page.load();
  assert.equal(body.button("为<b>荧</b>签到").disabled, false);
  assert.equal(body.all("li").filter((c) => c["data-state"] === "claimed").length, 3);
  assert.equal(body.all("li").some((c) => c["data-state"] === "pending"), false);
  status.today = "2026-06-30";
  await page.load();
  assert.ok(body.all("li").every((cell) => cell["data-state"] === "future"));
});

test("托盘恢复按北京时间换月，只读本地概览并清理过期提示", async (t) => {
  const { page, data, body, actions, calls, requests } = setup(t);
  const now = t.mock.method(Date, "now", () => Date.parse("2026-07-31T15:59:59Z"));
  data.today = "2026-07-31";
  data.awards = {};
  data.roles[0].today_award = null;
  data.award_errors = { genshin: "七月日历获取失败" };
  Object.assign(data.roles[0].status, {
    today: data.today, error_day: data.today, last_checked_at: Date.now(), last_result: "需要人机验证",
  });
  await page.load();
  assert.match(body.textContent, /七月日历获取失败/);
  assert.match(body.textContent, /需要人机验证/);
  await page.checkDay();
  now.mock.mockImplementation(() => Date.parse("2026-07-31T16:00:00Z"));
  Object.assign(data, { today: "2026-08-01", year_month: "2026-08", award_errors: {} });
  page.element.hidden = true;
  await page.checkDay();
  assert.equal(requests("get_checkin_overview").length, 1);
  page.element.hidden = false;
  await page.checkDay();
  assert.match(actions.textContent, /2026-08-01/);
  assert.doesNotMatch(body.textContent, /七月日历获取失败|需要人机验证/);
  assert.deepEqual(calls.map(([cmd]) => cmd), ["get_checkin_overview", "get_checkin_overview"]);
});

test("勾选只保存三元组，全选可清空，设置失败回滚且开关不触发立即签到", async (t) => {
  let fail = false;
  const { page, body, actions, requests } = setup(t, {
    set_checkin_preferences: () => { if (fail) throw new Error("写入失败"); },
  });
  await page.load();
  const [all, first, second] = body.all("input");
  assert.equal(all.indeterminate, true);
  await second.change(true);
  assert.equal(all.checked, true);
  await all.change(false);
  assert.equal(actions.button("批量签到").disabled, true);
  await actions.all("input")[0].change(true);
  fail = true;
  await first.change(true);
  assert.equal(first.checked, false);
  assert.match(toasts.textContent, /写入失败/);
  await actions.all("input")[0].change(false);
  assert.equal(actions.all("input")[0].checked, true);
  assert.deepEqual(requests("set_checkin_preferences"), [
    { checkin_targets: [one, two] }, { checkin_targets: [] }, { auto_checkin_on_startup: true },
    { checkin_targets: [one] }, { auto_checkin_on_startup: false },
  ]);
  assert.deepEqual(requests("run_checkin"), []);
});

test("定时时间可先配置再开启，保存失败回滚，定时结果刷新本地状态", async (t) => {
  const { page, data, body, actions, requests } = setup(t, {
    set_checkin_preferences: (changes) => {
      if (changes.checkin_time === "09:10") throw new Error("保存失败");
      Object.assign(data, changes);
    },
  });
  await page.load();
  const scheduled = body.all("input").find((input) => input.role === "switch");
  const time = body.all("input").find((input) => input.type === "time");
  assert.equal(scheduled.checked, false);
  assert.equal(time.value, "08:00");
  time.value = "22:35";
  await time.events.change();
  await scheduled.change(true);
  time.value = "09:10";
  await time.events.change();
  assert.equal(time.value, "22:35");
  assert.equal(scheduled.checked, true);
  assert.equal(actions.all("input")[0].checked, false);
  assert.deepEqual(requests("set_checkin_preferences"), [
    { checkin_time: "22:35" }, { scheduled_checkin: true }, { checkin_time: "09:10" },
  ]);
  page.scheduledStart();
  assert.equal(page.busy, true);
  assert.equal(actions.button("批量签到").disabled, true);
  await actions.button("刷新状态").click();
  const message = "需要人机验证，请前往米游社 App 手动签到";
  page.scheduledFinish({ Ok: [{ ...one, status: "failed", code: "VERIFICATION_REQUIRED", message }] });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(page.busy, false);
  assert.match(body.textContent, /人机验证/);
  assert.match(toasts.textContent, /人机验证/);
  assert.equal(requests("get_checkin_overview").length, 2);
  assert.deepEqual(requests("refresh_checkin_status"), []);
  assert.deepEqual(requests("run_checkin"), []);
});

test("手动刷新与单角色签到互斥，失败后解除禁用，风控提示保留在对应角色", async (t) => {
  const pending = Promise.withResolvers();
  const risk = "需要人机验证，请前往米游社 App 手动签到";
  const { page, body, actions, requests } = setup(t, {
    refresh_checkin_status: () => pending.promise,
    run_checkin: () => [{ ...one, status: "failed", code: "VERIFICATION_REQUIRED", message: risk }],
  });
  await page.load();
  const refresh = actions.button("刷新状态");
  const request = refresh.click();
  assert.equal(page.busy, true);
  assert.equal(actions.button("批量签到").disabled, true);
  assert.ok(body.all("input").every((input) => input.disabled));
  await refresh.click();
  await body.button("为<b>荧</b>签到").click();
  assert.equal(requests("refresh_checkin_status").length, 1);
  assert.equal(requests("run_checkin").length, 0);
  pending.reject(new Error("刷新失败"));
  await request;
  assert.match(toasts.textContent, /刷新失败/);
  assert.equal(page.busy, false);
  await body.button("为<b>荧</b>签到").click();
  assert.deepEqual(requests("run_checkin"), [{ target: one, startup_only: false }]);
  assert.ok(body.all("article")[0].textContent.includes(risk));
  assert.ok(!body.all("article")[1].textContent.includes(risk));
  assert.ok(toasts.textContent.includes(risk));
});

test("刷新失败的日历有提示，批量签到后重新读取状态与奖励，防止连点", async (t) => {
  const pending = Promise.withResolvers();
  const { page, body, data, actions, requests } = setup(t, {
    refresh_checkin_status: () => ({ results: [], award_errors: { genshin: "本月奖励获取失败" } }),
    run_checkin: () => pending.promise,
  });
  delete data.awards.genshin;
  await page.load();
  await actions.button("刷新状态").click();
  assert.match(body.textContent, /本月奖励获取失败/);
  const batch = actions.button("批量签到");
  const work = batch.click();
  await batch.click();
  data.awards.genshin = data.awards.starrail;
  Object.assign(data.roles[0].status, { is_sign: true, total_sign_day: 4 });
  pending.resolve([{ ...one, status: "signed" }]);
  await work;
  assert.deepEqual(requests("run_checkin"), [{ target: null, startup_only: false }]);
  assert.equal(body.all("li")[3]["data-state"], "claimed");
  assert.equal(batch.disabled, true);
});

test("未授权、无勾选或偏好读取失败时均不启动自动签到", async (t) => {
  for (const prefs of [{}, { auto_checkin_on_startup: false, checkin_targets: [one] },
    { auto_checkin_on_startup: true, checkin_targets: [] }, Promise.reject(new Error("读取失败"))]) {
    const { page, calls } = setup(t);
    await page.onStartup(prefs);
    assert.deepEqual(calls, []);
  }
});

test("自动签到只触发一次，即使用户同时打开页面，也只用 startup_only 且不另行刷新", async (t) => {
  const pending = Promise.withResolvers();
  const { page, body, requests } = setup(t, { run_checkin: () => pending.promise });
  const prefs = { auto_checkin_on_startup: true, checkin_targets: [one] };
  const first = page.onStartup(prefs);
  await page.load();
  await page.onStartup(prefs);
  assert.match(body.textContent, /正在自动签到/);
  pending.resolve([{ ...one, status: "already_signed" }]);
  await first;
  await page.load();
  assert.deepEqual(requests("run_checkin"), [{ target: null, startup_only: true }]);
  assert.deepEqual(requests("refresh_checkin_status"), []);
});

test("后台启动遇到风控时提示前往 App，并提供跳转入口，不重试或预加载图片", async (t) => {
  const { page, body, open, calls } = setup(t, {
    run_checkin: () => [{ ...one, status: "failed", code: "VERIFICATION_REQUIRED",
      message: "需要人机验证，请前往米游社 App 手动签到" }],
  });
  body.hidden = true;
  await page.onStartup({ auto_checkin_on_startup: true, checkin_targets: [one] });
  assert.deepEqual(calls, [["run_checkin", { target: null, startup_only: true }]]);
  assert.match(toasts.textContent, /人机验证.*米游社 App/);
  assert.doesNotMatch(toasts.textContent, /签到成功/);
  toasts.button("查看签到").click();
  assert.equal(open.mock.callCount(), 1);
});

test("没有角色可扫码，读取失败可重试，奖励图仅使用本地 PNG 的 blob URL", async (t) => {
  let attempts = 0;
  const { page, body, login, data } = setup(t, {
    get_checkin_overview: () => {
      if (!attempts++) throw new Error("数据库不可用");
      return attempts === 2 ? { ...data, roles: [] } : data;
    },
    get_checkin_award_icon: () => new Uint8Array([137,80,78,71]),
  });
  await page.load();
  assert.match(body.textContent, /数据库不可用/);
  await body.button("重新读取").click();
  await body.button("扫码登录").click();
  assert.equal(login.mock.callCount(), 1);
  await page.load();
  // 图片异步替换首字占位符，页面加载本身不会等待全部图标。
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(body.all("img").length >= 31);
  assert.ok(body.all("img").every((img) => img.src.startsWith("blob:")));
});
