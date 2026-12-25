// 入口：切换游戏与视图、同步、账号，以及快捷键。

import { formatTime, h, notice } from "./dom.js";
import { GAMES } from "./games.js";
import * as backend from "./ipc.js";
import { logIn } from "./login.js";
import { toast } from "./toast.js";
import { createWorkspace } from "./workspace.js";

const $ = (selector) => document.querySelector(selector);

const NAMES = Object.keys(GAMES);
const LAST_GAME = "last-game";
/** 重新扫码登录可以解决的错误。 */
const LOGIN_ERRORS = [
  "NOT_LOGGED_IN",
  "LOGIN_EXPIRED",
  "INVALID_COOKIE",
  "ACCOUNT_NOT_FOUND",
  "NO_STOKEN",
];

/** 供各工作区使用的登录状态与操作。 */
const session = {
  isLoggedOut: () => isLoggedOut(),
  logIn: () => startLogin(),
  canFixByLogin: (code) => LOGIN_ERRORS.includes(code) && !usesEnvCookie(),
};

const workspaces = Object.fromEntries(NAMES.map((game) => [game, createWorkspace(game, session)]));
/** 各游戏本地数据所属的 UID。退出登录后仍会展示最近同步过的账号。 */
const localUids = {};
/** 各游戏冷却结束的时刻。 */
const cooldownEnds = {};
const syncing = new Set();
let status = null;
let game = NAMES.includes(localStorage.getItem(LAST_GAME))
  ? localStorage.getItem(LAST_GAME)
  : NAMES[0];
let view = "box";

// —— 导航 ——

function navigate(target) {
  ({ game, view } = { game, view, ...target });
  localStorage.setItem(LAST_GAME, game);
  document.documentElement.dataset.game = game;
  renderNavigation();
  for (const [name, workspace] of Object.entries(workspaces)) {
    workspace.element.hidden = name !== game;
  }
  renderCommandBar();
  return workspaces[game].show(view);
}

/** 只展开当前游戏的分支；收起的分支设为 inert，Tab 键不会进入其中。 */
function renderNavigation() {
  for (const branch of document.querySelectorAll("[data-game-branch]")) {
    const expanded = branch.dataset.gameBranch === game;
    branch.dataset.expanded = expanded;
    branch.querySelector("[data-game-switch]").ariaExpanded = String(expanded);
    branch.querySelector(".nav-children").inert = !expanded;
  }
  for (const button of document.querySelectorAll("[data-view-switch]")) {
    const { gameTarget, viewSwitch } = button.dataset;
    button.ariaCurrent = gameTarget === game && viewSwitch === view ? "page" : null;
  }
}

function renderCommandBar() {
  const role = status?.auth[game];
  const uid = localUids[game] ?? role?.game_uid;
  $("#game-name").textContent = GAMES[game].name;
  $("#identity").replaceChildren(
    ...[role?.nickname, uid && `UID ${uid}`, role?.region_name]
      .filter(Boolean)
      .map((text) => h("span", {}, text)),
  );
  $("#sync-time").textContent = status ? describeSyncTime(game) : "";
  renderSyncButtons();
}

function describeSyncTime(name) {
  const millis = status[name].last_synced_at;
  return millis ? `${formatTime(millis)} 同步` : "从未同步";
}

// —— 同步 ——

let cooldownTimer;

const isLoggedOut = () => status?.auth.logged_in === false;
/** 设置了 .env 中的 Cookie 时没有账号信息，扫码登录也不会生效。 */
const usesEnvCookie = () => Boolean(status?.auth.logged_in && !status.auth.account);

/** 冷却期间每秒刷新一次倒计时，只在本地计时，不会查询后端。 */
function renderSyncButtons() {
  clearTimeout(cooldownTimer);
  const remaining = (cooldownEnds[game] ?? 0) - performance.now();
  const seconds = Math.ceil(remaining / 1000);
  let label = "同步";
  if (syncing.has(game)) label = "同步中";
  else if (isLoggedOut()) label = "扫码登录";
  else if (seconds > 0) label = `冷却 ${seconds} 秒`;
  const button = $("#sync");
  button.querySelector("span").textContent = label;
  button.dataset.busy = syncing.has(game);
  button.disabled = syncing.has(game) || (seconds > 0 && !isLoggedOut());
  $("#sync-all").disabled = syncing.size > 0 || isLoggedOut();
  if (seconds > 0) cooldownTimer = setTimeout(renderSyncButtons, remaining % 1000 || 1000);
}

/** 只由同步按钮调用。`target` 为某款游戏或 `all`。 */
async function sync(target) {
  const games = target === "all" ? NAMES : [target];
  games.forEach((name) => syncing.add(name));
  renderSyncButtons();
  let reports;
  try {
    reports = await backend.syncGame(target);
  } catch (error) {
    reports = games.map((name) => ({ game: name, status: "failed", error }));
  }
  games.forEach((name) => syncing.delete(name));
  await refreshStatus();
  await refreshWorkspaces(reports.filter((it) => it.status === "ok").map((it) => it.game));
  announce(reports);
}

function announce(reports) {
  const errors = reports.flatMap(({ error }) => error ?? []);
  const changed = reports.find(({ events }) => events?.length > 0);
  const needsLogin = errors.some(({ code }) => LOGIN_ERRORS.includes(code));
  toast(reports.map(describeReport), {
    error: errors.length > 0,
    action: needsLogin
      ? { label: "扫码登录", run: startLogin }
      : changed && {
          label: "查看变更",
          run: () => navigate({ game: changed.game, view: "events" }),
        },
  });
}

function describeReport({ game, error, events, new_snapshot }) {
  const { name } = GAMES[game];
  if (error) return `${name}同步失败：${error.message}`;
  if (events.length > 0) return `${name}已同步，有 ${events.length} 项变更`;
  return new_snapshot ? `${name}首次同步完成，已保存为对比的基线` : `${name}已同步，没有变化`;
}

// —— 本地数据 ——

async function refreshStatus() {
  try {
    status = await backend.getStatus();
    for (const name of NAMES) {
      cooldownEnds[name] = performance.now() + status[name].cooldown_secs * 1000;
    }
  } catch {
    // 角色列表读取的是同样的数据，由它展示失败的原因。
    status = null;
  }
  renderCommandBar();
}

async function refreshWorkspaces(names = NAMES) {
  for (const name of names) {
    localUids[name] = await workspaces[name].refresh({
      emptyNotice: () => emptyNotice(name),
      errorNotice,
    });
  }
  renderCommandBar();
}

/** 从未同步过某款游戏时的提示，引导完成下一步。 */
function emptyNotice(name) {
  const title = `还没有${GAMES[name].name}的数据`;
  // 与命令栏的主按钮作用相同，由它决定此时是登录还是同步，以及是否可用。
  const action = (label) =>
    h("button", { class: "button primary", onclick: () => $("#sync").click() }, label);
  if (isLoggedOut()) {
    const text = "用米游社 App 扫码登录，再手动同步一次，就能看到全部角色。";
    return notice(title, text, action("扫码登录"));
  }
  if (!status?.auth[name]) {
    return notice(title, `当前的米游社账号没有绑定${GAMES[name].name}国服角色。`);
  }
  const text = "手动同步一次，就能看到全部角色。首次同步的结果会作为之后对比的基线。";
  return notice(title, text, action(`同步${GAMES[name].name}`));
}

function errorNotice({ code, message }) {
  const clear =
    code === "CREDENTIAL_STORE" &&
    h("button", { class: "button", onclick: confirmLogout }, "清除登录凭证");
  return notice("读取本地数据失败", message, clear);
}

// —— 账号 ——

function renderAccount() {
  const panel = $("#account");
  if (!status) {
    panel.replaceChildren(h("p", {}, "暂时无法读取本地状态，原因见角色列表。"));
    return;
  }
  const { auth, db } = status;
  const fromEnv = usesEnvCookie();
  const name = fromEnv ? "使用 .env 中的 Cookie" : auth.account?.name || "已登录";
  panel.replaceChildren(
    h("h2", {}, "米游社账号"),
    h("p", { class: "selectable" }, auth.logged_in ? name : "未登录"),
    ...NAMES.map(roleEntry),
    h(
      "p",
      { class: "muted" },
      `本地保存 ${db.snapshots} 份快照、${db.events} 条变更，共 ${formatSize(db.size_bytes)}`,
    ),
    fromEnv
      ? h("p", { class: "muted" }, "要改用扫码登录，请先清空 .env 中的 MYS_COOKIE。")
      : h(
          "footer",
          {},
          auth.logged_in
            ? [
                h("button", { class: "button", onclick: confirmLogout }, "退出登录"),
                h("button", { class: "button", onclick: startLogin }, "更换账号"),
              ]
            : h("button", { class: "button primary", onclick: startLogin }, "扫码登录"),
        ),
  );
}

function roleEntry(name) {
  const role = status.auth[name];
  const uid = role?.game_uid ?? localUids[name];
  const facts = role && [role.nickname, role.region_name, role.level > 0 && `Lv.${role.level}`];
  return h(
    "section",
    { "data-game": name },
    h("h3", {}, GAMES[name].name),
    h("p", { class: "selectable" }, uid ?? (isLoggedOut() ? "–" : "未绑定国服角色")),
    facts && h("p", {}, facts.filter(Boolean).join(" · ")),
    h("p", { class: "muted" }, describeSyncTime(name)),
  );
}

function formatSize(bytes) {
  return bytes < 1024 * 1024
    ? `${Math.ceil(bytes / 1024)} KB`
    : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

async function startLogin() {
  $("#account").hidePopover();
  const account = await logIn();
  if (!account) return;
  await refreshStatus();
  await refreshWorkspaces();
  toast(`已登录${account.name}，可以开始同步了`);
}

function confirmLogout() {
  $("#account").hidePopover();
  const dialog = $("#logout");
  dialog.returnValue = "";
  dialog.showModal();
}

$("#logout").addEventListener("close", async ({ currentTarget }) => {
  if (currentTarget.returnValue !== "confirm") return;
  try {
    await backend.logout();
    toast("已退出登录，本机的登录凭证已删除");
  } catch (err) {
    toast(err.message, { error: true });
  }
  await refreshStatus();
  await refreshWorkspaces();
});

// —— 事件 ——

for (const button of document.querySelectorAll("[data-game-switch]")) {
  button.addEventListener("click", () => navigate({ game: button.dataset.gameSwitch }));
}
for (const button of document.querySelectorAll("[data-view-switch]")) {
  button.addEventListener("click", () =>
    navigate({ game: button.dataset.gameTarget, view: button.dataset.viewSwitch }),
  );
}
$("#account").addEventListener("beforetoggle", renderAccount);
$("#sync").addEventListener("click", () => (isLoggedOut() ? startLogin() : sync(game)));
$("#sync-all").addEventListener("click", () => sync("all"));

document.addEventListener("keydown", (event) => {
  // 输入法组字期间，Esc 等按键属于输入法。
  if (event.isComposing) return;
  // 对话框与账号面板自行处理 Esc，打开期间不响应其他快捷键。
  if (document.querySelector("dialog[open], :popover-open")) return;
  const typing = event.target.matches("input");
  const key = event.ctrlKey ? `ctrl+${event.key.toLowerCase()}` : event.key;
  if (["ctrl+k", "ctrl+f"].includes(key) || (key === "/" && !typing)) {
    event.preventDefault();
    navigate({ view: "box" });
    workspaces[game].focusSearch();
  } else if (key === "ctrl+a" && !typing) {
    event.preventDefault();
    workspaces[game].selectAll();
  } else if (key === "Escape") {
    workspaces[game].dismiss();
  }
});

// 内置浏览器的刷新、打印与右键菜单对桌面程序没有意义。右键菜单只在输入框与选中的文字上保留。
document.addEventListener("keydown", (event) => {
  const { key, ctrlKey } = event;
  if (key === "F5" || (ctrlKey && ["r", "p"].includes(key.toLowerCase()))) event.preventDefault();
});
document.addEventListener("contextmenu", (event) => {
  const canCopy = !getSelection().isCollapsed && event.target.closest(".selectable");
  if (!canCopy && !event.target.closest("input")) event.preventDefault();
});

$("main").append(...NAMES.map((name) => workspaces[name].element));
navigate({});
await refreshStatus();
// 先读取当前的游戏，尽快显示内容。
await refreshWorkspaces([game]);
await refreshWorkspaces(NAMES.filter((name) => name !== game));
