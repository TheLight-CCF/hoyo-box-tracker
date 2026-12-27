// 不需要真实账号、桌面窗口、图片缓存或系统剪贴板。
import assert from "node:assert/strict";
import { test } from "node:test";
import { gachaFilename, layout, renderGachaImage } from "../../ui/gacha-export.js";
import { checkSize } from "../../ui/image-export.js";

const date = "2026-12-27";
const games = ["genshin", "starrail"];
const uid = "123456789";

function example(game) {
  return {
    uid, pool_key: game === "genshin" ? "301" : "11", name: game === "genshin" ? "角色活动祈愿" : "角色活动跃迁",
    total_pulls: 198, current_pity: 9, pity_limit: 90, five_star_count: 5, avg_pulls: 37.8,
    is_up_pool: true, win_rate: 75,
    five_stars: [
      { name: "角色甲", character_id: 11, pity: 2 },
      { name: "武器乙", weapon_id: 12, pity: 47 },
      { name: "常驻丙", character_id: 13, pity: 78, is_off_banner: true },
      { name: "缺图丁", weapon_id: 14, pity: 43 },
      { name: "未知戊", pity: 19 },
    ],
  };
}

test("单栏每个五星独占一行，超长或超像素图片在分配画布前拒绝", () => {
  for (const game of games) {
    const base = layout(game, 0);
    for (const n of [1, 2, 3, 10, 100]) {
      const grid = layout(game, n);
      assert.equal(grid.width, 864);
      assert.equal(grid.height, base.height + n * base.step);
    }
    const max = Math.floor((32767 / 2 - base.height) / base.step);
    assert.doesNotThrow(() => layout(game, max));
    for (const n of [-1, 1.5, max + 1]) assert.throws(() => layout(game, n));
  }
  assert.throws(() => checkSize(4096, 4097), /尺寸过大/);
});

test("文件名只取游戏、卡池编号和本地日期", () => {
  assert.equal(gachaFilename("genshin", "301", date), "hoyo-gacha-genshin-301-20261227.png");
  assert.equal(gachaFilename("starrail", "1", date), "hoyo-gacha-starrail-1-20261227.png");
  assert.ok(!gachaFilename("starrail", uid, date).includes(uid));
});

function mockCanvas(t) {
  const calls = [];
  const gradient = () => ({ addColorStop() {} });
  const ctx = new Proxy({
    measureText: (text) => ({ width: text.length * 10 }),
    createLinearGradient: gradient, createRadialGradient: gradient,
  }, {
    get: (obj, key) => obj[key] ?? ((...args) => calls.push([key, ...args])),
  });
  const canvas = {
    getContext: () => ctx,
    toBlob(resolve, type) {
      calls.push(["encode", this.width, this.height, type]);
      resolve(new Blob(["png"]));
    },
  };
  globalThis.document = { createElement: () => canvas };
  globalThis.createImageBitmap = async () => {
    calls.push(["decode"]);
    return { width: 64, height: 64, close: () => calls.push(["close"]) };
  };
  t.mock.method(globalThis, "fetch", () => { calls.push(["network"]); throw new Error("禁止联网"); });
  t.after(() => {
    delete globalThis.document;
    delete globalThis.createImageBitmap;
  });
  return { ctx, canvas, calls, labels: () => calls.filter(([key]) => key === "fillText").map((c) => c[1]) };
}

for (const game of games) {
  test(`${game}：逐行离线读取头像和武器 / 光锥，及时释放，缺图显示首字且不绘制 UID`, async (t) => {
    const { calls, canvas, labels } = mockCanvas(t);
    const pool = example(game);
    const reader = (type) => async (name, id) => {
      calls.push([type, name, id]);
      if (id === 13) throw new Error("缓存损坏");
      return id === 14 ? new Uint8Array() : new Uint8Array([1]);
    };
    const png = await renderGachaImage(game, pool, date, reader("avatar"), reader("item"));
    assert.deepEqual(png, new TextEncoder().encode("png"));
    const grid = layout(game, 5);
    assert.deepEqual(calls[0], ["scale", 2, 2]);
    assert.deepEqual(calls.at(-1), ["encode", grid.width * 2, grid.height * 2, "image/png"]);
    assert.equal(canvas.width, 0);
    assert.equal(canvas.height, 0);
    assert.deepEqual(calls.filter(([k]) => ["avatar", "item", "decode", "close", "network"].includes(k)), [
      ["avatar", game, 11], ["decode"], ["close"], ["item", game, 12], ["decode"], ["close"],
      ["avatar", game, 13], ["item", game, 14],
    ]);
    assert.equal(calls.filter(([key]) => key === "drawImage").length, 2);
    const text = labels();
    const names = pool.five_stars.map((p) => p.name);
    assert.deepEqual(text.filter((s) => names.includes(s)), names);
    const positions = calls.filter(([k, s]) => k === "fillText" && names.includes(s));
    assert.deepEqual(positions.map((c) => c[3]), names.map((_, i) => grid.top + i * grid.step));
    const title = game === "genshin" ? "原神 · 祈愿记录" : "崩坏：星穹铁道 · 跃迁记录";
    for (const s of [title, "常", "缺", "未", "已垫 9 抽", " / 90", "37.8", "75.0%", "78 抽"]) {
      assert.ok(text.includes(s), s);
    }
    assert.equal(text.filter((s) => s === "歪").length, 1);
    assert.ok(text.join("").includes(date) && text.join("").includes(pool.name));
    assert.doesNotMatch(text.join(""), /UID|123456789/i);
  });
}

test("常驻池无不歪率，尚未抽到五星也能导出，空池不能导出", async (t) => {
  const { labels } = mockCanvas(t);
  const pool = { ...example("starrail"), is_up_pool: false, name: "群星跃迁", win_rate: null,
    avg_pulls: null, total_pulls: 7, current_pity: 7, five_star_count: 0, five_stars: [] };
  await renderGachaImage("starrail", pool, date);
  assert.ok(labels().includes("不歪率"));
  assert.equal(labels().filter((s) => s === "–").length, 2);
  assert.doesNotMatch(labels().join(""), /%|null|undefined/);
  assert.ok(labels().includes("已垫 7 抽"));
  await assert.rejects(renderGachaImage("starrail", { ...pool, total_pulls: 0 }, date), /没有抽卡记录/);
});

test("绘制中断仍关闭位图，PNG 超出 32 MiB 不读取二进制", async (t) => {
  const { canvas, ctx, calls } = mockCanvas(t);
  const pool = example("genshin");
  ctx.drawImage = () => { throw new Error("绘制中断"); };
  await assert.rejects(renderGachaImage("genshin", pool, date, async () => new Uint8Array([1])), /绘制中断/);
  assert.deepEqual(calls.at(-1), ["close"]);
  assert.equal(canvas.width, 0);
  canvas.toBlob = (resolve) => resolve({ size: 32 * 1024 ** 2 + 1 });
  await assert.rejects(renderGachaImage("genshin", pool, date), /32 MiB/);
  assert.equal(canvas.height, 0);
});

test("工具栏跟随卡池禁用，导出期间切换标签仍保存点击时的卡池，复制与保存复用二进制 IPC", async (t) => {
  const { canvas, labels } = mockCanvas(t);
  class Element {
    children = [];
    dataset = {};
    style = {};
    setAttribute(k, v) { this[k] = v; }
    addEventListener(k, fn) { this[k] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = nodes; }
    querySelector(selector) {
      return this.children.find((child) => child["aria-pressed"] === "true" || child.tag === selector);
    }
    focus() {}
    get text() { return this.children.map((c) => c.text ?? c).join(""); }
    find(text) {
      if (this.text === text && this.tag === "button") return this;
      for (const child of this.children) {
        const match = child.find?.(text);
        if (match) return match;
      }
    }
  }
  const toasts = new Element();
  const element = (tag) => Object.assign(new Element(), { tag });
  document.createElement = (tag) => tag === "canvas" ? canvas : element(tag);
  document.createElementNS = (_, tag) => element(tag);
  document.querySelector = () => toasts;
  t.mock.method(globalThis, "setTimeout", () => 0);
  const pool = { ...example("genshin"), name: "武器活动祈愿", pool_key: "302", pity_limit: 80,
    total_pulls: 9, five_star_count: 0, avg_pulls: null, win_rate: null, five_stars: [] };
  const empty = { ...pool, name: "常驻祈愿", pool_key: "200", total_pulls: 0, current_pity: 0 };
  const ipc = [];
  const invoke = async (cmd, bytes, options) => {
    if (cmd === "get_gacha_summary") return { uid, pools: [empty, pool], cooldown_secs: 0, last_synced_at: null };
    ipc.push({ cmd, bytes, options });
    return "saved.png";
  };
  globalThis.window = { __TAURI__: { core: { invoke } } };
  t.after(() => delete globalThis.window);
  const { createGacha } = await import("../../ui/gacha.js");
  const view = createGacha("genshin", {});
  await view.load();
  const find = (s) => view.element.find(s);
  const copy = find("复制图片");
  const save = find("导出图片");
  assert.ok(copy.disabled && save.disabled);
  find(pool.name).click();
  assert.ok(!copy.disabled && !save.disabled);
  const pending = save.click();
  assert.ok(copy.disabled && save.disabled);
  await copy.click();
  find(empty.name).click();
  await pending;
  assert.ok(copy.disabled && save.disabled);
  assert.match(toasts.text, /已保存 saved.png/);
  assert.ok(labels().includes(" / 80"));
  find(pool.name).click();
  await copy.click();
  assert.match(toasts.text, /已复制到剪贴板/);
  assert.ok(!copy.disabled && !save.disabled);
  assert.deepEqual(ipc.map((entry) => entry.cmd), ["save_box_image", "copy_box_image"]);
  const headers = ipc[0].options.headers;
  assert.equal(headers["x-game"], "genshin");
  assert.match(headers["x-default-name"], /^hoyo-gacha-genshin-302-\d{8}\.png$/);
  for (const { bytes } of ipc) assert.deepEqual(bytes, new TextEncoder().encode("png"));
});
