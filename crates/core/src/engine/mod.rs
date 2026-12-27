//! 快照转换、`build_hash` 计算与 Diff 对比，由快照生成的角色列表与 AI 上下文，以及抽卡统计。
//!
//! 全部是纯函数：不访问网络与数据库，也不读取系统时间，可以完全离线测试。

mod ai_context;
mod diff;
mod gacha;
mod genshin;
mod hash;
mod raw;
mod roster;
#[cfg(test)]
pub(crate) mod samples;
mod starrail;

pub use ai_context::{ai_context, format_ai_context_lines};
pub use diff::{carry_over, diff};
pub use gacha::{
    GachaPool, five_star_weapon_names, normalize_pool, summarize_five_star_entries, summarize_gacha,
};
pub use genshin::convert_genshin;
pub use hash::build_hash;
pub(crate) use roster::equip_crit_score;
pub use roster::{CharacterSummary, SetCount, roster};
pub use starrail::convert_starrail;
