// 变更记录，按同步的时间分组，由新到旧。

import { avatar, equipCard } from "./components.js";
import { formatTime, h, notice } from "./dom.js";
import { GAMES } from "./games.js";
import { getEvents } from "./ipc.js";

const PAGE_SIZE = 200;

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
  let limit = PAGE_SIZE;

  async function load() {
    let events;
    try {
      events = await getEvents(game, limit);
    } catch (err) {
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
      load();
    };
    pane.replaceChildren(
      ...[...groups].map(([time, group]) => syncGroup(time, group)),
      events.length === limit ? h("button", { class: "button", onclick: more }, "更早的记录") : "",
    );
  }

  function syncGroup(time, events) {
    return h(
      "section",
      {},
      h("h2", {}, h("time", {}, formatTime(time)), h("span", {}, `${events.length} 项变更`)),
      h("ul", {}, events.map(row)),
    );
  }

  function row({ event_type, character_id: id, character_name: name, summary, before, after }) {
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
      event_type === "EQUIP_CHANGED" && comparison(before, after),
    );
  }

  /** 装备变更前后的词条，展开时才创建。 */
  function comparison(before, after) {
    const positions = [...new Set([...before, ...after].map(({ pos }) => pos))].sort();
    const at = (equips, pos) => equips.find((equip) => equip.pos === pos);
    const details = h("details", {}, h("summary", {}, "对比词条"));
    const expand = () =>
      details.append(
        ...positions.map((pos) =>
          h(
            "div",
            { class: "comparison" },
            equipCard(game, pos, at(before, pos)),
            h("span", { "aria-label": "变更为" }, "→"),
            equipCard(game, pos, at(after, pos)),
          ),
        ),
      );
    details.addEventListener("toggle", expand, { once: true });
    return details;
  }

  return { element: h("div", { class: "view" }, pane), load };
}
