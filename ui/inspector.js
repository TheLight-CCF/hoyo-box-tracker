// 角色详情面板。切换角色时保留滚动位置，便于逐个对比同一部分。

import { characterFilename, renderCharacterImage } from "./character-export.js";
import { avatar, elementBadge, equipCard, gem, rankPill, setBadge } from "./components.js";
import { h, icon, notice } from "./dom.js";
import {
  GAMES, activePieces, critScore, isZero, loadEffectiveStats, panelStats,
  saveEffectiveStats, totalEffectiveCount,
} from "./games.js";
import { localDate } from "./image-export.js";
import { copyBoxImage, getAvatar, getCharacterDetail, getItemIcon, saveBoxImage } from "./ipc.js";
import { toast } from "./toast.js";

/** `onStep(±1)` 切换到相邻的角色，`onClose` 在面板关闭后调用。 */
export function createInspector(game, { onStep, onClose }) {
  const content = h("div", { class: "inspector-content" });
  const element = h("aside", { class: "inspector", "aria-label": "角色详情", hidden: true }, content);
  /** 本次快照中已读取过的角色详情。 */
  const details = new Map();
  let openId = null;
  let current = null;
  let exporting = false;
  const copy = h("button", { class: "button", onclick: () => exportPanel(true) }, icon("copy"), "复制面板图");
  const save = h("button", { class: "button", onclick: () => exportPanel(false) }, icon("download"), "导出面板图");
  const actions = h("div", { class: "panel-export-actions" }, copy, save);

  function updateButtons() {
    copy.disabled = save.disabled = exporting || !current;
  }

  async function exportPanel(toClipboard) {
    if (!current || exporting) return;
    const { character, selected } = current;
    exporting = true;
    updateButtons();
    const button = toClipboard ? copy : save;
    button.dataset.busy = true;
    try {
      const date = localDate(new Date());
      const png = await renderCharacterImage(game, character, selected, date, getAvatar, getItemIcon);
      if (toClipboard) {
        await copyBoxImage(png);
        toast(`${character.name}的面板图已复制到剪贴板`);
      } else {
        const name = characterFilename(game, character.id, date);
        const saved = await saveBoxImage(game, name, png);
        toast(saved === null ? "已取消导出面板图" : "已保存 " + saved);
      }
    } catch (err) {
      toast(err.message || "面板图导出失败", { error: true });
    } finally {
      exporting = false;
      button.dataset.busy = false;
      updateButtons();
    }
  }

  async function open(character) {
    const { id } = character;
    openId = id;
    current = null;
    updateButtons();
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
    // 标签切换时替换数组，导出中的任务继续使用点击时的角色和词条选择。
    current = {
      character: { ...character, detail: build, weapon_info },
      selected: loadEffectiveStats(game, id),
    };
    updateButtons();
    show(
      header(character),
      weaponRow(game, weapon_info),
      talentRow(game, build),
      panelGrid(game, build.panel),
      equipSection(game, current),
    );
  }

  function show(...sections) {
    content.replaceChildren(...sections);
    element.hidden = false;
  }

  function close() {
    if (openId === null) return;
    openId = null;
    current = null;
    updateButtons();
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
      actions,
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

function equipSection(game, view) {
  const { detail: build, id, sets } = view.character;
  const { effectiveOptions, defaultEffective, equip, weapon } = GAMES[game];
  const total = h("output", { "aria-label": "总有效词条数" });
  const grid = h("div", { class: "rings" });
  const warning = h("small", { class: "muted", hidden: true }, "本地存储不可用，本次选择仅在当前详情生效。");
  const chips = effectiveOptions.map(([type, label]) =>
    h("button", {
      class: "chip",
      onclick: () => change(view.selected.includes(type)
        ? view.selected.filter((item) => item !== type) : [...view.selected, type]),
    }, label),
  );

  function change(next) {
    view.selected = next;
    warning.hidden = saveEffectiveStats(game, id, next);
    render();
  }

  function render() {
    const { selected } = view;
    total.value = String(totalEffectiveCount(game, build, selected));
    chips.forEach((chip, index) => {
      chip.ariaPressed = String(selected.includes(effectiveOptions[index][0]));
    });
    grid.replaceChildren(...equipRings(game, build, sets, selected));
  }

  render();
  return h("section", {},
    h("div", { class: "build-summary" },
      h("div", { class: "build-totals" },
        h(
          "span",
          { title: `暴击率 × 2 + 暴击伤害，仅统计装备主词条与已激活副词条，不含角色与${weapon}` },
          `${equip}双爆分 `,
          h("b", {}, critScore(game, build).toFixed(1)),
        ),
        h("span", { title: "每条已生效的选中副词条计 1 次，每次强化再计 1 次" }, "总有效词条数 ", total),
        h("button", { class: "link", onclick: () => change([...defaultEffective]) }, "恢复默认"),
      ),
      h("div", { class: "chips", role: "group", "aria-label": "有效副词条" }, chips),
      warning,
    ),
    grid,
    GAMES[game].rings.some(({ field }) => build[field].length) &&
      h("p", { class: "legend" }, "有效词条数包含初始词条与强化次数，↑ 表示强化次数"),
  );
}

function equipRings(game, build, sets, selected) {
  const { rings } = GAMES[game];
  return rings.map(({ field, title, slots, setTileAfter }) => {
    const equips = build[field];
    const own = sets.filter((set) => equips.some((equip) => belongsTo(equip, set)));
    const cards = slots.map((pos) =>
      equipCard(
        game,
        pos,
        equips.find((equip) => equip.pos === pos),
        selected,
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
