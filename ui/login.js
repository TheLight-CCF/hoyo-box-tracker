// 米游社扫码登录。
//
// 只在窗口打开期间逐次查询扫码状态，上一次返回之后才安排下一次；登录成功、二维码过期、出错或
// 窗口关闭后立即停止。重新获取二维码须由用户点击。

import { cancelQrLogin, pollQrLogin, startQrLogin } from "./ipc.js";

const POLL_INTERVAL_MS = 2000;

const dialog = document.querySelector("#login");
const image = dialog.querySelector("img");
const status = document.querySelector("#login-status");
const retry = document.querySelector("#login-retry");

document.querySelector("#login-cancel").addEventListener("click", () => dialog.close());

/** 打开登录窗口，登录成功后返回脱敏的账号信息；用户关闭窗口时返回 null。 */
export async function logIn() {
  const closed = new AbortController();
  dialog.addEventListener("close", () => closed.abort(), { once: true });
  dialog.showModal();
  let account = null;
  while (!account && !closed.signal.aborted) {
    account = await scanOnce(closed.signal);
    if (!account) await nextEvent(retry, "click", closed.signal);
  }
  // 关闭窗口之后才返回的结果不能影响可能已重新打开的窗口。
  if (!closed.signal.aborted) dialog.close();
  return account;
}

/** 展示一张二维码并等待结果。过期、出错或窗口关闭时返回 null。 */
async function scanOnce(closed) {
  const report = (text, state = "") => {
    if (closed.aborted) return;
    status.textContent = text;
    dialog.dataset.state = state;
    retry.hidden = state !== "stopped";
  };

  image.hidden = true;
  report("正在获取二维码……");
  let pending;
  const cancel = () => {
    if (pending) void cancelQrLogin(pending).catch(() => {});
    pending = null;
  };
  try {
    const { ticket, svg } = await startQrLogin();
    pending = ticket;
    // 创建二维码期间也可能关窗，此时收到票据后在 finally 中取消。
    if (closed.aborted) return null;
    closed.addEventListener("abort", cancel, { once: true });
    image.src = `data:image/svg+xml,${encodeURIComponent(svg)}`;
    image.hidden = false;
    report("请用米游社 App 扫描二维码");
    while (true) {
      await delay(POLL_INTERVAL_MS, closed);
      if (closed.aborted) return null;
      const result = await poll(ticket);
      if (closed.aborted) return null;
      if (result.state === "confirmed") {
        pending = null;
        return result.account;
      }
      if (result.state === "scanned") report("已扫码，请在手机上确认登录", "scanned");
      if (result.state === "expired") {
        pending = null;
        report("二维码已过期", "stopped");
        return null;
      }
    }
  } catch (err) {
    report(err.message, "stopped");
    return null;
  } finally {
    closed.removeEventListener("abort", cancel);
    cancel();
  }
}

/** 查询一次。网络波动时二维码仍然有效，视为没有进展。 */
async function poll(ticket) {
  try {
    return await pollQrLogin(ticket);
  } catch (err) {
    if (err.code === "NETWORK_ERROR") return { state: "init" };
    throw err;
  }
}

/** 等待一段时间，窗口关闭时立即返回。 */
function delay(ms, closed) {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    closed.addEventListener("abort", () => (clearTimeout(timer), resolve()), { once: true });
  });
}

/** 等待事件发生，窗口关闭时立即返回。 */
function nextEvent(target, type, closed) {
  return new Promise((resolve) => {
    if (closed.aborted) return resolve();
    target.addEventListener(type, resolve, { once: true, signal: closed });
    closed.addEventListener("abort", resolve, { once: true });
  });
}
