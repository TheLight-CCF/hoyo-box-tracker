// 只模拟设置页用到的 DOM 与 Tauri IPC，运行真实的设置和 toast 逻辑。
import assert from "node:assert/strict";
import { test } from "node:test";

class Element {
  children = [];
  events = {};
  setAttribute(key, value) { this[key] = value; }
  addEventListener(name, fn) { this.events[name] = fn; }
  append(...items) { this.children.push(...items); }
  replaceChildren(...items) { this.children = items; }
  set textContent(text) { this.replaceChildren(text); }
  get textContent() { return this.children.map((c) => c.textContent ?? c).join(""); }
  click() { return this.events.click({ currentTarget: this }); }
  remove() {}
  scrollIntoView() { this.scrolled = true; }
  find(match) {
    if (match(this)) return this;
    for (const node of this.children) {
      const found = node.find?.(match);
      if (found) return found;
    }
  }
  button(label) { return this.find((node) => node.events.click && node.textContent === label); }
}

const toasts = new Element();
globalThis.document = {
  createElement: () => new Element(),
  createElementNS: () => new Element(),
  querySelector: (selector) => selector === "#toasts" ? toasts : new Element(),
};
let invoke;
globalThis.window = { __TAURI__: { core: { invoke: (...args) => invoke(...args) } } };
const { createSettings } = await import("../../ui/settings.js");

function setup(t, mode, enabled, check) {
  t.mock.method(globalThis, "setTimeout", () => {});
  toasts.replaceChildren();
  const calls = [];
  invoke = async (command, args) => {
    calls.push([command, args]);
    if (command === "get_settings") return { mode, check_update_on_startup: enabled, update_mirror: "" };
    if (command === "check_for_updates") return check();
    if (command === "install_update") throw new Error("校验失败");
    if (command !== "set_update_preferences") assert.fail(command);
  };
  const manage = t.mock.fn();
  const settings = createSettings({ manage, isSyncing: () => false });
  return { ...settings, manage, calls };
}

const release = () => ({ version: "1.2.3", notes: "<b>纯文本</b>" });

test("启动检查默认关闭，手动检查可查看说明，开发态没有安装入口", async (t) => {
  const page = setup(t, "development", false, release);
  await page.checkOnStartup();
  assert.deepEqual(page.calls, [["get_settings", { includeStats: false }]]);
  await page.element.button("检查更新").click();
  assert.match(page.element.textContent, /v1\.2\.3<b>纯文本<\/b>/);
  assert.equal(page.element.button("立即更新"), undefined);
  assert.equal(toasts.textContent, "");
});

test("静默失败不弹提示，手动检查仍能重试", async (t) => {
  const page = setup(t, "installed", true, () => { throw new Error("离线"); });
  await page.checkOnStartup();
  assert.equal(toasts.textContent, "");
  await page.element.button("检查更新").click();
  assert.match(toasts.textContent, /离线/);
});

test("启动只检查一次，前往更新定位到说明，安装失败后可以重试", async (t) => {
  const page = setup(t, "portable", true, release);
  await page.checkOnStartup();
  await page.checkOnStartup();
  assert.equal(page.calls.filter(([name]) => name === "check_for_updates").length, 1);
  assert.match(toasts.textContent, /v1\.2\.3/);
  await toasts.button("前往更新").click();
  assert.equal(page.manage.mock.callCount(), 1);
  assert.ok(page.element.find((node) => node.scrolled));
  await page.element.button("立即更新").click();
  assert.deepEqual(page.calls.at(-1), ["install_update", { version: "1.2.3" }]);
  assert.match(toasts.textContent, /校验失败/);
  assert.equal(page.element.button("立即更新").disabled, false);
});

test("开关与中转分开保存，更换中转清除旧的安装入口", async (t) => {
  const page = setup(t, "installed", true, release);
  await page.checkOnStartup();
  const toggle = page.element.find((node) => node.role === "switch");
  toggle.checked = false;
  await toggle.events.change();
  assert.deepEqual(page.calls.at(-1), ["set_update_preferences", { check_update_on_startup: false }]);
  page.element.find((node) => node.type === "url").value = " https://mirror.example ";
  await page.element.button("保存").click();
  assert.deepEqual(page.calls.at(-1), ["set_update_preferences", { update_mirror: "https://mirror.example" }]);
  assert.equal(page.element.button("立即更新"), undefined);
});
