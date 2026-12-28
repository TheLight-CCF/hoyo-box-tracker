// 角色勾选决定批量范围，当前查看的角色只决定日历。两者均与游戏工作区的账号选择无关。
import { awardIcon } from "./components.js";
import { formatTime, h, icon, notice } from "./dom.js";
import { GAMES } from "./games.js";
import * as backend from "./ipc.js";
import { toast } from "./toast.js";

const target = ({ mhy_uid, game, game_uid }) => ({ mhy_uid, game, game_uid });
const key = (role) => JSON.stringify(target(role));
const signed = (role, today) => role.status?.today === today && role.status.is_sign;
const roleName = (role) => role.nickname || role.game_uid;
const muted = (text) => h("span", { class: "muted" }, text);
const beijingDay = (ms) => new Date(ms + 8 * 3600_000).toISOString().slice(0, 10);

function statusText(role, today) {
  if (signed(role, today)) return "今日已签";
  return role.status?.today === today ? "今日未签" : "待刷新";
}

function gameLabel(game) {
  return h("span", { class: "checkin-game", "data-game": game }, icon(game), GAMES[game].name);
}

/** 奖励按累计签到次数发放，漏签时不能用自然日作为格子序号。 */
function calendar(role, { awards, today, year_month }, error) {
  const { game, status, today_award: reward } = role;
  const [year, month] = year_month.split("-");
  const list = awards[game] ?? [];
  const current = status?.today === today;
  const sameMonth = status?.today?.slice(0, 7) === year_month && status.today <= today;
  const total = sameMonth ? status.total_sign_day : 0;
  const claimed = signed(role, today);
  const pending = current && !claimed;
  const checkedAt = status?.last_checked_at && formatTime(status.last_checked_at);
  const header = h("header", { class: "calendar-heading" },
    h("div", {},
      h("h2", {}, `${year} 年 ${Number(month)} 月奖励`),
      h("p", {}, gameLabel(game), h("strong", {}, roleName(role)), muted(`UID ${role.game_uid}`))),
    h("div", { class: "calendar-count" },
      sameMonth && h("p", {}, "累计签到 ", h("b", {}, total), " 天",
        current && muted(` · 漏签 ${status.sign_cnt_missed} 天`)),
      muted(checkedAt ? `上次检查 ${checkedAt}` : "尚未刷新签到状态")),
  );
  const summary = h("div", { class: "calendar-summary" },
    h("strong", { "data-claimed": claimed }, claimed && icon("check"), statusText(role, today)),
    current && reward && h("span", {}, claimed ? "今日已领" : "今日待领",
      awardIcon(game, reward), `${reward.name} ×${reward.cnt}`),
    !current && muted("刷新状态后可查看今日奖励"),
  );
  if (!list.length) {
    return [header, summary, notice("暂无本月奖励", error || "点击「刷新状态」获取本月奖励日历。")];
  }
  const cells = list.map((award, index) => {
    const done = index < total;
    const next = pending && index === total;
    const label = `第 ${index + 1} 天`;
    const name = `${award.name} ×${award.cnt}`;
    const title = [label, name, done ? "已领取" : next ? "今日待领" : ""].filter(Boolean).join(" · ");
    return h("li", {
      class: "award-day", title, "aria-label": title,
      "data-state": done ? "claimed" : next ? "pending" : "future",
    },
      h("span", { class: "award-number" }, label),
      done && h("span", { class: "award-check" }, icon("check")),
      next && h("strong", { class: "award-today" }, h("span", {}, "今日"), "待领"),
      awardIcon(game, award),
      h("div", { class: "award-name" }, h("span", {}, award.name), h("b", {}, `×${award.cnt}`)),
    );
  });
  return [header, summary, h("ol", { class: "award-grid", "aria-label": "本月每日签到奖励" }, cells)];
}

export function createCheckin({ login, open, busyChanged }) {
  let overview, active, startupSettings, midnightTimer, busy = "";
  let scheduling = false, reloadPending = false;
  let awardErrors = {};
  const failures = new Map();
  const rows = [];
  const summary = h("span", { class: "checkin-summary", role: "status" });
  const auto = h("input", { type: "checkbox", role: "switch",
    onchange: () => save({ auto_checkin_on_startup: auto.checked }) });
  const refresh = h("button", { class: "button", onclick: () => execute("refresh") });
  const batch = h("button", { class: "button primary", onclick: () => execute("batch") });
  const actions = h("div", { class: "checkin-actions", hidden: true },
    summary, h("label", { title: "仅对已勾选且今天未签、未尝试签到的角色执行，失败后当天不自动重试" },
      auto, "启动时自动签到"), refresh, batch);
  const all = h("input", { type: "checkbox", onchange: () => select(all.checked) });
  const count = muted("");
  const list = h("div", { class: "checkin-list scroll" });
  const scheduled = h("input", { type: "checkbox", role: "switch",
    onchange: () => save({ scheduled_checkin: scheduled.checked }) });
  const time = h("input", { type: "time", required: true, "aria-label": "每日签到时间（北京时间）",
    onchange: () => {
      if (!time.value) {
        time.value = overview.checkin_time;
        return;
      }
      return save({ checkin_time: time.value });
    } });
  const schedule = h("section", { class: "checkin-schedule" },
    h("label", {}, scheduled, "每日定时签到"),
    h("label", {}, "北京时间", time),
    h("p", {}, "仅签到已勾选角色。错过时间当天补签，与启动签到共用每日次数。"));
  const sidebar = h("section", { class: "checkin-roles" },
    h("header", {}, h("h2", {}, "签到角色"), count, h("label", {}, all, "全选")), list, schedule);
  const detail = h("section", { class: "checkin-calendar scroll" });
  const element = h("section", { id: "checkin", hidden: true, "aria-label": "每日签到" });

  function controls() {
    const roles = overview?.roles ?? [];
    const selected = roles.filter((role) => role.selected);
    const done = (role) => signed(role, overview.today);
    const locked = !!busy || scheduling;
    element.setAttribute("aria-busy", String(locked));
    const live = { refresh: "正在刷新状态…", startup: "正在自动签到…", save: "正在保存…", load: "正在读取…" };
    summary.textContent = scheduling ? "正在定时签到…" : busy ? live[busy] || "正在签到…" : overview
      ? `${overview.today}　今日已签 ${roles.filter(done).length} / ${roles.length}` : "";
    auto.disabled = locked || !overview;
    auto.checked = overview?.auto_checkin_on_startup ?? false;
    scheduled.disabled = time.disabled = locked || !overview;
    scheduled.checked = overview?.scheduled_checkin ?? false;
    time.value = overview?.checkin_time ?? "08:00";
    all.disabled = refresh.disabled = locked || !roles.length;
    all.checked = !!roles.length && selected.length === roles.length;
    all.indeterminate = !!selected.length && !all.checked;
    count.textContent = `已选 ${selected.length} / ${roles.length}`;
    batch.disabled = locked || selected.every(done);
    refresh.replaceChildren(icon("sync"), busy === "refresh" ? "刷新中…" : "刷新状态");
    refresh.setAttribute("data-busy", String(busy === "refresh"));
    batch.textContent = ["batch", "startup"].includes(busy) ? "签到中…" : "批量签到";
    for (const { role, checkbox, sign } of rows) {
      checkbox.disabled = locked;
      checkbox.checked = role.selected;
      sign.disabled = locked || done(role);
      sign.textContent = busy === key(role) ? "签到中…" : done(role) ? "已签到" : "签到";
    }
  }

  function setBusy(value) {
    busy = value;
    controls();
    busyChanged();
    if (!busy && reloadPending) {
      reloadPending = false;
      if (!element.hidden) void load();
    }
  }

  function showCalendar(role) {
    active = key(role);
    for (const row of rows) row.pick.setAttribute("aria-pressed", String(row.role === role));
    detail.replaceChildren(...calendar(role, overview, awardErrors[role.game]));
    detail.scrollTop = 0;
  }

  function roleRow(role) {
    const id = key(role);
    const name = roleName(role);
    const checkbox = h("input", { type: "checkbox", "aria-label": `勾选${name} ${role.game_uid}`,
      onchange: () => select(checkbox.checked, role) });
    const pick = h("button", { class: "checkin-pick", onclick: () => showCalendar(role),
      title: `查看${name}的签到日历` },
      h("span", {}, gameLabel(role.game), h("strong", {}, name)),
      muted([role.region_name || role.region, `UID ${role.game_uid}`].filter(Boolean).join(" · ")),
      h("span", { class: "role-status", "data-claimed": signed(role, overview.today) },
        statusText(role, overview.today),
        role.status?.today?.startsWith(overview.year_month) && muted(` · 本月 ${role.status.total_sign_day} 天`)));
    const sign = h("button", { class: "button", "aria-label": `为${name}签到`, onclick: () => {
      showCalendar(role);
      return execute(id, role);
    } });
    rows.push({ role, checkbox, pick, sign });
    const warning = failures.get(id) || (role.status?.error_day === overview.today && role.status.last_result);
    return h("article", { class: "checkin-role" }, checkbox, pick, sign,
      warning && h("p", { class: "checkin-warning selectable" }, icon("alert"), warning));
  }

  function render() {
    rows.length = 0;
    const { roles } = overview;
    if (!roles.length) {
      element.replaceChildren(notice("暂无可签到的角色", "请扫码登录已绑定原神或星穹铁道国服角色的米游社账号。",
        h("button", { class: "button primary", onclick: login }, "扫码登录")));
      return;
    }
    const groups = Map.groupBy(roles, (role) => role.mhy_uid);
    list.replaceChildren(...Array.from(groups, ([uid, group]) => {
      const { account_note, account_name } = group[0];
      const title = [account_note, account_name].filter(Boolean).join(" · ") || "米游社账号";
      return h("section", {}, h("h3", { title }, icon("account"), h("strong", {}, title),
        muted(`通行证 ${uid}`)), group.map(roleRow));
    }));
    element.replaceChildren(sidebar, detail);
    showCalendar(roles.find((role) => key(role) === active) ?? roles.find((role) => role.selected) ?? roles[0]);
  }

  // 托盘驻留跨日或休眠恢复时只重新读取本地数据，不触发联网或再次启动签到。
  function checkDay() {
    if (!element.hidden && overview && beijingDay(Date.now()) !== overview.today) return load();
  }

  async function read() {
    try {
      const next = await backend.getCheckinOverview();
      if (overview && overview.today !== next.today) failures.clear();
      awardErrors = next.award_errors ?? (overview?.year_month === next.year_month ? awardErrors : {});
      overview = next;
      clearTimeout(midnightTimer);
      const midnight = Date.parse(overview.today + "T00:00:00+08:00") + 86400_000;
      midnightTimer = setTimeout(checkDay, Math.max(1000, midnight - Date.now()));
      render();
    } catch (err) {
      overview = null;
      rows.length = 0;
      element.replaceChildren(notice("读取签到数据失败", err.message,
        h("button", { class: "button", onclick: load }, "重新读取")));
    }
  }

  async function load() {
    // 启动偏好尚未返回时就打开页面，不能让一次本地读取抢占自动签到。
    if (startupSettings) await startupSettings;
    if (busy === "startup" && !overview) element.replaceChildren(notice("正在自动签到…"));
    if (busy) return;
    setBusy("load");
    element.replaceChildren(notice("正在读取签到数据…"));
    try {
      await read();
    } finally {
      setBusy("");
    }
  }

  function select(checked, changed) {
    const selected = overview.roles.filter((role) => (!changed || role === changed) ? checked : role.selected);
    return save({ checkin_targets: selected.map(target) });
  }

  async function save(changes) {
    if (busy || scheduling) return;
    setBusy("save");
    try {
      await backend.setCheckinPreferences(changes);
      if (changes.checkin_targets) {
        const chosen = new Set(changes.checkin_targets.map(key));
        for (const role of overview.roles) role.selected = chosen.has(key(role));
      } else {
        Object.assign(overview, changes);
      }
    } catch (err) {
      toast(err.message || "签到设置保存失败", { error: true });
    } finally {
      setBusy("");
    }
  }

  function announce(results, refreshing) {
    const failed = results.filter((item) => item.status === "failed");
    for (const item of results) {
      if (item.status === "failed") failures.set(key(item), item.message);
      else failures.delete(key(item));
    }
    const lines = [];
    if (refreshing) {
      lines.push(`已刷新 ${results.length - failed.length} 个角色`);
      for (const [game, message] of Object.entries(awardErrors)) lines.push(`${GAMES[game].name} · ${message}`);
    } else {
      const signedCount = results.filter((item) => item.status === "signed").length;
      const already = results.filter((item) => item.status === "already_signed").length;
      const summary = [signedCount && `签到成功 ${signedCount} 个`, already && `今日已签 ${already} 个`];
      if (signedCount || already) lines.push(summary.filter(Boolean).join(" · "));
    }
    if (failed.length) {
      const risk = failed.find((item) => item.code === "VERIFICATION_REQUIRED");
      lines.push(`${failed.length} 个角色失败 · ${(risk || failed[0]).message}`);
    }
    if (lines.length) toast(lines, {
      error: !!failed.length || (refreshing && !!Object.keys(awardErrors).length),
      action: element.hidden && { label: "查看签到", run: open },
    });
  }

  async function execute(kind, role) {
    if (busy || scheduling) return;
    setBusy(kind);
    try {
      if (kind === "refresh") {
        const report = await backend.refreshCheckinStatus();
        awardErrors = report.award_errors;
        announce(report.results, true);
      } else {
        const results = await backend.runCheckin(role ? target(role) : null, kind === "startup");
        announce(results, false);
      }
    } catch (err) {
      toast(err.message || "签到操作失败，请先确认签到状态", { error: true });
    } finally {
      if (!element.hidden) await read();
      setBusy("");
    }
  }

  async function onStartup(preferences) {
    if (startupSettings) return;
    startupSettings = Promise.resolve(preferences).catch(() => null);
    const info = await startupSettings;
    if (info?.auto_checkin_on_startup && info.checkin_targets?.length) await execute("startup");
  }

  function scheduledStart() {
    scheduling = true;
    controls();
    busyChanged();
  }

  function scheduledFinish({ Ok, Err }) {
    scheduling = false;
    if (Err) toast(Err, { error: true });
    else announce(Ok, false);
    reloadPending = true;
    setBusy(busy);
  }

  return { element, actions, load, checkDay, onStartup, scheduledStart, scheduledFinish,
    get busy() { return !!busy || scheduling; } };
}
