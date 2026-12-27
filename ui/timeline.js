// 变更记录，按同步的时间分组，由新到旧。

import { avatar, equipCard } from "./components.js";
import { formatTime, h, notice } from "./dom.js";
import { GAMES, parseStatValue } from "./games.js";
import { getEventCharacters, getEventDiff, getEvents } from "./ipc.js";

const PAGE_SIZE = 200;

/** 同一属性按 ID 匹配。只比较两边都有的读数，百分比差值使用百分点。 */
export function panelChanges(game, diff) {
  if (!diff) return [];
  const { before, after } = diff;
  const previous = new Map(before.panel.map((stat) => [stat.property_type, stat.value]));
  const changes = [];
  function compare(name, from, to, score = false) {
    const a = parseStatValue(from);
    const b = parseStatValue(to);
    if (a === null || b === null) return;
    const percent = (value) => /[%％]\s*$/.test(value);
    if (percent(from) !== percent(to)) return;
    const delta = Number((b - a).toFixed(6));
    if (!delta || !Number.isFinite(delta)) return;
    const format = (n) => score ? n.toFixed(1) : String(n);
    const change = (delta > 0 ? "+" : "") + format(delta) + (percent(to) ? "%" : "");
    changes.push({ name, from: score ? format(a) : from, to: score ? format(b) : to, change, up: delta > 0 });
  }
  for (const { property_type, name, value } of after.panel) {
    compare(name, previous.get(property_type), value);
  }
  compare(GAMES[game].equip + "双爆分", before.equip_crit_score, after.equip_crit_score, true);
  return changes;
}

/** `find` 按 ID 返回角色概要，`onSelect` 在点击角色时调用。 */
export function createTimeline(game, { find, onSelect }) {
  const terms = GAMES[game];
  const labels = {
    NEW_CHAR: "新角色",
    RANK_UP: terms.rank.name,
    LEVEL_UP: "等级",
    TALENT_UP: terms.talent,
    WEAPON_CHANGED: terms.weapon,
    EQUIP_CHANGED: terms.equip,
  };
  const pane = h("div", { class: "scroll timeline" });
  const select = h("select", {
    "aria-label": "按角色筛选",
    onchange() {
      limit = PAGE_SIZE;
      pane.scrollTop = 0;
      return load(false);
    },
  });
  const toolbar = h("div", { class: "toolbar", hidden: true },
    h("label", { class: "sort" }, "角色", select));
  let limit = PAGE_SIZE;
  let request = 0;

  async function load(refresh = true) {
    const token = ++request;
    let events;
    try {
      if (refresh) {
        const characters = await getEventCharacters(game);
        if (request !== token) return;
        const selected = select.value;
        select.replaceChildren(
          h("option", { value: "" }, "全部角色"),
          ...characters.map(({ id, name }) => h("option", { value: id }, name)),
        );
        select.value = characters.some(({ id }) => String(id) === selected) ? selected : "";
        toolbar.hidden = !characters.length;
      }
      events = await getEvents(game, limit, select.value ? Number(select.value) : null);
      if (request !== token) return;
    } catch (err) {
      if (request !== token) return;
      pane.replaceChildren(notice("读取变更记录失败", err.message));
      return;
    }
    if (events.length === 0) {
      const text = "首次同步会保存为对比的基线，之后每次同步发现的变化都会列在这里。";
      pane.replaceChildren(notice("还没有变更记录", text));
      return;
    }
    const groups = Map.groupBy(events, (event) => event.fetched_at);
    const more = () => {
      limit += PAGE_SIZE;
      return load(false);
    };
    pane.replaceChildren(
      ...[...groups].map(([time, group]) => syncGroup(time, group)),
      events.length === limit ? h("button", { class: "button", onclick: more }, "更早的记录") : "",
    );
  }

  function syncGroup(time, events) {
    // 同次同步的等级、装备等事件共享一次查询，刷新列表即释放。
    const diffs = new Map();
    function read(id) {
      if (!diffs.has(id)) {
        diffs.set(id, getEventDiff(game, id, time).then((diff) => panelChanges(game, diff)));
      }
      return diffs.get(id);
    }
    return h(
      "section",
      {},
      h("h2", {}, h("time", {}, formatTime(time)), h("span", {}, `${events.length} 项变更`)),
      h("ul", {}, events.map((event) => row(event, read))),
    );
  }

  function row({ event_type, character_id: id, character_name: name, summary, before, after }, read) {
    const character = find(id) ?? { id, name };
    return h(
      "li",
      {},
      h(
        "button",
        { title: `查看${name}`, "aria-label": `查看${name}`, onclick: () => onSelect(id) },
        avatar(game, character),
      ),
      h("span", { class: "event-type", "data-type": event_type }, labels[event_type]),
      h("p", { class: "selectable" }, summary),
      event_type !== "NEW_CHAR" && comparison(() => read(id), event_type === "EQUIP_CHANGED" && { before, after }),
    );
  }

  function comparison(read, equipment) {
    const details = h("details", {}, h("summary", {}, equipment ? "对比面板与词条" : "对比面板"));
    const panel = h("div", { class: "event-panel selectable", hidden: true });
    async function expand() {
      if (!details.open) return;
      details.removeEventListener("toggle", expand);
      details.append(panel);
      if (equipment) details.append(...equipChanges(equipment));
      const changes = await read().catch(() => []);
      if (!changes.length) {
        if (!equipment) details.remove();
        return;
      }
      panel.append(
        h("strong", {}, "面板数值变化"),
        ...changes.map(({ name, from, to, change, up }) =>
          h("span", {}, name + " ", h("span", {}, from), " → ", h("b", {}, to),
            h("b", { "data-direction": up ? "up" : "down" }, `(${change})`)),
        ),
      );
      panel.hidden = false;
    }
    details.addEventListener("toggle", expand);
    return details;
  }

  /** 装备变更前后的词条，展开时立即创建，不等待面板查询。 */
  function equipChanges({ before, after }) {
    const positions = [...new Set([...before, ...after].map(({ pos }) => pos))].sort();
    const at = (equips, pos) => equips.find((equip) => equip.pos === pos);
    return positions.map((pos) =>
      h(
        "div",
        { class: "comparison" },
        equipCard(game, pos, at(before, pos)),
        h("span", { "aria-label": "变更为" }, "→"),
        equipCard(game, pos, at(after, pos)),
      ),
    );
  }

  return { element: h("div", { class: "view" }, toolbar, pane), load };
}
