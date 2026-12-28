// 列表、详情与变更记录共用的小组件。

import { h } from "./dom.js";
import { GAMES, activePieces, effectiveCount, isEffective, substatTier, upgradeCount } from "./games.js";
import { getAvatar, getCheckinAwardIcon, getItemIcon } from "./ipc.js";

const READERS = { avatar: getAvatar, item: getItemIcon, award: getCheckinAwardIcon };
/** 已读取的图片地址。没有缓存的图片不记录，同步补齐后再次展示时会重新读取。 */
const imageUrls = new Map();

function imageUrl(kind, game, id) {
  const key = `${kind}/${game}/${id}`;
  if (!imageUrls.has(key)) {
    const url = READERS[kind](game, id)
      .then((png) => png.byteLength > 0 && URL.createObjectURL(new Blob([png], { type: "image/png" })))
      .catch(() => null);
    imageUrls.set(key, url);
    url.then((url) => url || imageUrls.delete(key));
  }
  return imageUrls.get(key);
}

/** 方形的图片，底色表示稀有度。本地没有图片时显示名字的首字。 */
function picture(kind, game, { id, name, rarity }, overlay) {
  const className = kind === "item" ? "avatar item" : "avatar";
  const face = h("span", {}, [...name][0]);
  imageUrl(kind, game, id).then((url) => url && face.replaceWith(h("img", { src: url, alt: "" })));
  return h("div", { class: className, "data-rarity": rarity, "aria-hidden": "true" }, face, overlay);
}

/** 角色头像。 */
export function avatar(game, character, ...overlay) {
  return picture("avatar", game, character, overlay);
}

/** 武器 / 光锥的图标。 */
export function itemIcon(game, item) {
  return picture("item", game, item);
}

/** 奖励地址只用作本地图标缓存的键，图片来源始终为 IPC 返回的 PNG。 */
export function awardIcon(game, award) {
  return picture("award", game, { id: award.icon, name: award.name });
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

/** 套装及其件数。 */
export function setBadge({ name, count }) {
  return h(
    "span",
    { class: "set-badge", title: `${name}，已装备 ${count} 件` },
    h("span", {}, name),
    h("b", {}, activePieces(count), h("small", {}, "件")),
  );
}

/** 一件圣遗物、遗器或位面饰品。`equip` 为空时表示该部位未装备。 */
export function equipCard(game, pos, equip, selected) {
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
      selected && h("span", { class: "effective-count" }, `${effectiveCount(game, equip, selected)} 词条`),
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
      equip.sub_stats.map((stat) => substat(game, stat, selected)),
    ),
  );
}

function substat(game, stat, selected) {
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
    selected
      ? { "data-effective": String(isEffective(stat, selected)) }
      : { "data-tier": substatTier(game, stat) },
    h("span", {}, stat.name),
    h("b", {}, stat.value),
    upgrades > 0 && h("i", { title: `强化过 ${upgrades} 次，不含初始词条` }, `↑${upgrades}`),
  );
}
