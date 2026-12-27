// 合成角色、离线图片和 IPC，不需要游戏账号、文件对话框或系统剪贴板。
import assert from "node:assert/strict";
import { test } from "node:test";
import { characterFilename, renderCharacterImage } from "../../ui/character-export.js";
import { GAMES } from "../../ui/games.js";

const date = "2026-12-27";
const uid = "123456789";
const png = new TextEncoder().encode("png");

function example(game) {
  const rail = game === "starrail";
  const stat = (property_type, name, value, times) => ({ property_type, name, value, times });
  const piece = {
    pos: rail ? 3 : 5, name: "星夜之光", level: rail ? 15 : 20, rarity: 5,
    main_stat: stat(rail ? 5 : 20, "暴击率", "31.1%"),
    sub_stats: [
      stat(rail ? 53 : 22, "暴击伤害", "18.7%", rail ? 3 : 2),
      stat(rail ? 33 : 6, "攻击力", "9.9%", rail ? 2 : 1),
      stat(rail ? 27 : 2, "生命值", "239", 1),
      { ...stat(rail ? 52 : 20, "暴击率", "99.9%", 9), is_preview: true },
    ],
  };
  const orb = {
    ...piece, name: "星海的回忆", pos: 5,
    main_stat: stat(22, "量子属性伤害提高", "38.8%"),
    sub_stats: [stat(52, "暴击率", "4.0%", 1)],
  };
  return {
    id: rail ? 1001 : 10000089, uid, name: "漫游者", element: rail ? "quantum" : "Pyro",
    rarity: 5, rank: 3, level: 80, sets: [{ name: "星夜", count: 3 }],
    weapon_info: { id: 89, name: "月之影", rarity: 5, level: 70, refinement: 2, icon: "https://invalid/" + uid },
    detail: {
      panel: [
        stat(rail ? 5 : 20, "暴击率", "85.8%"),
        stat(rail ? 1 : 2000, "生命值", "18000"),
        stat(rail ? 14 : 40, "零增伤", "0%"),
        stat(rail ? 12 : 41, "有效增伤", "12.5%"),
      ],
      [GAMES[game].talentField]: [{ kind: "战技", level: 8, bonus: 3 }],
      ...(rail ? { relics: [piece], ornaments: [orb] } : { artifacts: [piece] }),
    },
  };
}

function mockCanvas(t) {
  const calls = [];
  const labels = [];
  const gradient = () => ({ addColorStop() {} });
  const ctx = new Proxy({
    measureText: (text) => ({ width: text.length * 10 }),
    createLinearGradient: gradient, createRadialGradient: gradient,
    fillText(text) { labels.push({ text, color: this.fillStyle }); },
    drawImage() { calls.push("draw"); },
    scale(x, y) { calls.push([x, y]); },
  }, { get: (obj, key) => obj[key] ?? (() => {}) });
  const canvas = {
    getContext: () => ctx,
    toBlob(resolve, type) {
      calls.push([this.width, this.height, type]);
      resolve(new Blob([png]));
    },
  };
  globalThis.document = { createElement: () => canvas };
  globalThis.Path2D = class { constructor(path) { calls.push(path); } };
  globalThis.createImageBitmap = async () => ({
    width: 32, height: 32, close() { calls.push("close"); },
  });
  const fetch = t.mock.method(globalThis, "fetch", () => { throw new Error("禁止联网"); });
  t.after(() => {
    delete globalThis.document;
    delete globalThis.Path2D;
    delete globalThis.createImageBitmap;
    assert.equal(fetch.mock.callCount(), 0);
  });
  return {
    canvas, ctx, calls, labels,
    texts: () => labels.map(({ text }) => text),
    color: (s) => labels.find(({ text }) => text === s).color,
  };
}

test("默认文件名只含游戏、最多八位的角色编号与本地日期", () => {
  assert.equal(characterFilename("genshin", 10000089, date), "hoyo-character-genshin-10000089-20261227.png");
  assert.equal(characterFilename("starrail", 1001, date), "hoyo-character-starrail-1001-20261227.png");
  for (const id of [uid, 1000000000, "../" + uid]) {
    assert.equal(characterFilename("genshin", id, date), "hoyo-character-genshin-20261227.png");
  }
});

for (const game of ["genshin", "starrail"]) {
  const rail = game === "starrail";
  const terms = GAMES[game];
  test(terms.name + "离线高清绘制、位图释放及自定义词条联动", async (t) => {
    const { canvas, calls, labels, texts, color } = mockCanvas(t);
    const character = example(game);
    const read = async (key, id) => { calls.push([key, id]); return png; };
    const render = (selected) => renderCharacterImage(game, character, selected, date, read, read);
    assert.deepEqual(await render(terms.defaultEffective), png);
    assert.deepEqual(calls.slice(0, 7), [
      [2, 2], [game, character.id], "draw", "close", [game, 89], "draw", "close",
    ]);
    assert.deepEqual(calls.at(-1), [2560, 1440, "image/png"]);
    assert.equal(canvas.width, 0);
    const paths = calls.filter((s) => typeof s === "string" && s.startsWith("M"));
    assert.equal(new Set(paths).size, terms.slots.length);
    const all = texts();
    for (const s of [
      "漫游者", "月之影", "★★★★★", terms.refinement + " 2", terms.rank.name + " 3", terms.talent,
      "11", "(8+3)", "星夜 2件套", "有效增伤", "离线导出", date, "3 词条", "↑2",
      ...terms.slots.map(([, name]) => name),
      ...(rail ? ["隧洞遗器", "位面饰品", "量子属性伤害提高", "1 词条"] : []),
    ]) assert.ok(all.includes(s), s);
    assert.ok(all.indexOf("18000") < all.indexOf("85.8%"));
    assert.doesNotMatch(all.join("|"), /123456789|UID|undefined|零增伤|↑[89]/);
    const score = terms.equip + "双爆分";
    assert.equal(all[all.indexOf(score) + 1], rail ? "88.9" : "80.9");
    assert.equal(all[all.indexOf("总有效词条数") + 1], rail ? "4" : "3");
    assert.equal(color("预览"), color("99.9%"));
    const highlight = color("18.7%");
    assert.notEqual(highlight, color("99.9%"));
    assert.notEqual(highlight, color("9.9%"));

    labels.length = 0;
    await render([rail ? 33 : 6]);
    assert.equal(texts()[texts().indexOf(score) + 1], rail ? "88.9" : "80.9");
    assert.equal(texts()[texts().indexOf("总有效词条数") + 1], "2");
    assert.ok(texts().includes("2 词条"));
    assert.equal(highlight, color("9.9%"));
    assert.notEqual(highlight, color("18.7%"));
  });

  test(terms.name + "缺图、空槽位及未装备" + terms.weapon, async (t) => {
    const { texts, calls } = mockCanvas(t);
    const character = example(game);
    const missing = async () => new Uint8Array();
    const broken = async () => { throw new Error("本地图片损坏"); };
    await renderCharacterImage(game, character, [], date, missing, broken);
    assert.ok(texts().includes("漫") && texts().includes("月"));
    assert.ok(!calls.includes("draw"));
    assert.equal(texts().filter((s) => s === "未装备").length, 4);
    character.weapon_info = null;
    const read = t.mock.fn(missing);
    await renderCharacterImage(game, character, [], date, broken, read);
    assert.ok(texts().includes("未装备" + terms.weapon));
    assert.equal(read.mock.callCount(), 0);
  });
}

test("绘制中断仍释放位图和画布", async (t) => {
  const { canvas, ctx, calls } = mockCanvas(t);
  ctx.drawImage = () => { throw new Error("绘制中断"); };
  await assert.rejects(renderCharacterImage("genshin", example("genshin"), [], date, async () => png), /绘制中断/);
  assert.equal(calls.at(-1), "close");
  assert.equal(canvas.height, 0);
});

test("抽屉复用二进制 IPC，导出期间切换角色和词条不会混入新数据", async (t) => {
  const { canvas, texts, labels } = mockCanvas(t);
  class Element {
    children = [];
    dataset = {};
    constructor(tag) { this.tag = tag; }
    setAttribute(k, v) { this[k] = v; }
    addEventListener(k, fn) { this[k] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = nodes; }
    get text() { return this.children.map((c) => c.text ?? c).join(""); }
    find(text) {
      if (this.tag === "button" && this.text === text) return this;
      for (const child of this.children) {
        const match = child.find?.(text);
        if (match) return match;
      }
    }
  }
  const toasts = new Element();
  document.createElement = (tag) => tag === "canvas" ? canvas : new Element(tag);
  document.createElementNS = (_, tag) => new Element(tag);
  document.querySelector = () => toasts;
  t.mock.method(globalThis, "setTimeout", () => 0);
  const storage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: () => null, setItem() { throw new Error("只读"); } },
  });
  const a = example("genshin");
  const b = { ...example("genshin"), name: "远行者", id: 10000090, weapon_info: null };
  const ipc = [];
  const pendingIcon = Promise.withResolvers();
  let fail = false;
  const invoke = async (cmd, bytes, options) => {
    if (cmd === "get_character_detail") return bytes.char_id === a.id ? a : b;
    if (cmd === "get_avatar") return new Uint8Array();
    if (cmd === "get_item_icon") return pendingIcon.promise;
    ipc.push({ cmd, bytes, options });
    if (fail) throw new Error("剪贴板不可用");
    return "panel.png";
  };
  globalThis.window = { __TAURI__: { core: { invoke } } };
  t.after(() => {
    delete globalThis.window;
    if (storage) Object.defineProperty(globalThis, "localStorage", storage);
    else delete globalThis.localStorage;
  });
  const { createInspector } = await import("../../ui/inspector.js");
  const view = createInspector("genshin", {});
  const find = (s) => view.element.find(s);
  await view.open(a);
  find("攻击%").click();
  const saving = find("导出面板图").click();
  find("恢复默认").click();
  await view.open(b);
  const copy = find("复制面板图");
  const save = find("导出面板图");
  assert.ok(copy.disabled && save.disabled);
  await copy.click();
  pendingIcon.resolve(new Uint8Array());
  await saving;
  assert.match(toasts.text, /已保存 panel.png/);
  assert.ok(texts().includes(a.name) && !texts().includes(b.name));
  assert.ok(texts().includes("5 词条"));
  assert.ok(!copy.disabled && !save.disabled);
  const headers = ipc[0].options.headers;
  assert.equal(headers["x-game"], "genshin");
  assert.match(headers["x-default-name"], /^hoyo-character-genshin-10000089-\d{8}\.png$/);

  labels.length = 0;
  await copy.click();
  assert.ok(texts().includes(b.name) && !texts().includes(a.name));
  assert.ok(texts().includes("3 词条") && texts().includes("未装备武器"));
  assert.match(toasts.text, /已复制到剪贴板/);
  assert.deepEqual(ipc.map(({ cmd }) => cmd), ["save_box_image", "copy_box_image"]);
  for (const { bytes } of ipc) assert.deepEqual(bytes, png);
  fail = true;
  await copy.click();
  assert.match(toasts.text, /剪贴板不可用/);
  assert.ok(!copy.disabled && !save.disabled);
});
