import { h } from "./dom.js";
import { GAMES } from "./games.js";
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

function updateControls(manage, isSyncing) {
  const startup = h("input", { type: "checkbox", role: "switch", onchange: toggle });
  const mirror = h("input", {
    type: "url", "aria-label": "更新中转地址", spellcheck: "false",
    onkeydown: (e) => { if (!e.isComposing && e.key === "Enter") save.click(); },
  });
  const save = button("保存", saveMirror);
  const check = button("检查更新", () => checkVersion(false));
  const result = h("div", { class: "update-result", "aria-live": "polite", hidden: true });
  const element = h("div", { class: "updates", hidden: true },
    h("div", { class: "setting-row" }, h("label", {}, startup, "启动时检查更新"), check),
    result,
    h("div", { class: "update-mirror" }, h("label", {}, "更新中转", mirror), save),
    muted("仅用于版本检查与下载。留空使用默认中转，连接失败时回退到 GitHub。请只填写可信的 HTTPS 地址。"),
  );
  let mode, busy = false, checked = false;

  function load(info) {
    if (mode) return;
    mode = info.mode;
    startup.checked = info.check_update_on_startup;
    mirror.placeholder = info.default_update_mirror;
    mirror.value = info.update_mirror;
    element.hidden = false;
  }

  function setBusy(value) {
    busy = value;
    check.disabled = save.disabled = mirror.disabled = value;
  }

  async function toggle() {
    startup.disabled = true;
    try {
      await backend.setUpdatePreferences({ check_update_on_startup: startup.checked });
    } catch (err) {
      startup.checked = !startup.checked;
      report(err);
    } finally {
      startup.disabled = false;
    }
  }

  async function saveMirror() {
    setBusy(true);
    try {
      const address = mirror.value.trim();
      await backend.setUpdatePreferences({ update_mirror: address });
      mirror.value = address;
      result.hidden = true;
      result.replaceChildren();
      toast(address ? "更新中转已保存" : "已恢复默认更新中转");
    } catch (err) {
      report(err);
    } finally {
      setBusy(false);
    }
  }

  async function install(version, control) {
    if (busy) return;
    if (isSyncing()) return toast("请等待同步完成后再更新");
    setBusy(true);
    control.disabled = true;
    control.textContent = "正在下载并校验…";
    try {
      await backend.installUpdate(version);
    } catch (err) {
      report(err);
      control.textContent = "立即更新";
      control.disabled = false;
      setBusy(false);
    }
  }

  async function checkVersion(silent) {
    if (busy || (silent && checked)) return;
    checked = true;
    setBusy(true);
    check.textContent = "检查中…";
    result.hidden = true;
    result.replaceChildren();
    try {
      const update = await backend.checkForUpdates();
      if (!update) {
        if (!silent) toast("当前已是最新正式版");
        return;
      }
      const { version, notes } = update;
      const title = `发现新版本 v${version}`;
      const hint = {
        development: "开发态仅支持查看更新说明。",
        portable: "校验通过后会自动重启，保留本地数据。",
        installed: "校验通过后会退出当前程序并启动安装向导。",
      };
      result.append(
        h("header", {}, h("strong", {}, title), mode !== "development" &&
          button("立即更新", (e) => install(version, e.currentTarget), "primary")),
        h("p", { class: "update-notes selectable scroll" }, notes || "此版本未提供更新说明。"),
        muted(hint[mode]),
      );
      result.hidden = false;
      if (silent && startup.checked) {
        toast(title, { action: { label: "前往更新", run: async () => {
          await manage();
          element.scrollIntoView({ block: "center" });
        } } });
      }
    } catch (err) {
      if (!silent) report(err);
    } finally {
      check.textContent = "检查更新";
      setBusy(false);
    }
  }

  async function checkOnStartup(preferences = backend.getSettings(false)) {
    try {
      const info = await preferences;
      load(info);
      if (info.check_update_on_startup) await checkVersion(true);
    } catch {
      // 启动时静默失败，仍可在设置中手动检查。
    }
  }

  return { element, load, checkOnStartup };
}

export function createSettings({ login, change, manage, usesEnvCookie, currentGame, isSyncing }) {
  const panel = document.querySelector("#account");
  const gamePanel = document.querySelector("#game-accounts");
  const list = h("div");
  const data = h("section");
  const version = h("span", { class: "muted" });
  const updates = updateControls(manage, isSyncing);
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
        updates.element,
        muted("凭证与游戏记录保存在本机。启动时自动签到只处理已勾选的角色，检查更新不会发送账号信息。"),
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

  function gameRow(account, game, active) {
    const { uid, note, name } = account;
    const biz = game === "genshin" ? "hk4e_cn" : "hkrpg_cn";
    // 与后端一致，优先选中角色，其次等级最高，同分取最后一个。
    const role = account.game_roles.filter((r) => r.game_biz === biz)
      .sort((a, b) => Number(a.is_chosen) - Number(b.is_chosen) || a.level - b.level).at(-1);
    const detail = role
      ? [note && role.nickname, role.region_name, "UID " + role.game_uid]
      : ["未绑定角色", "通行证 " + uid];
    return h("button", {
      class: "quick-account", disabled: active || usesEnvCookie() || isSyncing(),
      onclick: () => change(() => backend.switchAccount(uid, game), game),
    }, h("strong", {}, note || role?.nickname || name || uid),
    active && h("span", { class: "active-tag" }, "当前"),
    muted(detail.filter(Boolean).join(" · ")));
  }

  function row(account, active, quick, selected) {
    const { name, uid, mid, note } = account;
    const select = () => change(() => backend.switchAccount(uid));
    const badge = selected && h("span", { class: "active-tag" }, selected);
    if (quick) {
      return h("button", { class: "quick-account", disabled: active || usesEnvCookie() || isSyncing(), onclick: select },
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
        !active && !usesEnvCookie() && button("双游切换", select),
        button("移除", () => confirmLogout(account), "danger")),
    );
  }

  async function accounts(target = list) {
    const quick = target !== list;
    const game = target === gamePanel ? currentGame() : null;
    target.replaceChildren(muted("读取中…"));
    let rows;
    try {
      const { accounts, active_uid, active_by_game = {} } = await backend.listAccounts();
      if (game && game !== currentGame()) return;
      rows = accounts.map((account) => {
        const selected = (key) => (active_by_game[key] ?? active_uid) === account.uid;
        if (game) return gameRow(account, game, selected(game));
        const names = Object.keys(GAMES).filter(selected);
        const active = account.uid === active_uid && names.length === Object.keys(GAMES).length;
        const label = active ? "当前" : names.map((key) => GAMES[key].name).join(" · ");
        return row(account, active, quick, label);
      });
      if (!rows.length) rows.push(muted("尚未保存账号"));
    } catch (err) {
      rows = [muted(err.message)];
    }
    if (usesEnvCookie()) rows.unshift(muted("当前使用 .env 中的 Cookie，清空 MYS_COOKIE 后才能使用扫码账号。"));
    if (quick) {
      rows.unshift(h("h2", {}, game ? GAMES[game].name + " · 切换账号" : "米游社账号 · 双游切换"));
      rows.push(h("footer", {}, button("管理账号", manage), add()));
    }
    target.replaceChildren(...rows);
  }

  async function loadData() {
    try {
      const info = await backend.getSettings();
      version.textContent = `v${info.version}`;
      updates.load(info);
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

  for (const target of [panel, gamePanel]) {
    target.addEventListener("beforetoggle", (event) => {
      if (event.newState === "open") accounts(target);
    });
  }
  return {
    element, load: () => Promise.all([accounts(), loadData()]),
    confirmLogout: () => confirmLogout(), checkOnStartup: updates.checkOnStartup,
  };
}
