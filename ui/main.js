// 入口：切换游戏与视图、同步、账号，以及快捷键。

import { createCheckin } from "./checkin.js";
import { formatTime, h, notice } from "./dom.js";
import { GAMES } from "./games.js";
import * as backend from "./ipc.js";
import { logIn } from "./login.js";
import { createSettings } from "./settings.js";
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
  syncChanged: renderIdentityState,
  isLoggedOut: () => isLoggedOut(),
  logIn: () => startLogin(),
  canFixByLogin: (code) => LOGIN_ERRORS.includes(code) && !usesEnvCookie(),
};

const workspaces = {};
const settings = createSettings({
  login: startLogin,
  change: changeAccount,
  currentGame: () => game,
  isSyncing,
  manage: () => navigate({ view: "settings" }),
  usesEnvCookie,
});
const checkin = createCheckin({
  login: startLogin,
  open: () => navigate({ view: "checkin" }),
  busyChanged: renderIdentityState,
});
const pages = { settings, checkin };
let changingAccount = false;
let generation = 0;

function resetWorkspaces(names = NAMES) {
  generation++;
  for (const name of names) {
    delete localUids[name];
    delete cooldownEnds[name];
    const previous = workspaces[name];
    workspaces[name] = createWorkspace(name, session);
    if (previous) previous.element.replaceWith(workspaces[name].element);
    else $("main").append(workspaces[name].element);
  }
}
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
  $("#account").hidePopover();
  $("#game-accounts").hidePopover();
  if (pages[view] && !target.view && target.game) target.view = "box";
  ({ game, view } = { game, view, ...target });
  localStorage.setItem(LAST_GAME, game);
  document.documentElement.dataset.game = view === "checkin" ? "checkin" : game;
  renderNavigation();
  for (const [name, workspace] of Object.entries(workspaces)) {
    workspace.element.hidden = !!pages[view] || name !== game;
  }
  for (const [name, page] of Object.entries(pages)) {
    page.element.hidden = view !== name;
    $(`#${name}-switch`).ariaCurrent = view === name ? "page" : null;
  }
  renderCommandBar();
  if (pages[view]) return pages[view].load();
  return workspaces[game].show(view);
}

/** 只展开当前游戏的分支；收起的分支设为 inert，Tab 键不会进入其中。 */
function renderNavigation() {
  for (const branch of document.querySelectorAll("[data-game-branch]")) {
    const expanded = !pages[view] && branch.dataset.gameBranch === game;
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
  for (const item of document.querySelectorAll(".command-bar > :not(h1)")) {
    item.hidden = item === checkin.actions ? view !== "checkin" : !!pages[view];
  }
  if (pages[view]) {
    $("#game-name").textContent = view === "checkin" ? "每日签到" : "设置";
    return;
  }
  const role = status?.auth[game];
  const uid = localUids[game] ?? role?.game_uid;
  $("#game-name").textContent = GAMES[game].name;
  $("#identity").replaceChildren(
    ...[role?.nickname, uid ? `UID ${uid}` : identityFallback(), role?.region_name,
      usesEnvCookie() && ".env 覆盖"]
      .filter(Boolean)
      .map((text) => h("span", {}, text)),
  );
  $("#sync-time").textContent = status ? describeSyncTime(game) : "";
  renderIdentityState();
  renderSyncButtons();
}

function identityFallback() {
  const passport = status?.auth.active_by_game?.[game];
  return passport ? `通行证 ${passport} · 未绑定` : "米游社账号";
}

function isSyncing() {
  return checkin.busy || syncing.size > 0 || Object.values(workspaces).some((workspace) => workspace.syncing);
}

function renderIdentityState() {
  const control = $("#identity");
  control.disabled = !status || usesEnvCookie() || isSyncing();
  control.title = usesEnvCookie() ? "清空 .env 中的 MYS_COOKIE 后才能切换账号"
    : isSyncing() ? "同步完成后可切换账号" : `切换${GAMES[game].name}账号`;
}

function describeSyncTime(name) {
  const millis = status[name].last_synced_at;
  return millis ? `${formatTime(millis)} 同步` : "从未同步";
}

// —— 同步 ——

let cooldownTimer;

const isLoggedOut = () => status?.auth.logged_in === false;
/** 设置了 .env 中的 Cookie 时没有账号信息，扫码登录也不会生效。 */
function usesEnvCookie() { return Boolean(status?.auth.logged_in && !status.auth.account); }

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
  renderIdentityState();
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
  const current = generation;
  try {
    const [next, list] = await Promise.all([
      backend.getStatus(), backend.listAccounts().catch(() => null),
    ]);
    if (current !== generation) return;
    status = next;
    $("#identity").classList.toggle("multiple", list?.accounts.length > 1);
    for (const name of NAMES) {
      cooldownEnds[name] = performance.now() + status[name].cooldown_secs * 1000;
    }
  } catch {
    if (current !== generation) return;
    // 角色列表读取的是同样的数据，由它展示失败的原因。
    status = null;
  }
  renderCommandBar();
}

async function refreshWorkspaces(names = NAMES, allViews = false) {
  const current = generation;
  for (const name of names) {
    const uid = await workspaces[name].refresh({
      allViews,
      emptyNotice: () => emptyNotice(name),
      errorNotice,
    });
    if (current !== generation) return;
    localUids[name] = uid;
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
    h("button", { class: "button", onclick: settings.confirmLogout }, "清除登录凭证");
  return notice("读取本地数据失败", message, clear);
}

// —— 账号 ——

function startLogin() {
  return changeAccount(logIn);
}

async function changeAccount(action, target) {
  if (changingAccount) return;
  $("#account").hidePopover();
  $("#game-accounts").hidePopover();
  if (isSyncing()) {
    toast("请等待本次同步完成后再操作账号");
    return;
  }
  changingAccount = true;
  $("main").inert = $(".command-bar").inert = $(".rail").inert = true;
  try {
    const result = await action();
    if (action === logIn && !result) return;
    status = null;
    resetWorkspaces(target ? [target] : NAMES);
    await refreshStatus();
    await navigate({});
    await refreshWorkspaces(target ? [target] : [game, ...NAMES.filter((name) => name !== game)], true);
    toast(action === logIn ? "扫码登录成功" : "账号已更新");
  } catch (err) {
    toast(err.message, { error: true });
  } finally {
    changingAccount = false;
    $("main").inert = $(".command-bar").inert = $(".rail").inert = false;
  }
}

// —— 事件 ——

for (const button of document.querySelectorAll("[data-game-switch]")) {
  button.addEventListener("click", () => navigate({ game: button.dataset.gameSwitch }));
}
for (const button of document.querySelectorAll("[data-view-switch]")) {
  button.addEventListener("click", () =>
    navigate({ game: button.dataset.gameTarget, view: button.dataset.viewSwitch }),
  );
}
for (const view of Object.keys(pages)) {
  $(`#${view}-switch`).addEventListener("click", () => navigate({ view }));
}
$("#sync").addEventListener("click", () => (isLoggedOut() ? startLogin() : sync(game)));
$("#sync-all").addEventListener("click", () => sync("all"));

document.addEventListener("keydown", (event) => {
  // 输入法组字期间，Esc 等按键属于输入法。
  if (event.isComposing || changingAccount || pages[view]) return;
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

$(".command-bar").append(checkin.actions);
$("main").append(settings.element, checkin.element);
resetWorkspaces();
navigate({});
// 只在本次启动时读取一次偏好。切换页面、切换账号和开启开关都不触发自动签到。
const preferences = backend.getSettings(false);
checkin.onStartup(preferences);
window.__TAURI__.event.listen("checkin-started", checkin.scheduledStart);
window.__TAURI__.event.listen("checkin-finished", ({ payload }) => checkin.scheduledFinish(payload));
window.addEventListener("focus", checkin.checkDay);
settings.checkOnStartup(preferences);
await refreshStatus();
// 先读取当前的游戏，尽快显示内容。
await refreshWorkspaces([game]);
await refreshWorkspaces(NAMES.filter((name) => name !== game));
