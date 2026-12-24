// 角色详情面板。切换角色时保留滚动位置，便于逐个对比同一部分。

import { avatar, elementBadge, equipCard, gem, rankPill, setBadge } from "./components.js";
import { h, icon, notice } from "./dom.js";
import { GAMES, activePieces, isZero, panelStats } from "./games.js";
import { getCharacterDetail } from "./ipc.js";

/** `onStep(±1)` 切换到相邻的角色，`onClose` 在面板关闭后调用。 */
export function createInspector(game, { onStep, onClose }) {
  const content = h("div", { class: "inspector-content" });
  const element = h("aside", { class: "inspector", "aria-label": "角色详情", hidden: true }, content);
  /** 本次快照中已读取过的角色详情。 */
  const details = new Map();
  let openId = null;

  async function open(character) {
    const { id } = character;
    openId = id;
    if (!details.has(id)) {
      try {
        details.set(id, await getCharacterDetail(game, id));
      } catch (err) {
        if (openId === id) show(header(character), notice("读取角色详情失败", err.message));
        return;
      }
    }
    // 等待期间可能又切换了角色，或关闭了面板。
    if (openId !== id) return;
    const { detail: build, weapon_info } = details.get(id);
    show(
      header(character),
      weaponRow(game, weapon_info),
      talentRow(game, build),
      panelGrid(game, build.panel),
      equipSection(game, build, character.sets),
    );
  }

  function show(...sections) {
    content.replaceChildren(...sections);
    element.hidden = false;
  }

  function close() {
    if (openId === null) return;
    openId = null;
    element.hidden = true;
    onClose();
  }

  function header(character) {
    const action = (name, title, onclick) =>
      h("button", { class: "icon-button", title, "aria-label": title, onclick }, icon(name));
    return h(
      "header",
      {},
      avatar(game, character),
      h("h2", { class: "selectable" }, character.name),
      h(
        "p",
        {},
        elementBadge(game, character.element),
        rankPill(game, character.rank),
        h("span", {}, `Lv.${character.level}`),
        h("span", { class: "stars", "data-rarity": character.rarity }, "★".repeat(character.rarity)),
      ),
      h(
        "nav",
        {},
        action("previous", "上一个角色（方向键）", () => onStep(-1)),
        action("next", "下一个角色（方向键）", () => onStep(1)),
        action("close", "关闭（Esc）", close),
      ),
    );
  }

  return {
    element,
    open,
    close,
    get isOpen() {
      return openId !== null;
    },

    /** 本地数据更新后重新读取。`find` 按 ID 返回最新的角色概要。 */
    async refresh(find) {
      details.clear();
      if (openId === null) return;
      const character = find(openId);
      if (character) await open(character);
      else close();
    },
  };
}

function weaponRow(game, weapon) {
  const terms = GAMES[game];
  if (!weapon) return h("section", { class: "weapon-row muted" }, `未装备${terms.weapon}`);
  return h(
    "section",
    { class: "weapon-row" },
    gem(weapon.rarity),
    h("strong", { class: "selectable" }, weapon.name),
    h("span", {}, `Lv.${weapon.level}`),
    h("span", {}, `${terms.refinement} ${weapon.refinement}`),
  );
}

function talentRow(game, build) {
  const { talentField, rank } = GAMES[game];
  return h(
    "section",
    { class: "talents" },
    build[talentField].map(({ kind, level, bonus }) => {
      const boosted = bonus > 0;
      const breakdown = boosted && `投入 ${level} 级，${rank.name}加成 ${bonus} 级`;
      return h(
        "div",
        { "data-boosted": boosted, title: breakdown },
        h("span", {}, kind),
        h("b", {}, level + bonus),
        boosted && h("small", {}, `${level}+${bonus}`),
      );
    }),
  );
}

function panelGrid(game, panel) {
  return h(
    "dl",
    { class: "panel" },
    panelStats(game, panel).map((stat) =>
      h("div", { "data-zero": isZero(stat) }, h("dt", {}, stat.name), h("dd", {}, stat.value)),
    ),
  );
}

function equipSection(game, build, sets) {
  const { rings } = GAMES[game];
  const sections = rings.map(({ field, title, slots, setTileAfter }) => {
    const equips = build[field];
    const own = sets.filter((set) => equips.some((equip) => belongsTo(equip, set)));
    const cards = slots.map((pos) =>
      equipCard(
        game,
        pos,
        equips.find((equip) => equip.pos === pos),
      ),
    );
    if (setTileAfter) cards.splice(setTileAfter, 0, setTile(own, equips.length));
    return h(
      "div",
      { class: "ring", "data-ring": field },
      h("h3", {}, title, !setTileAfter && own.map(setBadge)),
      cards,
    );
  });
  const equipped = rings.some(({ field }) => build[field].length > 0);
  return h(
    "section",
    {},
    h("div", { class: "rings" }, sections),
    equipped && h("p", { class: "legend" }, "↑ 后的数字是强化次数，不含初始词条"),
  );
}

/** 星铁接口不返回套装，后端以部件名的前缀代表。 */
function belongsTo(equip, { name }) {
  return equip.set ? equip.set.name === name : equip.name.startsWith(name);
}

/** 填补五个部位留下的空格，列出已激活的套装效果。 */
function setTile(sets, equipped) {
  const loose = equipped - sets.reduce((sum, set) => sum + set.count, 0);
  return h(
    "article",
    { class: "set-tile" },
    sets.map(({ name, count }) =>
      h(
        "div",
        {},
        h("strong", {}, name),
        h("span", {}, "2件套"),
        activePieces(count) === 4 && h("span", {}, "4件套"),
      ),
    ),
    sets.length === 0 && equipped > 0 && h("p", {}, "没有套装效果"),
    sets.length > 0 && loose > 0 && h("p", {}, `散件 ${loose} 件`),
  );
}
