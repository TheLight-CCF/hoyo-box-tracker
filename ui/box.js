// 角色列表：搜索、筛选与选择。筛选只切换卡片的显隐，不重建列表。

import { renderBoxImage, localDate } from "./box-export.js";
import { avatar, elementBadge, gem, rankPill } from "./components.js";
import { h, icon, notice } from "./dom.js";
import { GAMES, activePieces } from "./games.js";
import { copyBoxImage, getAvatar, saveBoxImage } from "./ipc.js";
import { toast } from "./toast.js";

/** 按下与松开的距离超过该像素数时，视为拖选文字而不是点击。 */
const DRAG_THRESHOLD = 4;

/** 套装名称滚动的速度（像素 / 秒），以及单程的最短时间（秒）。 */
const MARQUEE_SPEED = 40;
const MARQUEE_MIN_SECONDS = 1.6;
/** 单程中实际移动的时间占比，其余是两端的停顿，与 views.css 的 marquee 动画一致。 */
const MARQUEE_MOVING = 0.7;

/** 可选的排序依据，均由高到低。后端给出的顺序依次按等级、星级、命座 / 星魂，相同时也以此为准。 */
const SORT_KEYS = {
  level: () => 0,
  rank: ({ rank }) => rank,
  rarity: ({ rarity }) => rarity,
};

/** `onSelect` 在选中角色时调用，参数为角色概要。 */
export function createBox(game, { onSelect }) {
  const { weapon, elements, rank } = GAMES[game];
  const chosen = { element: new Set(), rarity: new Set() };
  /** 角色 ID → `{ character, card, position }`，按当前的排序排列，`position` 是后端给出的位置。 */
  const entries = new Map();
  let selectedId = null;

  // —— 筛选 ——

  const search = h("input", {
    type: "text",
    placeholder: `搜索角色、${weapon}、套装`,
    "aria-label": "搜索",
    spellcheck: "false",
    // 输入法组字期间是拼音，等选定汉字后再筛选。
    oninput: (event) => event.isComposing || filterChanged(),
    oncompositionend: () => filterChanged(),
    onkeydown(event) {
      const [first] = visible();
      if (event.isComposing || !first || !["Enter", "ArrowDown"].includes(event.key)) return;
      event.preventDefault();
      focus(first, event.key === "Enter");
    },
  });
  const elementChips = Object.entries(elements).map(([value, label]) =>
    chip("element", value, label),
  );
  const rarityChips = [5, 4].map((value) => chip("rarity", value, `${value}★`));
  const sort = h(
    "select",
    { "aria-label": "排序", onchange: () => sortChanged() },
    h("option", { value: "level" }, "等级"),
    h("option", { value: "rank" }, rank.name),
    h("option", { value: "rarity" }, "星级"),
  );
  const count = h("output", { class: "count" });
  const reset = h("button", { class: "link", onclick: () => clearFilters() }, "清除筛选");
  let exporting = false;
  const copy = h(
    "button",
    { class: "button", disabled: true, onclick: () => exportImage(true) },
    icon("copy"),
    "复制图片",
  );
  const save = h(
    "button",
    { class: "button", disabled: true, onclick: () => exportImage(false) },
    icon("download"),
    "导出图片",
  );

  function updateExportButtons(length) {
    copy.disabled = save.disabled = exporting || length === 0;
  }

  async function exportImage(toClipboard) {
    const characters = visible().map(({ character }) => character);
    if (exporting || !characters.length) return;
    exporting = true;
    updateExportButtons(characters.length);
    const button = toClipboard ? copy : save;
    button.dataset.busy = true;
    try {
      const date = localDate(new Date());
      const png = await renderBoxImage(game, characters, date, getAvatar);
      if (toClipboard) {
        await copyBoxImage(png);
        toast("角色池图片已复制到剪贴板");
      } else {
        const name = "hoyo-box-" + game + "-" + date.replaceAll("-", "") + ".png";
        const saved = await saveBoxImage(game, name, png);
        if (saved !== null) toast("已保存 " + saved);
      }
    } catch (err) {
      toast(err.message || "图片导出失败，请减少导出角色数量后重试", { error: true });
    } finally {
      exporting = false;
      button.dataset.busy = false;
      updateExportButtons(visible().length);
    }
  }

  const toolbar = h(
    "div",
    { class: "toolbar" },
    h("label", { class: "search" }, icon("search"), search, h("kbd", {}, "Ctrl K")),
    h("div", { class: "chips", role: "group", "aria-label": "元素" }, elementChips),
    h("div", { class: "chips", role: "group", "aria-label": "稀有度" }, rarityChips),
    h("label", { class: "sort", title: "排序方式，均由高到低" }, icon("sort"), sort),
    reset,
    count,
    h("div", { class: "box-export-actions" }, copy, save),
  );

  function chip(field, value, label) {
    return h(
      "button",
      {
        class: "chip",
        [`data-${field}`]: value,
        "aria-pressed": "false",
        onclick({ currentTarget }) {
          const pressed = !chosen[field].delete(value);
          if (pressed) chosen[field].add(value);
          currentTarget.ariaPressed = String(pressed);
          filterChanged();
        },
      },
      label,
    );
  }

  function matches({ name, element, rarity, weapon_info, sets }) {
    const query = search.value.trim().toLowerCase();
    return (
      (!chosen.element.size || chosen.element.has(element)) &&
      (!chosen.rarity.size || chosen.rarity.has(rarity)) &&
      [name, weapon_info?.name, ...sets.map((set) => set.name)].some((text) =>
        text?.toLowerCase().includes(query),
      )
    );
  }

  function applyFilters() {
    for (const { character, card } of entries.values()) card.hidden = !matches(character);
    const shown = visible();
    updateExportButtons(shown.length);
    const filtered = Boolean(search.value || chosen.element.size || chosen.rarity.size);
    count.value = filtered ? `${shown.length} / ${entries.size}` : `${entries.size} 名角色`;
    reset.hidden = !filtered;
    empty.hidden = shown.length > 0;
    if (!shown.some(({ card }) => card.tabIndex === 0)) setTabStop(shown[0]);
  }

  function filterChanged() {
    applyFilters();
    pane.scrollTop = 0;
    reveal();
  }

  function clearFilters() {
    search.value = "";
    Object.values(chosen).forEach((values) => values.clear());
    for (const button of [...elementChips, ...rarityChips]) button.ariaPressed = "false";
    filterChanged();
  }

  // —— 排序 ——

  /** 按选定的依据重新排列卡片，不重建它们。 */
  function applySort() {
    const key = SORT_KEYS[sort.value];
    const sorted = [...entries].sort(
      ([, a], [, b]) => key(b.character) - key(a.character) || a.position - b.position,
    );
    entries.clear();
    for (const [id, entry] of sorted) entries.set(id, entry);
    grid.replaceChildren(...sorted.map(([, { card }]) => card));
  }

  function sortChanged() {
    applySort();
    if (selectedId !== null && anchor?.id === selectedId) {
      // 正在查看的角色留在原处，其余角色围绕它重新排列。
      restoreAnchor();
      return;
    }
    if (selectedId === null) setTabStop(visible()[0]);
    pane.scrollTop = 0;
    reveal();
  }

  // —— 列表 ——

  const grid = h("div", { class: "grid", role: "listbox", "aria-label": "角色" });
  const empty = notice(
    "没有符合条件的角色",
    null,
    h("button", { class: "button", onclick: () => clearFilters() }, "清除筛选"),
  );
  const pane = h("div", { class: "scroll" }, grid, empty);
  const element = h("div", { class: "view" }, toolbar, pane);

  const visible = () => [...entries.values()].filter(({ card }) => !card.hidden);

  let pressedAt = null;
  grid.addEventListener("pointerdown", (event) => (pressedAt = event));
  grid.addEventListener("click", (event) => {
    const card = event.target.closest(".card");
    const moved =
      pressedAt && Math.hypot(event.x - pressedAt.x, event.y - pressedAt.y) > DRAG_THRESHOLD;
    pressedAt = null; // 辅助工具触发的点击没有按下的过程，不能与上一次的位置比较
    if (card && !moved) select(Number(card.dataset.id));
  });

  grid.addEventListener("keydown", (event) => {
    const card = event.target.closest(".card");
    if (!card || event.ctrlKey || event.altKey) return;
    const columns = () => getComputedStyle(grid).gridTemplateColumns.split(" ").length;
    const move = {
      ArrowLeft: () => -1,
      ArrowRight: () => 1,
      ArrowUp: () => -columns(),
      ArrowDown: columns,
    }[event.key];
    if (move) {
      const shown = visible();
      const index = shown.findIndex((entry) => entry.card === card) + move();
      if (index >= 0) focus(shown[Math.min(index, shown.length - 1)]);
    } else if (event.key === "Enter" || event.key === " ") {
      select(Number(card.dataset.id));
    } else {
      return;
    }
    event.preventDefault();
  });

  /** 把焦点移到某个角色。详情面板已打开时同时切换到该角色，便于用方向键逐个查看。 */
  function focus({ character, card }, open = false) {
    setTabStop({ card });
    card.focus({ preventScroll: true });
    card.scrollIntoView({ block: "nearest" });
    if (open || selectedId !== null) select(character.id);
  }

  /** 整个列表只占一个 Tab 停靠点，其余卡片用方向键到达。 */
  function setTabStop(entry) {
    for (const { card } of entries.values()) card.tabIndex = card === entry?.card ? 0 : -1;
  }

  function select(id) {
    const entry = entries.get(id);
    if (!entry) return;
    selectedId = id;
    markSelected();
    setTabStop(entry);
    reveal();
    onSelect(entry.character);
  }

  function markSelected() {
    for (const [id, { card }] of entries) card.ariaSelected = String(id === selectedId);
  }

  // —— 滚动位置 ——
  //
  // 开合详情面板与缩放窗口都会改变列数，同步则可能改变排序，都会使卡片移位。以选中的角色
  // （不在视野内时以首个可见的角色）为锚点，让它的卡片停留在原来的高度。

  /** `{ id, top }`：锚点角色，及其卡片到列表顶部的距离。 */
  let anchor = null;
  /** 记录锚点时的宽度。宽度已变而锚点尚未恢复时，不能用移位后的卡片覆盖它。 */
  let anchorWidth = 0;
  /** 列表隐藏期间从变更记录中选中了角色，等回到列表时再滚动到它。 */
  let revealLater = false;

  /** 滚动到选中的角色；已在视野内时不滚动。 */
  function reveal() {
    revealLater = pane.clientWidth === 0;
    if (revealLater) return;
    entries.get(selectedId)?.card.scrollIntoView({ block: "nearest" });
    rememberAnchor();
  }

  function rememberAnchor() {
    const { scrollTop, clientHeight, clientWidth } = pane;
    const inView = ({ card }) =>
      !card.hidden &&
      card.offsetTop + card.offsetHeight > scrollTop &&
      card.offsetTop < scrollTop + clientHeight;
    const entry = [entries.get(selectedId), ...entries.values()].find((it) => it && inView(it));
    anchor = entry && { id: entry.character.id, top: entry.card.offsetTop - scrollTop };
    anchorWidth = clientWidth;
  }

  function restoreAnchor() {
    if (pane.clientWidth === 0) return; // 正在显示别的视图，等回到列表时再恢复
    const card = entries.get(anchor?.id)?.card;
    if (card && !card.hidden) pane.scrollTop = card.offsetTop - anchor.top;
    if (revealLater) reveal();
    else rememberAnchor();
  }

  pane.addEventListener("scroll", () => pane.clientWidth === anchorWidth && rememberAnchor());
  new ResizeObserver(restoreAnchor).observe(pane);

  return {
    element,

    render(characters) {
      entries.clear();
      for (const [position, character] of characters.entries()) {
        entries.set(character.id, { character, card: createCard(game, character), position });
      }
      applySort();
      pane.replaceChildren(grid, empty);
      toolbar.hidden = false;
      if (!entries.has(selectedId)) selectedId = null;
      markSelected();
      applyFilters();
      restoreAnchor();
    },

    /** 没有数据可展示时，以提示代替整个列表。 */
    showNotice(content) {
      entries.clear();
      selectedId = null;
      updateExportButtons(0);
      toolbar.hidden = true;
      pane.replaceChildren(content);
    },

    character: (id) => entries.get(id)?.character,
    select,

    deselect() {
      const card = entries.get(selectedId)?.card;
      selectedId = null;
      markSelected();
      // 焦点留在列表中，可以继续用方向键浏览。
      if (document.activeElement !== search) card?.focus({ preventScroll: true });
    },

    /** 选中前一个或后一个可见的角色。 */
    step(delta) {
      const shown = visible();
      const index = shown.findIndex(({ character }) => character.id === selectedId);
      const target = shown[index < 0 ? 0 : index + delta];
      if (target) select(target.character.id);
    },

    focusSearch() {
      search.focus();
      search.select();
    },

    clearSearch() {
      if (document.activeElement !== search) return;
      if (!search.value) return search.blur();
      search.value = "";
      filterChanged();
    },
  };
}

function createCard(game, character) {
  const { id, name, element, rank, level, weapon_info: weapon, panel } = character;
  const terms = GAMES[game];
  const pieces = character.equip_count;
  const refinement = weapon && `${terms.refinement[0]}${weapon.refinement}`;
  return h(
    "div",
    { class: "card", role: "option", "data-id": id, "data-bare": pieces === 0 },
    avatar(game, character, h("span", { class: "level" }, `Lv.${level}`)),
    h(
      "div",
      { class: "title" },
      h("strong", { class: "selectable", title: name }, name),
      elementBadge(game, element, { short: true }),
      rankPill(game, rank),
    ),
    h(
      "div",
      { class: "weapon" },
      weapon
        ? [gem(weapon.rarity), h("span", {}, weapon.name), h("small", {}, refinement)]
        : h("span", { class: "muted" }, `未装备${terms.weapon}`),
    ),
    talentLine(terms, character.talents),
    h(
      "dl",
      { class: "quick-stats" },
      terms.quickStats.map(([type, label]) => {
        const stat = panel.find((entry) => entry.property_type === type);
        return h("div", {}, h("dt", {}, label), h("dd", {}, stat?.value.replace("%", "") ?? "–"));
      }),
      setLine(terms, character),
    ),
  );
}

/** 天赋 / 行迹的实际等级，如「天赋 1/9/12」，含命座 / 星魂加成的以天蓝色显示。 */
function talentLine({ talent }, talents) {
  const breakdown = talents.map(
    ({ kind, level, bonus }) => `${kind} ${level}${bonus > 0 ? `+${bonus}` : ""}`,
  );
  const levels = talents.map(({ level, bonus }, index) => [
    index > 0 && h("i", {}, "/"),
    h("b", { "data-boosted": bonus > 0 }, level + bonus),
  ]);
  return h(
    "div",
    { class: "card-talents", title: breakdown.join(" · ") || null },
    h("span", { class: "muted" }, talent),
    talents.length > 0 ? levels : "–",
  );
}

/** 已激活的套装，占据最后一行余下的两列。放不下时以省略号结尾，悬停时左右滚动。 */
function setLine({ equip }, { sets, equip_count: pieces }) {
  const active = sets.map(({ name, count }) => [name, `${activePieces(count)}件`]);
  const idle = pieces > 0 ? `散件 ${pieces} 件` : `未装备${equip}`;
  const track = h(
    "dd",
    { class: active.length === 0 && "muted" },
    active.length > 0
      ? active.map(([name, count], index) => [index > 0 && " + ", `${name} `, h("b", {}, count)])
      : idle,
  );
  return h(
    "div",
    {
      class: "card-sets",
      title: active.map((set) => set.join(" ")).join(" + ") || idle,
      onpointerenter: ({ currentTarget }) => startMarquee(currentTarget, track),
      onpointerleave: ({ currentTarget }) => delete currentTarget.dataset.scrolling,
    },
    track,
  );
}

/** 只有内容确实放不下时才滚动。 */
function startMarquee(container, track) {
  const overflow = track.scrollWidth - container.clientWidth;
  if (overflow <= 1) return;
  const seconds = Math.max(overflow / MARQUEE_SPEED / MARQUEE_MOVING, MARQUEE_MIN_SECONDS);
  // 安全策略不允许在 HTML 中写 style 属性，只能通过脚本设置。
  container.style.setProperty("--marquee-shift", `${-overflow}px`);
  container.style.setProperty("--marquee-duration", `${seconds.toFixed(2)}s`);
  container.dataset.scrolling = true;
}
