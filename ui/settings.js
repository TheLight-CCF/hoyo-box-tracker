import { h } from "./dom.js";
import * as backend from "./ipc.js";
import { toast } from "./toast.js";

const modes = { development: "开发态", portable: "便携版", installed: "安装版" };
const games = { hk4e_cn: "原神", hkrpg_cn: "星穹铁道" };
const button = (label, onclick, variant = "") =>
  h("button", { class: `button ${variant}`, onclick }, label);
const muted = (text) => h("p", { class: "muted" }, text);
const report = (err) => toast(err.message || String(err), { error: true });

function summary(account) {
  return Object.entries(games).map(([biz, game]) => {
    const roles = account.game_roles.filter((role) => role.game_biz === biz);
    const names = roles.map((r) => [r.nickname, r.game_uid, r.region_name].filter(Boolean).join(" · "));
    return muted(`${game}　${names.join(" / ") || "未绑定"}`);
  });
}

function stats({ files, bytes }) {
  const size = bytes < 1024 ? `${bytes} B` : bytes < 1048576
    ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1048576).toFixed(2)} MB`;
  return `${files} 个文件 · ${size}`;
}

export function createSettings({ login, change, manage, usesEnvCookie }) {
  const panel = document.querySelector("#account");
  const list = h("div");
  const data = h("section");
  const version = h("span", { class: "muted" });
  const dialog = document.querySelector("#logout");
  const add = () => button("扫码添加账号", login, "primary");
  const element = h("div", { class: "settings scroll", hidden: true },
    h("div", {},
      h("section", {},
        h("header", {}, h("h2", {}, "账号管理"), add()),
        list,
        button("清空全部凭证", () => confirmLogout(), "danger"),
      ),
      data,
      h("section", {},
        h("h2", {}, "关于"),
        h("p", {}, "Hoyo Box Tracker　", version),
        muted("离线优先，账号凭证与游戏记录保存在本机。仅在主动扫码或同步时联网，不在后台自动同步。"),
        muted("登录凭证以明文保存，请勿分享数据目录。AI 导出不含 UID 和昵称。"),
      ),
    ),
  );

  function confirmLogout(account) {
    const one = account?.uid != null;
    panel.hidePopover();
    dialog.querySelector("h2").textContent = one ? `移除账号 ${account.name || account.uid}（${account.uid}）？` : "清空全部登录凭证？";
    dialog.querySelector("p").textContent =
      `将删除本机保存的${one ? "该账号" : "全部账号"}登录凭证，再次使用需重新扫码。已同步的本地记录会保留。`;
    dialog.querySelector("[value=confirm]").textContent = one ? "移除" : "清空全部凭证";
    dialog.returnValue = "";
    dialog.addEventListener("close", () => {
      if (dialog.returnValue === "confirm") {
        change(one ? () => backend.removeAccount(account.uid) : backend.logout);
      }
    }, { once: true });
    dialog.showModal();
  }

  function row(account, active, quick) {
    const { name, uid, mid, note } = account;
    const select = () => change(() => backend.switchAccount(uid));
    const badge = active && h("span", { class: "active-tag" }, "当前");
    if (quick) {
      return h("button", { class: "quick-account", disabled: active || usesEnvCookie(), onclick: select },
        h("strong", {}, note || name || uid), badge,
        muted([note && name, `通行证 ${uid}`].filter(Boolean).join(" · ")),
      );
    }
    const input = h("input", { type: "text", value: note, placeholder: "添加备注", "aria-label": `${name || uid}的备注` });
    const save = button("保存", async () => {
      save.disabled = true;
      try {
        await backend.setAccountNote(uid, input.value);
        toast("备注已保存");
      } catch (err) {
        report(err);
      } finally {
        save.disabled = false;
      }
    });
    input.addEventListener("keydown", (e) => {
      if (!e.isComposing && e.key === "Enter") save.click();
    });
    return h("article", {},
      h("div", { class: "selectable" },
        h("strong", {}, name || "未设置昵称"), badge,
        muted(`通行证 ${uid} · MID ${mid || "–"}`), summary(account)),
      h("div", { class: "account-actions" },
        input, save,
        !active && !usesEnvCookie() && button("切换", select),
        button("移除", () => confirmLogout(account), "danger")),
    );
  }

  async function accounts(quick = false) {
    const target = quick ? panel : list;
    target.replaceChildren(muted("读取中…"));
    let rows;
    try {
      const { accounts, active_uid } = await backend.listAccounts();
      rows = accounts.map((a) => row(a, a.uid === active_uid, quick));
      if (!rows.length) rows.push(muted("尚未保存账号"));
    } catch (err) {
      rows = [muted(err.message)];
    }
    if (usesEnvCookie()) rows.unshift(muted("当前使用 .env 中的 Cookie，清空 MYS_COOKIE 后才能使用扫码账号。"));
    if (quick) {
      rows.unshift(h("h2", {}, "米游社账号"));
      rows.push(h("footer", {}, button("管理账号", manage), add()));
    }
    target.replaceChildren(...rows);
  }

  async function loadData() {
    try {
      const info = await backend.getSettings();
      version.textContent = `v${info.version}`;
      const choices = h("fieldset", {}, h("legend", {}, "关闭主窗口时"));
      for (const [value, label] of [["exit", "直接退出主程序"], ["tray", "隐藏至系统托盘"]]) {
        const input = h("input", { type: "radio", name: "close", value, checked: value === info.close_behavior });
        input.addEventListener("change", async () => {
          choices.disabled = true;
          try {
            await backend.setCloseBehavior(value);
          } catch (err) {
            report(err);
            await loadData();
          } finally {
            choices.disabled = false;
          }
        });
        choices.append(h("label", {}, input, label));
      }
      data.replaceChildren(
        h("h2", {}, "数据与缓存"), choices,
        h("div", { class: "setting-row" },
          h("div", {}, `数据目录 · ${modes[info.mode]}`, h("p", { class: "muted selectable" }, info.root)),
          button("打开数据目录", () => backend.openDataDirectory().catch(report))),
        h("div", { class: "setting-row" },
          h("div", {}, `数据库　${stats(info.database)}`, muted(`图片缓存　${stats(info.images)}`)),
          button("清理图片缓存", async (event) => {
            const control = event.currentTarget;
            control.disabled = true;
            try {
              const count = await backend.clearImageCache();
              toast(`已清理 ${count} 张图片，下次手动同步时补齐`);
              await loadData();
            } catch (err) {
              report(err);
              control.disabled = false;
            }
          })),
      );
    } catch (err) {
      data.replaceChildren(h("h2", {}, "数据与缓存"), muted(err.message), button("重试", loadData));
    }
  }

  panel.addEventListener("beforetoggle", (event) => {
    if (event.newState === "open") accounts(true);
  });
  return { element, load: () => Promise.all([accounts(), loadData()]), confirmLogout: () => confirmLogout() };
}
