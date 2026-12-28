//! 测试构建中替代全部签到接口，未提供的应答直接令测试失败。
use std::{collections::VecDeque, sync::Mutex};

use super::*;
use crate::state::lock;

#[derive(Default)]
pub(in crate::commands) struct Api {
    pub date: Mutex<Option<Date>>,
    pub icons: Mutex<Vec<Game>>,
    pub calls: Mutex<Vec<String>>,
    pub homes: Mutex<VecDeque<Result<CheckinHome, FetchError>>>,
    pub infos: Mutex<VecDeque<Result<CheckinInfo, FetchError>>>,
    pub signs: Mutex<VecDeque<Result<CheckinOutcome, FetchError>>>,
}

impl Api {
    pub(in crate::commands) fn today(&self) -> Date {
        lock(&self.date)
            .unwrap_or_else(|| Date::from_calendar_date(2026, time::Month::December, 31).unwrap())
    }

    pub(super) async fn cache_icons(&self, _: &AppState, game: Game, _: &[CheckinAward]) {
        lock(&self.icons).push(game);
    }

    pub(super) async fn interval(&self) {
        lock(&self.calls).push("间隔".into());
    }

    pub(super) async fn ensure_device(
        &self,
        _: &AppState,
        config: &mut AppConfig,
    ) -> Result<(), AuthError> {
        let uid = config.device_account.as_deref().unwrap();
        lock(&self.calls).push(format!("设备 {uid}"));
        config.device_id = Some(format!("id-{uid}"));
        config.device_fp = Some(format!("fp-{uid}"));
        Ok(())
    }

    pub(super) async fn home(&self, game: Game) -> Result<CheckinHome, FetchError> {
        lock(&self.calls).push(format!("home {}", game.as_str()));
        lock(&self.homes).pop_front().unwrap()
    }

    pub(super) async fn info(
        &self,
        config: &AppConfig,
        role: &Role,
    ) -> Result<CheckinInfo, FetchError> {
        assert_eq!(config.device_account.as_ref(), Some(&role.target.mhy_uid));
        lock(&self.calls).push(format!("info {} {}", role.region, role.target.game_uid));
        lock(&self.infos).pop_front().unwrap()
    }

    pub(super) async fn sign(
        &self,
        config: &AppConfig,
        role: &Role,
    ) -> Result<CheckinOutcome, FetchError> {
        let uid = &role.target.mhy_uid;
        assert_eq!(config.device_id, Some(format!("id-{uid}")));
        assert_eq!(config.device_fp, Some(format!("fp-{uid}")));
        lock(&self.calls).push(format!("sign {}", role.target.game_uid));
        lock(&self.signs).pop_front().unwrap()
    }
}
