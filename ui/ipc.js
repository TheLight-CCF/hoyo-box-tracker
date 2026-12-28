// 后端命令。失败时抛出结构化错误 `{ code, message, retcode, retry_after_secs }`，其中
// `message` 可以直接展示给用户。
//
// 同步与扫码登录仅由用户触发。版本检查与下载使用独立的无 Cookie 客户端。

const { invoke } = window.__TAURI__.core;

export const syncGame = (game) => invoke("sync_game", { game });
/**
 * `mode` 为 `auto`（先用登录凭证，不可用时改读游戏缓存）、`stoken`（只用登录凭证）或 `cache`；
 * `full` 为 true 时重新拉取官方保留的全部记录，而不只是新增的部分。
 *
 * 返回 `{ source, added, total, synced_at }`。`source` 为 `miyoushe` 时，`added` 是新增的五星数，
 * `total` 是总抽数；其余来源都是记录的条数。
 */
export const syncGacha = (game, mode = "auto", full = false) =>
  invoke("sync_gacha", { game, mode, full });
export const startQrLogin = () => invoke("start_qr_login");
export const cancelQrLogin = (ticket) => invoke("cancel_qr_login", { ticket });
export const pollQrLogin = (ticket) => invoke("poll_qr_login", { ticket });

export const getStatus = () => invoke("get_status");
export const getBox = (game) => invoke("get_box", { game });
export const getCharacterDetail = (game, id) =>
  invoke("get_character_detail", { game, char_id: id });
export const getAvatar = (game, id) => invoke("get_avatar", { game, char_id: id });
/** 武器 / 光锥的图标，`id` 是抽卡统计中的 `weapon_id`。 */
export const getItemIcon = (game, id) => invoke("get_item_icon", { game, item_id: id });
export const getEventCharacters = (game) => invoke("get_event_characters", { game });
export const getEvents = (game, limit, id = null) => invoke("get_events", { game, limit, char_id: id });
export const getEventDiff = (game, id, time) =>
  invoke("get_event_diff", { game, char_id: id, fetched_at: time });
export const getGachaSummary = (game) => invoke("get_gacha_summary", { game });
export const exportAiContext = (game) => invoke("export_ai_context", { game });
export const saveAiContext = (game, defaultName) =>
  invoke("save_ai_context", { game, default_name: defaultName });
export const logout = () => invoke("logout");

export const listAccounts = () => invoke("list_accounts");
export const switchAccount = (uid, game) => invoke("switch_account", { uid, game });
export const setAccountNote = (uid, note) => invoke("set_account_note", { uid, note });
export const removeAccount = (uid) => invoke("remove_account", { uid });
export const getSettings = (includeStats = true) => invoke("get_settings", { includeStats });
export const getCheckinOverview = () => invoke("get_checkin_overview");
export const getCheckinAwardIcon = (game, icon) => invoke("get_checkin_award_icon", { game, icon });
export const setCheckinPreferences = (changes) => invoke("set_checkin_preferences", changes);
export const refreshCheckinStatus = () => invoke("refresh_checkin_status");
export const runCheckin = (target = null, startupOnly = false) =>
  invoke("run_checkin", { target, startup_only: startupOnly });
export const setUpdatePreferences = (changes) => invoke("set_update_preferences", changes);
export const checkForUpdates = () => invoke("check_for_updates");
export const installUpdate = (version) => invoke("install_update", { version });
export const setCloseBehavior = (behavior) => invoke("set_close_behavior", { behavior });
export const openDataDirectory = () => invoke("open_data_directory");
export const clearImageCache = () => invoke("clear_image_cache");

// 直接传 Uint8Array，避免高清图片展开为 JSON 数字数组。
export const saveBoxImage = (game, defaultName, png) =>
  invoke("save_box_image", png, { headers: { "x-game": game, "x-default-name": defaultName } });
export const copyBoxImage = (png) => invoke("copy_box_image", png);
