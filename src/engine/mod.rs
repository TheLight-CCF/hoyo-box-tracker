//! 快照转换、`build_hash` 计算与 Diff 对比。
//!
//! 全部是纯函数：不访问网络与数据库，也不读取系统时间，可以完全离线测试。

mod diff;
mod genshin;
mod hash;
mod raw;
#[cfg(test)]
pub(crate) mod samples;
mod starrail;

pub use diff::{carry_over, diff};
pub use genshin::convert_genshin;
pub use hash::build_hash;
pub use starrail::convert_starrail;
