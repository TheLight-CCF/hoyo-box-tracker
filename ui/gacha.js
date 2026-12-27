// 抽卡历史：各卡池的保底进度、统计，以及每个五星用了多少抽。
//
// 平时只读取本地数据，点击「同步抽卡」「读游戏缓存」或「补全历史」才会联网。三者共用冷却，与命令栏
// 的角色同步各自独立。

import { avatar, itemIcon } from "./components.js";
import { formatTime, h, icon, notice } from "./dom.js";
import { GAMES, luckLevel } from "./games.js";
import { gachaFilename, renderGachaImage } from "./gacha-export.js";
import { localDate } from "./image-export.js";
import { copyBoxImage, getAvatar, getGachaSummary, getItemIcon, saveBoxImage, syncGacha } from "./ipc.js";
import { toast } from "./toast.js";

/** 与游戏缓存有关的错误。未登录时，扫码登录是另一条可行的途径。 */
const CACHE_ERRORS = ["GAME_CACHE_NOT_FOUND", "GACHA_URL_NOT_FOUND", "AUTHKEY_EXPIRED"];

/** `session` 提供登录状态与登录操作，见 main.js。 */
export function createGacha(game, session) {
  let overview = null;
  /** 正在查看的卡池，同步或切换视图后保持不变。 */
  let poolKey = null;
  let syncing = false;
  let cooldownEnd = 0;
  let cooldownTimer;

  const tabs = h("div", { class: "tabs", role: "group", "aria-label": "卡池" });
  const syncedAt = h("span", { class: "muted" });
  const syncButton = h(
    "button",
    { class: "button sync", onclick: () => sync("auto") },
    icon("sync"),
    h("span"),
  );
  const cacheButton = h(
    "button",
    {
      class: "button",
      title: "直接读取本机游戏内打开「历史记录」后的本地缓存",
      onclick: () => sync("cache"),
    },
    "读游戏缓存",
  );
  const backfillButton = h(
    "button",
    {
      class: "link",
      title: "跳过增量截止点，重新拉取官方保留的全部记录以补全更早的历史",
      onclick: () => sync("auto", true),
    },
    "补全历史",
  );
  let exporting = false;
  const copy = h("button", { class: "button", disabled: true, onclick: () => exportImage(true) },
    icon("copy"), "复制图片");
  const save = h("button", { class: "button", disabled: true, onclick: () => exportImage(false) },
    icon("download"), "导出图片");
  const toolbar = h(
    "div",
    { class: "toolbar gacha-toolbar" },
    tabs,
    h(
      "div",
      { class: "actions" },
      h("div", {}, syncedAt, backfillButton),
      h("div", { class: "box-export-actions" }, copy, save),
      h("div", {}, syncButton, cacheButton),
    ),
  );
  const pane = h("div", { class: "scroll gacha" });

  function selectedPool() {
    return overview?.pools.find((pool) => pool.pool_key === poolKey) ?? overview?.pools[0];
  }

  function updateExportButtons() {
    copy.disabled = save.disabled = exporting || !selectedPool()?.total_pulls;
  }

  async function exportImage(toClipboard) {
    // 固定点击时的卡池，切换标签或刷新不会改变正在绘制的内容和文件名。
    const pool = selectedPool();
    if (exporting || !pool?.total_pulls) return;
    exporting = true;
    updateExportButtons();
    const button = toClipboard ? copy : save;
    button.dataset.busy = true;
    try {
      const date = localDate(new Date());
      const png = await renderGachaImage(game, pool, date, getAvatar, getItemIcon);
      if (toClipboard) {
        await copyBoxImage(png);
        toast("抽卡历史图片已复制到剪贴板");
      } else {
        const saved = await saveBoxImage(game, gachaFilename(game, pool.pool_key, date), png);
        if (saved !== null) toast("已保存 " + saved);
      }
    } catch (err) {
      toast(err.message || "抽卡历史图片导出失败", { error: true });
    } finally {
      exporting = false;
      button.dataset.busy = false;
      updateExportButtons();
    }
  }

  // —— 同步 ——

  /** 冷却期间每秒刷新一次倒计时，只在本地计时，不会查询后端。 */
  function renderSyncButtons() {
    clearTimeout(cooldownTimer);
    const remaining = cooldownEnd - performance.now();
    const seconds = Math.ceil(remaining / 1000);
    let label = "同步抽卡";
    if (syncing) label = "同步中";
    else if (seconds > 0) label = `冷却 ${seconds} 秒`;
    syncButton.querySelector("span").textContent = label;
    syncButton.dataset.busy = syncing;
    for (const button of [syncButton, cacheButton, backfillButton]) {
      button.disabled = syncing || seconds > 0;
    }
    if (seconds > 0) cooldownTimer = setTimeout(renderSyncButtons, remaining % 1000 || 1000);
  }

  /** 只由用户点击触发。`mode` 与 `full` 见 ipc.js 的 syncGacha。 */
  async function sync(mode, full = false) {
    if (syncing) return;
    syncing = true;
    session.syncChanged();
    renderSyncButtons();
    const { name } = GAMES[game];
    try {
      const report = await syncGacha(game, mode, full);
      toast(`${name}抽卡记录${describeReport(report)}`);
    } catch (err) {
      const canLogIn =
        session.canFixByLogin(err.code) ||
        (mode === "auto" && session.isLoggedOut() && CACHE_ERRORS.includes(err.code));
      const action = canLogIn && { label: "扫码登录", run: session.logIn };
      toast(`${name}抽卡记录同步失败：${err.message}`, { error: true, action });
    }
    syncing = false;
    session.syncChanged();
    await load();
  }

  // —— 展示 ——

  async function load() {
    try {
      overview = await getGachaSummary(game);
    } catch (err) {
      overview = null;
      updateExportButtons();
      toolbar.hidden = true;
      pane.replaceChildren(notice("读取抽卡记录失败", err.message));
      return;
    }
    cooldownEnd = performance.now() + overview.cooldown_secs * 1000;
    toolbar.hidden = false;
    render();
  }

  function render() {
    const { pools, uid, last_synced_at: millis } = overview;
    const hasRecords = pools.some((pool) => pool.total_pulls > 0);
    syncedAt.textContent = millis ? `${formatTime(millis)} 同步` : "从未同步";
    // 未登录时，抽卡记录与角色列表可能属于不同的账号。
    syncedAt.title = uid ? `UID ${uid}` : "";
    renderSyncButtons();
    updateExportButtons();
    tabs.hidden = backfillButton.hidden = !hasRecords;
    if (!hasRecords) {
      pane.replaceChildren(emptyNotice(millis !== null));
      return;
    }
    const pool = selectedPool();
    tabs.replaceChildren(...pools.map((it) => tab(it, it === pool)));
    pane.replaceChildren(stats(pool), pullList(game, pool));
  }

  function tab({ pool_key: key, name }, selected) {
    const onclick = () => {
      poolKey = key;
      render();
      pane.scrollTop = 0;
      // 标签已重新创建，把焦点还给用户刚才操作的那一个。
      tabs.querySelector('[aria-pressed="true"]').focus();
    };
    return h("button", { "aria-pressed": String(selected), onclick }, name);
  }

  function emptyNotice(synced) {
    if (synced) {
      return notice("没有查询到抽卡记录", "游戏只提供近期的记录，抽卡之后也可能要过一段时间才能查到。");
    }
    const { wish } = GAMES[game];
    return notice(
      "还没有抽卡记录",
      `直接点击「同步抽卡」；或者先在本机的游戏内打开「${wish} → 历史记录」，再点击「读游戏缓存」，无需登录。首次同步需要等待一会儿。`,
      h("button", { class: "button primary", onclick: () => syncButton.click() }, "同步抽卡"),
    );
  }

  return { element: h("div", { class: "view" }, toolbar, pane), load, get syncing() { return syncing; } };
}

/** 米游社只提供五星，因此新增的以五星计、总数以抽数计；其他来源是逐条的记录，都以条计。 */
function describeReport({ source, added, total }) {
  if (source === "miyoushe") {
    const result = added > 0 ? `新增 ${added} 个五星` : "没有新的五星";
    return `已从米游社同步，${result}，共 ${total} 抽`;
  }
  const done = source === "cache" ? "已从游戏缓存同步" : "已同步";
  const result = added > 0 ? `新增 ${added} 条` : "没有新的记录";
  return `${done}，${result}，共 ${total} 条`;
}

function stats(pool) {
  const { avg_pulls: average, win_rate: winRate } = pool;
  const metric = (name, value, unit) =>
    h("div", {}, h("dt", {}, name), h("dd", {}, value, unit && h("small", {}, unit)));
  return h(
    "dl",
    { class: "gacha-stats" },
    metric("总抽数", pool.total_pulls),
    metric("已垫抽数", pool.current_pity, ` / ${pool.pity_limit}`),
    metric("五星数", pool.five_star_count),
    metric("平均出金", average?.toFixed(1) ?? "–", average !== null && " 抽"),
    pool.is_up_pool && metric("不歪率", winRate?.toFixed(1) ?? "–", winRate !== null && "%"),
  );
}

function pullList(game, pool) {
  const { pity_limit: limit, current_pity: pity } = pool;
  return h(
    "ol",
    { class: "pulls" },
    h(
      "li",
      { title: `再抽 ${limit - pity} 次以内必出五星` },
      tile("?"),
      pityBar(pity, limit, `已垫 ${pity} 抽`),
    ),
    pool.five_stars.map((pull) =>
      h(
        "li",
        { title: describePull(pull, pool) },
        pullImage(game, pull),
        pityBar(pull.pity, limit, `${pull.pity}抽`, pull.name),
        pull.is_off_banner && h("strong", { class: "stamp" }, "歪"),
      ),
    ),
  );
}

/** 角色头像，或武器 / 光锥的图标。都没有时以首字代替。 */
function pullImage(game, { name, character_id: characterId, weapon_id: weaponId }) {
  if (characterId !== null) return avatar(game, { id: characterId, name, rarity: 5 });
  if (weaponId !== null) return itemIcon(game, { id: weaponId, name, rarity: 5 });
  return tile([...name][0], 5);
}

/** 只有文字的方格。 */
function tile(text, rarity) {
  return h("div", { class: "avatar", "data-rarity": rarity, "aria-hidden": "true" }, text);
}

/** 长度与抽数成正比的进度条，颜色表示运气。 */
function pityBar(pity, limit, count, name) {
  const fill = h("i");
  // 安全策略不允许在 HTML 中写 style 属性，只能通过脚本设置。
  fill.style.width = `${Math.min(pity / limit, 1) * 100}%`;
  return h(
    "div",
    { class: "pity-bar", "data-luck": luckLevel(pity, limit) },
    fill,
    h("b", {}, count),
    name && h("span", { class: "selectable" }, name),
  );
}

/** 悬停时的说明。有的来源没有抽取时间，常驻池也没有大小保底；两者都没有时返回 null，不显示提示。 */
function describePull({ time, is_guaranteed, is_off_banner }, { is_up_pool }) {
  let result = null;
  if (is_guaranteed) result = "大保底";
  else if (is_up_pool) result = is_off_banner ? "小保底，歪了" : "小保底，没有歪";
  return [time, result].filter(Boolean).join("\n") || null;
}
