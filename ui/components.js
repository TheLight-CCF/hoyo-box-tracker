// 列表、详情与变更记录共用的小组件。

import { h } from "./dom.js";
import { GAMES, activePieces, substatTier, upgradeCount } from "./games.js";
import { getAvatar } from "./ipc.js";

/** 已读取的头像地址。没有缓存的头像不记录，同步补齐后再次展示时会重新读取。 */
const avatarUrls = new Map();

function avatarUrl(game, id) {
  const key = `${game}/${id}`;
  if (!avatarUrls.has(key)) {
    const url = getAvatar(game, id)
      .then((png) => png.byteLength > 0 && URL.createObjectURL(new Blob([png], { type: "image/png" })))
      .catch(() => null);
    avatarUrls.set(key, url);
    url.then((url) => url || avatarUrls.delete(key));
  }
  return avatarUrls.get(key);
}

/** 角色头像，底色表示稀有度。本地没有图片时显示名字的首字。 */
export function avatar(game, { id, name, rarity }, ...overlay) {
  const face = h("span", {}, [...name][0]);
  avatarUrl(game, id).then((url) => url && face.replaceWith(h("img", { src: url, alt: "" })));
  return h("div", { class: "avatar", "data-rarity": rarity, "aria-hidden": "true" }, face, overlay);
}

/** 元素 / 属性。`short` 只显示首字（如「量」），用于空间有限且需要对齐的列表。 */
export function elementBadge(game, element, { short = false } = {}) {
  const label = GAMES[game].elements[element] ?? element;
  const text = short ? [...label][0] : label;
  return h("span", { class: "element", "data-element": element, title: label }, text);
}

/** 命座 / 星魂，如「2命」。 */
export function rankPill(game, rank) {
  const { name, unit } = GAMES[game].rank;
  const state = { 0: "none", 6: "full" }[rank];
  return h("span", { class: "rank", "data-state": state, title: `${name} ${rank}` }, `${rank}${unit}`);
}

/** 稀有度标记，用于武器与装备。 */
export function gem(rarity) {
  return h("i", { class: "gem", "data-rarity": rarity, title: `${rarity} 星` });
}

/** 套装及其件数。`label` 可以指定简称，悬停时始终显示全名。 */
export function setBadge({ name, count, label = name }) {
  return h(
    "span",
    { class: "set-badge", title: `${name}，已装备 ${count} 件` },
    h("span", {}, label),
    h("b", {}, activePieces(count), h("small", {}, "件")),
  );
}

/** 一件圣遗物、遗器或位面饰品。`equip` 为空时表示该部位未装备。 */
export function equipCard(game, pos, equip) {
  const [slot, slotName] = GAMES[game].slots[pos - 1];
  const tag = h("span", { class: "slot", title: slotName }, slot);
  if (!equip) return h("article", { class: "equip empty" }, tag, "未装备");
  return h(
    "article",
    { class: "equip" },
    h(
      "header",
      { title: equip.name },
      tag,
      h("span", { class: "piece" }, equip.set?.name ?? equip.name),
      gem(equip.rarity),
      h("span", { class: "level" }, `+${equip.level}`),
    ),
    h(
      "p",
      { class: "main-stat" },
      h("span", {}, equip.main_stat.name),
      h("b", {}, equip.main_stat.value),
    ),
    h(
      "ul",
      {},
      equip.sub_stats.map((stat) => substat(game, stat)),
    ),
  );
}

function substat(game, stat) {
  if (stat.is_preview) {
    return h(
      "li",
      { class: "preview", title: "尚未生效，继续强化后解锁" },
      h("span", {}, stat.name, h("small", {}, "预览")),
      h("b", {}, stat.value),
    );
  }
  const upgrades = upgradeCount(game, stat);
  return h(
    "li",
    { "data-tier": substatTier(game, stat) },
    h("span", {}, stat.name),
    h("b", {}, stat.value),
    upgrades > 0 && h("i", { title: `强化过 ${upgrades} 次，不含初始词条` }, `↑${upgrades}`),
  );
}
