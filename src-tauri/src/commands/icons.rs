//! 同步成功之后补齐本地缺少的图片，以及按名称查找图标。
//!
//! 图片只影响展示：这里的失败只记录日志，不会让已经成功的同步变成失败。

use std::collections::{BTreeSet, HashMap};

use hoyo_box_core::{
    db::DbError,
    engine::five_star_weapon_names,
    models::{AccountSnapshot, GachaData, Game, ItemIcon},
};

use crate::{
    error::CommandResult,
    state::{AppState, local_gacha_uid},
};

/// 角色同步之后调用：补齐最新快照中的头像，以及装备着的武器 / 光锥的图标。
pub(super) async fn cache_box_icons(state: &AppState, game: Game) {
    // 数据已经保存，读取失败也不算同步失败。
    if let Ok(Some(snapshot)) = state.latest_snapshot(game) {
        let icons = state.avatars.download_missing(&snapshot).await;
        register(state, game, &icons);
    }
}

/// 抽卡同步之后调用：补齐抽到的五星的图标。`returned` 是接口随记录一起返回的图标。
///
/// 快照中的角色已有头像，不再下载。原神的抽卡记录没有图标，抽到过却没有装备的五星武器从公开的
/// 武器图鉴查找；已经都有图标时不会发出请求。
pub(super) async fn cache_gacha_icons(state: &AppState, game: Game, mut returned: Vec<ItemIcon>) {
    cache_box_icons(state, game).await;
    if let Ok(Some(snapshot)) = state.latest_snapshot(game) {
        let owned = char_ids_by_name(&snapshot);
        returned.retain(|item| !owned.contains_key(&item.name));
    }
    let icons = state.avatars.cache_items(game, &returned).await;
    register(state, game, &icons);

    if game == Game::Genshin {
        match missing_genshin_weapons(state) {
            Ok(missing) => {
                let icons = state.avatars.cache_genshin_weapons(&missing).await;
                register(state, game, &icons);
            }
            Err(err) => tracing::warn!(code = err.code(), "查找缺少的武器图标失败：{err}"),
        }
    }
}

fn register(state: &AppState, game: Game, icons: &[(String, u32)]) {
    if let Err(err) = state.with_db(|db| db.upsert_item_icons(game, icons)) {
        tracing::warn!(code = err.code(), "登记图标失败：{err}");
    }
}

/// 抽到过、但本地没有图标的五星武器的名称。
pub(super) fn missing_genshin_weapons(state: &AppState) -> CommandResult<BTreeSet<String>> {
    let game = Game::Genshin;
    let auth = state.auth_status()?;
    let data = state.with_db(|db| match local_gacha_uid(db, &auth, game)? {
        Some(uid) => db.latest_gacha_data(game, &uid),
        None => Ok(None),
    })?;
    let Some((_, GachaData::Records(records))) = data else {
        return Ok(BTreeSet::new());
    };
    let known = weapon_ids_by_name(state, game, state.latest_snapshot(game)?.as_ref())?;
    let has_icon = |name: &str| {
        let id = known.get(name);
        id.is_some_and(|&id| state.avatars.has_item(game, id))
    };
    Ok(five_star_weapon_names(&records)
        .into_iter()
        .filter(|name| !has_icon(name))
        .map(str::to_owned)
        .collect())
}

/// 快照中角色的名称 → ID，用于显示头像。
pub(super) fn char_ids_by_name(snapshot: &AccountSnapshot) -> HashMap<String, u32> {
    let characters = snapshot.characters.values();
    characters
        .map(|character| (character.name.clone(), character.id))
        .collect()
}

/// 武器 / 光锥的名称 → 图标的 ID：已登记的图标，加上快照中装备着的武器 / 光锥。
pub(super) fn weapon_ids_by_name(
    state: &AppState,
    game: Game,
    snapshot: Option<&AccountSnapshot>,
) -> Result<HashMap<String, u32>, DbError> {
    let mut ids = state.with_db(|db| db.item_icon_ids(game))?;
    for weapon in snapshot.into_iter().flat_map(AccountSnapshot::weapons) {
        // 装备着的武器还没有图片时，不能取代已登记的图标。
        if state.avatars.has_item(game, weapon.id) || !ids.contains_key(&weapon.name) {
            ids.insert(weapon.name.clone(), weapon.id);
        }
    }
    Ok(ids)
}
