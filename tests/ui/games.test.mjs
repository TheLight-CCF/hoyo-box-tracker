// 界面规则的离线测试，与 Rust 测试共用真实样本。运行：node --test tests/ui/games.test.mjs

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  GAMES,
  activePieces,
  compareCharacters,
  critScore,
  effectiveCount,
  loadEffectiveStats,
  luckLevel,
  panelStats,
  panelValue,
  saveEffectiveStats,
  shortSetName,
  sortOptions,
  substatTier,
  totalEffectiveCount,
  upgradeCount,
} from "../../ui/games.js";

const sample = (file) =>
  JSON.parse(readFileSync(new URL(`../../data/raw_samples/${file}`, import.meta.url), "utf8"));
const genshin = sample("genshin.json").character_detail.data;
const starrail = sample("starrail.json").avatar_info.data;

/** 样本中的全部角色，字段统一为 `{ element, equips: [{ level, rarity, pos, stats }], panel }`。 */
const CHARACTERS = {
  genshin: genshin.list.map(({ base, relics, selected_properties }) => ({
    element: base.element,
    equips: relics.map((relic) => ({ ...relic, stats: relic.sub_property_list })),
    panel: selected_properties.map((stat) => ({ ...stat, value: stat.final })),
  })),
  starrail: starrail.avatar_list.map(({ element, relics, ornaments, properties }) => ({
    element,
    equips: [...relics, ...ornaments].map((relic) => ({ ...relic, stats: relic.properties })),
    panel: properties.map((stat) => ({ ...stat, value: stat.final })),
  })),
};
const NAMES = { genshin: genshin.property_map, starrail: starrail.property_info };

for (const game of Object.keys(GAMES)) {
  const equips = CHARACTERS[game].flatMap((character) => character.equips);

  test(`${game}：真实副词条都有级别，且与名称相符`, () => {
    const flat = ["生命值", "攻击力", "防御力"];
    const primary = ["暴击率", "暴击伤害", ...(game === "starrail" ? ["速度"] : [])];
    for (const stat of equips.flatMap((equip) => equip.stats)) {
      const { name } = NAMES[game][stat.property_type];
      const expected = primary.includes(name) ? 1 : flat.includes(name) && !stat.value.endsWith("%") ? 3 : 2;
      assert.equal(substatTier(game, stat), expected, `${name} ${stat.value}`);
    }
  });

  // 满级五星共强化 5 次；初始只有 3 条副词条时，第一次用于解锁第 4 条，因此也可能是 4 次。
  test(`${game}：满级五星的强化次数合计为 4 或 5`, () => {
    const maxLevel = { genshin: 20, starrail: 15 }[game];
    const maxed = equips.filter((equip) => equip.rarity === 5 && equip.level === maxLevel);
    assert.ok(maxed.length > 50);
    for (const { name, stats } of maxed) {
      const total = stats.reduce((sum, stat) => sum + upgradeCount(game, stat), 0);
      assert.ok(total === 4 || total === 5, `${name} 合计 ${total} 次`);
    }
  });

  test(`${game}：未强化的装备没有强化次数`, () => {
    const fresh = equips.filter((equip) => equip.level === 0).flatMap((equip) => equip.stats);
    assert.ok(fresh.length > 0);
    assert.ok(fresh.every((stat) => upgradeCount(game, stat) === 0));
  });

  test(`${game}：部位与元素齐全`, () => {
    assert.ok(equips.every(({ pos }) => GAMES[game].slots[pos - 1]));
    assert.ok(CHARACTERS[game].every(({ element }) => GAMES[game].elements[element]));
  });

  test(`${game}：面板每行三项对齐，关键面板都存在`, () => {
    const rows = GAMES[game].panelOrder;
    for (const { panel } of CHARACTERS[game]) {
      const stats = panelStats(game, panel);
      stats.slice(0, Math.floor(stats.length / 3) * 3).forEach((stat, index) => {
        assert.ok(rows[Math.floor(index / 3)].includes(stat.property_type), `第 ${index + 1} 项`);
      });
      for (const [type] of GAMES[game].quickStats) {
        assert.ok(panel.some((stat) => stat.property_type === type));
      }
    }
  });
}

const stat = (property_type, value) => ({ property_type, value });

test("面板排序仍能解析百分比、分组数字和小数", () => {
  assert.equal(panelValue([stat(5, "65.2％")], 5), 65.2);
  assert.equal(panelValue([stat(2000, " 23,456 ")], 2000), 23456);
  assert.equal(panelValue([stat(4, "134.6")], 4), 134.6);
  assert.equal(panelValue([stat(5, "–")], 5), 0);
  assert.equal(panelValue([], 5), 0);
});

test("双爆分只计入装备主词条与非预览副词条，与 Rust 摘要一致", () => {
  const cases = JSON.parse(readFileSync(new URL("../fixtures/equip-crit-score.json", import.meta.url), "utf8"));
  for (const { detail, weapon_info, expected } of cases) {
    const { game, panel } = detail;
    assert.equal(critScore(game, { ...detail, weapon_info }), expected);
    assert.equal(critScore(game, { ...detail, panel: [], weapon_info: null }), expected);
    assert.equal(critScore(game, { panel, weapon_info }), 0);
  }
});

test("双游初始副词条和强化折算一致，预览与固定值不计入默认选择", () => {
  const flower = { sub_stats: [
    { property_type: 20, times: 2 }, { property_type: 22, times: 0 },
    { property_type: 5, times: 1 }, { property_type: 6, times: 1 },
  ] };
  const head = { sub_stats: [
    { property_type: 52, times: 3 }, { property_type: 53, times: 1 },
    { property_type: 51, times: 3, is_preview: true }, { property_type: 29, times: 2 },
  ] };
  assert.equal(effectiveCount("genshin", flower), 4);
  assert.equal(effectiveCount("starrail", head), 4);
  assert.equal(effectiveCount("genshin", flower, [6]), 2);
  assert.equal(effectiveCount("starrail", head, [51]), 0);
  assert.equal(effectiveCount("genshin", flower, []), 0);
  assert.equal(effectiveCount("genshin", { sub_stats: [{ property_type: 20 }] }), 1);
  assert.equal(totalEffectiveCount("genshin", { artifacts: [flower] }, [20, 6]), 5);
  const rope = { sub_stats: [{ property_type: 51, times: 2 }, { property_type: 59, times: 3 }] };
  const build = { relics: [head], ornaments: [rope] };
  assert.equal(totalEffectiveCount("starrail", build), 6);
  assert.equal(totalEffectiveCount("starrail", build, [59]), 3);
  assert.equal(totalEffectiveCount("starrail", {}), 0);
});

test("有效词条按游戏和角色隔离，允许清空，损坏数据与存储异常回退默认值", (t) => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete globalThis.localStorage;
  });
  const values = new Map();
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
  } });
  assert.equal(saveEffectiveStats("genshin", 1, [3, 23]), true);
  assert.deepEqual(loadEffectiveStats("genshin", 1), [3, 23]);
  assert.deepEqual(loadEffectiveStats("genshin", 2), [20, 22]);
  assert.deepEqual(loadEffectiveStats("starrail", 1), [52, 53, 51]);
  saveEffectiveStats("genshin", 1, []);
  assert.deepEqual(loadEffectiveStats("genshin", 1), []);
  const [key] = values.keys();
  for (const bad of ["{", "{}", "[20,20]", "[20,5]", '["22"]', "[52]"]) {
    values.set(key, bad);
    assert.deepEqual(loadEffectiveStats("genshin", 1), [20, 22]);
  }
  Object.defineProperty(globalThis, "localStorage", { get() { throw new Error("禁用存储"); } });
  assert.deepEqual(loadEffectiveStats("starrail", 1), [52, 53, 51]);
  assert.equal(saveEffectiveStats("starrail", 1, [51]), false);
});

test("进阶排序按游戏展示，降序排列，连续切换时同分恢复后端顺序", () => {
  for (const [game, labels] of [
    ["genshin", "等级 命座 星级 双爆分 暴击 暴伤 精通 充能 生命 攻击"],
    ["starrail", "等级 星魂 星级 双爆分 速度 暴击 暴伤 击破 生命 攻击"],
  ]) {
    const options = sortOptions(game);
    assert.equal(options.map(([, label]) => label).join(" "), labels);
    const rate = options.find(([, label]) => label === "暴击")[0];
    const rows = [[60, 50], [75, 50], [70, 30], [99, undefined]].map(
      ([value, equip_crit_score], position) => ({
        character: { panel: [stat(Number(rate), `${value}%`)], equip_crit_score },
        position,
      }),
    );
    const order = (key) => rows.sort(compareCharacters(key)).map((row) => row.position);
    assert.deepEqual(order(rate), [3, 1, 2, 0]);
    assert.deepEqual(order("crit"), [0, 1, 2, 3]);
    assert.deepEqual(order(options.at(-1)[0]), [0, 1, 2, 3]);
  }
});

test("同样强化过两次的词条，两款游戏得到相同的次数", () => {
  assert.equal(upgradeCount("genshin", { times: 2 }), 2);
  assert.equal(upgradeCount("starrail", { times: 3 }), 2);
});

test("预告词条、旧快照与未知属性不会产生误导", () => {
  assert.equal(upgradeCount("starrail", { times: 3, is_preview: true }), 0);
  assert.equal(upgradeCount("starrail", {}), 0);
  assert.equal(substatTier("genshin", { property_type: 52 }), 0, "两款游戏的编号互不相通");
});

test("原神的套装简称不超过三个字，且互不重复", () => {
  const equips = CHARACTERS.genshin.flatMap((character) => character.equips);
  const names = new Set([
    ...equips.map((equip) => equip.set.name),
    ...Object.keys(GAMES.genshin.setNicknames),
  ]);
  const short = [...names].map((name) => shortSetName("genshin", name));
  assert.ok(short.every((name) => name.length >= 2 && name.length <= 3), short.join("、"));
  assert.equal(new Set(short).size, names.size, short.join("、"));
  assert.equal(shortSetName("genshin", "绝缘之旗印"), "绝缘");
  assert.equal(shortSetName("genshin", "流浪大地的乐团"), "乐团");
  assert.equal(shortSetName("starrail", "罗浮仙舟"), "罗浮仙舟");
});

test("套装件数按已激活的效果计算", () => {
  assert.deepEqual([2, 3, 4, 5].map(activePieces), [2, 2, 4, 4]);
});

test("抽数的颜色按卡池的保底分级", () => {
  const levels = (limit, pities) => pities.map((pity) => luckLevel(pity, limit));
  const expected = ["lucky", "lucky", "normal", "normal", "unlucky", "unlucky"];
  assert.deepEqual(levels(90, [0, 45, 46, 72, 73, 90]), expected);
  assert.deepEqual(levels(80, [0, 40, 41, 63, 64, 80]), expected);
});
