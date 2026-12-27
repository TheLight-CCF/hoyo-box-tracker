import assert from "node:assert/strict";
import { test } from "node:test";

// IPC 与 DOM 只在本测试进程中模拟，不打开真实账号或数据库。
let invoke;
globalThis.window = { __TAURI__: { core: { invoke: (...args) => invoke(...args) } } };
const { createTimeline, panelChanges } = await import("../../ui/timeline.js");
const stat = (property_type, name, value) => ({ property_type, name, value });
const diff = {
  before: {
    panel: [stat(20, "暴击率", "72.1%"), stat(2001, "攻击力", "2,100"), stat(28, "元素精通", "0.0")],
    equip_crit_score: 201.1,
  },
  after: {
    panel: [stat(2001, "攻击力", "2,010"), stat(28, "元素精通", "0"), stat(20, "暴击率", "78.4%")],
    equip_crit_score: 211.4,
  },
};

test("按属性编号匹配，百分比按百分点计算，忽略相等、缺失和无效值", () => {
  assert.deepEqual(panelChanges("genshin", diff), [
    { name: "攻击力", from: "2,100", to: "2,010", change: "-90", up: false },
    { name: "暴击率", from: "72.1%", to: "78.4%", change: "+6.3%", up: true },
    { name: "圣遗物双爆分", from: "201.1", to: "211.4", change: "+10.3", up: true },
  ]);
  assert.deepEqual(panelChanges("genshin", null), []);
  assert.deepEqual(panelChanges("genshin", {
    before: diff.before,
    after: { ...diff.before, panel: [stat(20, "暴击率", "–"), stat(23, "元素充能效率", "120.0%")] },
  }), []);
  const changes = panelChanges("starrail", {
    before: { panel: [stat(5, "暴击率", "65.0％")], equip_crit_score: 201 },
    after: { panel: [stat(5, "暴击率", "64.9%")], equip_crit_score: 200 },
  });
  assert.deepEqual(changes.map(({ name, change }) => [name, change]), [
    ["暴击率", "-0.1%"], ["遗器双爆分", "-1.0"],
  ]);
});

class Element {
  children = [];
  constructor(tag) { this.tag = tag; }
  setAttribute(key, value) { this[key] = value; }
  addEventListener(key, fn) { this[key] = fn; }
  removeEventListener(key) { delete this[key]; }
  append(...nodes) {
    for (const node of nodes) {
      if (node instanceof Element) node.parent = this;
      this.children.push(node);
    }
  }
  replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
  remove() { this.parent.children = this.parent.children.filter((child) => child !== this); }
  get text() { return this.children.map((node) => node.text ?? node).join(""); }
  all(tag) {
    return [this, ...this.children.flatMap((child) => child.all?.(tag) ?? [])].filter((node) => node.tag === tag);
  }
  expand() { this.open = true; return this.toggle?.(); }
}

function timeline(readDiff) {
  globalThis.document = {
    createElement: (tag) => new Element(tag),
    createElementNS: (_, tag) => new Element(tag),
  };
  const events = [
    { event_type: "NEW_CHAR", character_id: 2, character_name: "乙", fetched_at: 30, summary: "获得乙" },
    { event_type: "LEVEL_UP", character_id: 1, character_name: "甲", fetched_at: 20, summary: "甲升级" },
    { event_type: "EQUIP_CHANGED", character_id: 1, character_name: "甲", fetched_at: 20, summary: "甲换装",
      before: [], after: [{ pos: 1, name: "花朵", level: 20, main_stat: stat(2, "生命值", "4780"), sub_stats: [] }] },
    { event_type: "WEAPON_CHANGED", character_id: 1, character_name: "甲", fetched_at: 10, summary: "甲换武器" },
    { event_type: "RANK_UP", character_id: 1, character_name: "甲", fetched_at: 5, summary: "甲命座提升" },
  ];
  const calls = [];
  invoke = async (cmd, args) => {
    if (cmd === "get_avatar") return new Uint8Array();
    calls.push([cmd, args]);
    if (cmd === "get_event_characters") return [{ id: 2, name: "乙" }, { id: 1, name: "甲" }];
    if (cmd === "get_events") {
      return events.filter((event) => args.char_id == null || args.char_id === event.character_id).slice(0, args.limit);
    }
    if (cmd === "get_event_diff") return readDiff(args);
    throw new Error(cmd);
  };
  const view = createTimeline("genshin", { find: () => null });
  return { ...view, calls, events };
}

test("下拉选择通过 IPC 在分页前筛选，切换后按同步时间分组，刷新保留有效选择", async () => {
  const { element, calls, load, events } = timeline();
  events.unshift(...Array(200).fill(events[0]));
  await load();
  const [select] = element.all("select");
  assert.deepEqual(select.all("option").map((o) => o.text), ["全部角色", "乙", "甲"]);
  assert.doesNotMatch(element.text, /甲升级/);
  select.value = "1";
  await select.change();
  assert.deepEqual(calls.at(-1), ["get_events", { game: "genshin", char_id: 1, limit: 200 }]);
  assert.doesNotMatch(element.text, /获得乙/);
  assert.match(element.text, /甲升级/);
  assert.equal(element.all("section").length, 3);
  await load();
  assert.equal(select.value, "1");
  select.value = "";
  await select.change();
  assert.match(element.text, /获得乙/);
  assert.ok(calls.every(([cmd]) => cmd !== "get_event_diff"));
});

test("仅展开时查询，同次同步同角色共用结果，面板排在词条上方并标出涨跌", async () => {
  const { element, load, calls } = timeline(() => diff);
  await load();
  const details = element.all("details");
  assert.equal(details.length, 4);
  assert.equal(calls.length, 2);
  const [level, equip, weapon, rank] = details;
  await Promise.all([level.expand(), equip.expand()]);
  await equip.expand();
  assert.deepEqual(calls.slice(2), [["get_event_diff", { game: "genshin", char_id: 1, fetched_at: 20 }]]);
  assert.match(equip.text, /面板数值变化.*暴击率 72.1% → 78.4%\(\+6.3%\).*花朵/);
  assert.deepEqual(equip.all("b").filter((node) => node["data-direction"]).map((node) => node["data-direction"]),
    ["down", "up", "up"]);
  await weapon.expand();
  await rank.expand();
  assert.deepEqual(calls.slice(3).map(([, args]) => args.fetched_at), [10, 5]);
});

test("无基线、面板不变或查询失败均不影响原装备词条", async () => {
  for (const read of [() => null, () => ({ ...diff, after: diff.before }), () => { throw new Error("读取失败"); }]) {
    const { element, load } = timeline(read);
    await load();
    const [level, equip] = element.all("details");
    await level.expand();
    await equip.expand();
    assert.doesNotMatch(element.text, /面板数值变化/);
    assert.match(equip.text, /未装备.*花朵/);
    assert.equal(element.all("details").length, 3);
  }
});
