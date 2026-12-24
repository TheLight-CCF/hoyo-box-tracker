// 阶段三的最小界面，只用于验证全部 IPC 命令。正式界面在阶段四实现。
const { invoke } = window.__TAURI__.core;
const $ = (selector) => document.querySelector(selector);

const POLL_INTERVAL_MS = 2000;

function show(value) {
  $("#output").textContent = typeof value === "string" ? value : JSON.stringify(value, null, 2);
}

/**
 * 点击按钮时执行操作并展示结果；命令失败时展示结构化错误 `{ code, message }`。
 * 执行期间禁用该按钮，避免重复点击。
 */
function onClick(button, action) {
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      show(await action());
    } catch (err) {
      show(err);
    } finally {
      button.disabled = false;
    }
    await refreshStatus();
  });
}

function formatTime(millis) {
  return millis === null ? "从未同步" : `${new Date(millis).toLocaleString()} 同步`;
}

async function refreshStatus() {
  try {
    const { auth, genshin, starrail, db } = await invoke("get_status");
    const describe = (name, role, { last_synced_at }) =>
      `${name}：${role ? `${role.nickname} ${role.game_uid} ${role.region_name}` : "无角色"}，${formatTime(last_synced_at)}`;
    $("#status").textContent = [
      auth.logged_in ? `已登录：${auth.account?.name || ".env 中的 Cookie"}` : "未登录",
      describe("原神", auth.genshin, genshin),
      describe("星铁", auth.starrail, starrail),
      `${db.snapshots} 份快照、${db.events} 条变更`,
    ].join(" ｜ ");
  } catch (err) {
    $("#status").textContent = `${err.message}（${err.code}）`;
  }
}

/** 等待一段时间；登录窗口关闭时立即返回。 */
function wait(ms, signal) {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener("abort", () => (clearTimeout(timer), resolve()), { once: true });
  });
}

/**
 * 扫码登录。只在登录窗口打开期间逐次查询，上一次查询返回后才会安排下一次；
 * 登录成功、二维码过期、出错或窗口关闭后立即停止。
 */
async function login() {
  const dialog = $("#login-dialog");
  const { ticket, svg } = await invoke("start_qr_login");
  const closed = new AbortController();
  dialog.addEventListener("close", () => closed.abort(), { once: true });
  $("#login-qr").src = `data:image/svg+xml,${encodeURIComponent(svg)}`;
  $("#login-message").textContent = "请用米游社 App 扫码";
  dialog.showModal();

  try {
    while (!closed.signal.aborted) {
      await wait(POLL_INTERVAL_MS, closed.signal);
      if (closed.signal.aborted) break;
      let status;
      try {
        status = await invoke("poll_qr_login", { ticket });
      } catch (err) {
        if (err.code === "NETWORK_ERROR") continue; // 二维码仍然有效
        throw err;
      }
      if (status.state === "confirmed") return status;
      if (status.state === "expired") return "二维码已过期，请重新登录";
      if (status.state === "scanned") $("#login-message").textContent = "已扫码，请在手机上确认";
    }
    return "已取消登录";
  } finally {
    dialog.close();
    $("#login-qr").removeAttribute("src");
  }
}

function query(command) {
  const args = { game: $("#game").value };
  if (command === "get_events") args.limit = 100;
  if (command === "get_character_detail") args.char_id = Number($("#char-id").value);
  return invoke(command, args);
}

onClick($("#login"), login);
onClick($("#logout"), async () => {
  await invoke("logout");
  return "已退出登录";
});
for (const button of document.querySelectorAll("[data-sync]")) {
  onClick(button, () => invoke("sync_game", { game: button.dataset.sync }));
}
for (const button of document.querySelectorAll("[data-query]")) {
  onClick(button, () => query(button.dataset.query));
}

refreshStatus();
