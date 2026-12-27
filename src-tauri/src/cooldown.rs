//! 同步冷却锁，防止误触造成的重复拉取。只存在于内存中，各游戏互不影响。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use hoyo_box_core::models::Game;

use crate::{
    error::{CommandError, CommandResult},
    state::lock,
};

/// 同一游戏两次成功拉取的最短间隔。
const COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Default)]
enum Slot {
    #[default]
    Ready,
    Syncing,
    CoolingUntil(Instant),
}

type Slots = HashMap<(&'static str, String), Arc<Mutex<Slot>>>;

#[derive(Default)]
pub struct CooldownLock {
    slots: Mutex<Slots>,
}

impl CooldownLock {
    /// 申请同步某款游戏，须在发出任何请求之前调用。正在同步或仍在冷却时拒绝。
    pub fn acquire(&self, game: Game, uid: &str) -> CommandResult<SyncPermit> {
        let slot = self.slot(game, uid);
        let mut current = lock(&slot);
        if let Slot::Syncing = *current {
            return Err(CommandError::SyncInProgress(game));
        }
        let retry_after_secs = remaining_secs(&current);
        if retry_after_secs > 0 {
            return Err(CommandError::Cooldown {
                game,
                retry_after_secs,
            });
        }
        *current = Slot::Syncing;
        drop(current);
        Ok(SyncPermit { slot })
    }

    /// 剩余的冷却秒数，向上取整；不在冷却中时为 0。
    pub fn remaining_secs(&self, game: Game, uid: &str) -> u64 {
        remaining_secs(&lock(&self.slot(game, uid)))
    }

    fn slot(&self, game: Game, uid: &str) -> Arc<Mutex<Slot>> {
        lock(&self.slots)
            .entry((game.as_str(), uid.to_owned()))
            .or_default()
            .clone()
    }
}

fn remaining_secs(slot: &Slot) -> u64 {
    let Slot::CoolingUntil(until) = slot else {
        return 0;
    };
    let remaining = until.saturating_duration_since(Instant::now());
    remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
}

/// 同步许可，持有期间不能再次同步同一游戏。
///
/// 没有调用 [`start_cooldown`](Self::start_cooldown) 就释放，说明拉取失败或中途取消，不进入冷却。
#[must_use]
pub struct SyncPermit {
    slot: Arc<Mutex<Slot>>,
}

impl SyncPermit {
    /// 拉取成功后调用。
    pub fn start_cooldown(self) {
        *lock(&self.slot) = Slot::CoolingUntil(Instant::now() + COOLDOWN);
    }
}

impl Drop for SyncPermit {
    fn drop(&mut self) {
        let mut slot = lock(&self.slot);
        if let Slot::Syncing = *slot {
            *slot = Slot::Ready;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(result: CommandResult<SyncPermit>) -> &'static str {
        result.map_or_else(|err| err.code(), |_| "OK")
    }

    #[test]
    fn cooldown_starts_only_after_a_successful_fetch() {
        let cooldown = CooldownLock::default();
        // 拉取失败：许可直接释放，可以马上重试。
        drop(cooldown.acquire(Game::Genshin, "1").unwrap());
        assert_eq!(cooldown.remaining_secs(Game::Genshin, "1"), 0);

        cooldown.acquire(Game::Genshin, "1").unwrap().start_cooldown();
        assert_eq!(cooldown.remaining_secs(Game::Genshin, "1"), 60);
        let Err(CommandError::Cooldown {
            retry_after_secs, ..
        }) = cooldown.acquire(Game::Genshin, "1")
        else {
            panic!("冷却期间应当拒绝");
        };
        assert_eq!(retry_after_secs, 60);

        assert_eq!(cooldown.remaining_secs(Game::StarRail, "1"), 0);
        assert_eq!(code(cooldown.acquire(Game::StarRail, "1")), "OK");
    }

    #[test]
    fn concurrent_sync_of_the_same_game_is_rejected() {
        let cooldown = CooldownLock::default();
        let permit = cooldown.acquire(Game::Genshin, "1").unwrap();
        assert_eq!(code(cooldown.acquire(Game::Genshin, "1")), "SYNC_IN_PROGRESS");
        assert_eq!(code(cooldown.acquire(Game::StarRail, "1")), "OK");
        drop(permit);
        assert_eq!(code(cooldown.acquire(Game::Genshin, "1")), "OK");
    }

    #[test]
    fn independent_accounts_and_channels() {
        let boxes = CooldownLock::default();
        let gacha = CooldownLock::default();
        let permit = boxes.acquire(Game::Genshin, "a").unwrap();
        assert_eq!(code(boxes.acquire(Game::Genshin, "b")), "OK");
        permit.start_cooldown();
        assert_eq!(boxes.remaining_secs(Game::Genshin, "a"), 60);
        assert_eq!(boxes.remaining_secs(Game::Genshin, "b"), 0);
        assert_eq!(code(gacha.acquire(Game::Genshin, "a")), "OK");
    }

    #[test]
    fn cooldown_expires() {
        let cooldown = CooldownLock::default();
        let expire_in = |duration| {
            *lock(&cooldown.slot(Game::Genshin, "1")) = Slot::CoolingUntil(Instant::now() + duration);
        };
        expire_in(Duration::from_millis(1500));
        assert_eq!(cooldown.remaining_secs(Game::Genshin, "1"), 2, "向上取整");
        assert_eq!(code(cooldown.acquire(Game::Genshin, "1")), "SYNC_COOLDOWN");

        expire_in(Duration::ZERO);
        assert_eq!(cooldown.remaining_secs(Game::Genshin, "1"), 0);
        assert_eq!(code(cooldown.acquire(Game::Genshin, "1")), "OK");
    }
}
