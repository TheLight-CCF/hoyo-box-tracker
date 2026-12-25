//! 抽卡统计：保底、大小保底与「歪」的判定。

use std::collections::HashMap;

use crate::models::{FiveStarPull, GachaPoolSummary, GachaRecord, Game, gacha_id_order};

/// 共用保底的一组卡池。
#[derive(Debug, PartialEq, Eq)]
pub struct GachaPool {
    pub key: &'static str,
    pub name: &'static str,
    /// 最多多少抽必出五星。
    pub pity_limit: u32,
    /// 是否为 UP 池，即五星可能「歪」。
    pub is_up: bool,
    /// 没有记录时是否仍然展示。
    core: bool,
}

const fn pool(
    key: &'static str,
    name: &'static str,
    pity_limit: u32,
    is_up: bool,
    core: bool,
) -> GachaPool {
    GachaPool {
        key,
        name,
        pity_limit,
        is_up,
        core,
    }
}

const GENSHIN_POOLS: [GachaPool; 4] = [
    pool("301", "角色活动祈愿", 90, true, true),
    pool("302", "武器活动祈愿", 80, true, true),
    pool("200", "常驻祈愿", 90, false, true),
    pool("500", "集录祈愿", 90, false, false),
];

const STARRAIL_POOLS: [GachaPool; 5] = [
    pool("11", "角色活动跃迁", 90, true, true),
    pool("12", "光锥活动跃迁", 80, true, true),
    pool("1", "群星跃迁", 90, false, true),
    pool("21", "联动角色跃迁", 90, true, false),
    pool("22", "联动光锥跃迁", 80, true, false),
];

/// 常驻五星。UP 池中抽到它们就是「歪」了；接口不返回当期 UP，只能以此判断。
///
/// 角色与武器 / 光锥不会重名，因此合在一起。游戏新增常驻五星后需要更新。
const GENSHIN_STANDARD: [&str; 18] = [
    // 角色
    "琴",
    "迪卢克",
    "七七",
    "莫娜",
    "刻晴",
    "提纳里",
    "迪希雅",
    "梦见月瑞希",
    // 武器
    "阿莫斯之弓",
    "天空之翼",
    "四风原典",
    "天空之卷",
    "和璞鸢",
    "天空之脊",
    "狼的末路",
    "天空之傲",
    "天空之刃",
    "风鹰剑",
];

const STARRAIL_STANDARD: [&str; 14] = [
    // 角色
    "姬子",
    "瓦尔特",
    "布洛妮娅",
    "杰帕德",
    "克拉拉",
    "彦卿",
    "白露",
    // 光锥
    "银河铁道之夜",
    "无可取代的东西",
    "但战斗还未结束",
    "以世界之名",
    "制胜的瞬间",
    "如泥酣眠",
    "时节不居",
];

fn pools(game: Game) -> &'static [GachaPool] {
    match game {
        Game::Genshin => &GENSHIN_POOLS,
        Game::StarRail => &STARRAIL_POOLS,
    }
}

fn is_standard(game: Game, name: &str) -> bool {
    match game {
        Game::Genshin => GENSHIN_STANDARD.contains(&name),
        Game::StarRail => STARRAIL_STANDARD.contains(&name),
    }
}

/// 接口的 `gacha_type` 所属的卡池；未知的类型返回 `None`。
pub fn normalize_pool(game: Game, gacha_type: &str) -> Option<&'static GachaPool> {
    let key = match (game, gacha_type) {
        // 两个角色活动祈愿同时开放，共用保底。
        (Game::Genshin, "400") => "301",
        _ => gacha_type,
    };
    pools(game).iter().find(|pool| pool.key == key)
}

/// 按卡池统计抽卡记录，`records` 的顺序不限。
///
/// 三个主要卡池始终列出，其余的只在有记录时列出。`char_ids_by_name` 是本地已有角色的
/// 名称 → ID，用于显示头像。
pub fn summarize_gacha(
    game: Game,
    records: &[GachaRecord],
    char_ids_by_name: &HashMap<String, u32>,
) -> Vec<GachaPoolSummary> {
    let pool_of = |record: &GachaRecord| {
        normalize_pool(game, &record.gacha_type)
            .or_else(|| normalize_pool(game, &record.pool_key))
            .map(|pool| pool.key)
    };
    pools(game)
        .iter()
        .filter_map(|pool| {
            let mut own: Vec<_> = records
                .iter()
                .filter(|record| pool_of(record) == Some(pool.key))
                .collect();
            own.sort_by_key(|record| gacha_id_order(&record.id));
            (pool.core || !own.is_empty())
                .then(|| summarize_pool(game, pool, &own, char_ids_by_name))
        })
        .collect()
}

/// `records` 须由旧到新排列。
fn summarize_pool(
    game: Game,
    pool: &GachaPool,
    records: &[&GachaRecord],
    char_ids_by_name: &HashMap<String, u32>,
) -> GachaPoolSummary {
    let mut total_pulls = 0;
    let mut pity = 0;
    let mut guaranteed = false;
    // 小保底的次数，以及其中没有歪的次数。
    let (mut attempts, mut wins) = (0_u32, 0_u32);
    let mut five_stars = Vec::new();
    for record in records {
        total_pulls += 1;
        pity += 1;
        if record.rank_type != "5" {
            continue;
        }
        let is_off_banner = pool.is_up && is_standard(game, &record.name);
        if pool.is_up && !guaranteed {
            attempts += 1;
            wins += u32::from(!is_off_banner);
        }
        five_stars.push(FiveStarPull {
            id: record.id.clone(),
            name: record.name.clone(),
            item_type: record.item_type.clone(),
            time: record.time.clone(),
            pity,
            is_off_banner,
            is_guaranteed: guaranteed,
            character_id: char_ids_by_name.get(&record.name).copied(),
        });
        pity = 0;
        guaranteed = is_off_banner;
    }
    five_stars.reverse();

    let five_star_count = u32::try_from(five_stars.len()).unwrap_or(u32::MAX);
    GachaPoolSummary {
        pool_key: pool.key.to_owned(),
        name: pool.name.to_owned(),
        pity_limit: pool.pity_limit,
        total_pulls,
        current_pity: pity,
        five_star_count,
        avg_pulls: (five_star_count > 0)
            .then(|| f64::from(total_pulls - pity) / f64::from(five_star_count)),
        is_up_pool: pool.is_up,
        win_rate: (attempts > 0).then(|| f64::from(wins) / f64::from(attempts) * 100.0),
        five_stars,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 逐次生成记录，流水号依次递增。
    struct Puller {
        game: Game,
        records: Vec<GachaRecord>,
    }

    impl Puller {
        fn new(game: Game) -> Self {
            Self {
                game,
                records: Vec::new(),
            }
        }

        fn pull(&mut self, gacha_type: &str, name: &str, rank: &str) {
            // 从 998 开始，途中位数会增加：按文本排序就会出错。
            let id = (998 + self.records.len()).to_string();
            self.records.push(GachaRecord {
                time: format!("time-{id}"),
                id,
                game: self.game,
                uid: "100000001".to_owned(),
                gacha_type: gacha_type.to_owned(),
                pool_key: gacha_type.to_owned(),
                item_id: String::new(),
                name: name.to_owned(),
                item_type: "角色".to_owned(),
                rank_type: rank.to_owned(),
            });
        }

        /// 先垫 `pity - 1` 抽，再抽到五星。
        fn five_star(&mut self, gacha_type: &str, name: &str, pity: u32) {
            self.miss(gacha_type, pity - 1);
            self.pull(gacha_type, name, "5");
        }

        fn miss(&mut self, gacha_type: &str, count: u32) {
            for index in 0..count {
                let rank = if index % 10 == 9 { "4" } else { "3" };
                self.pull(gacha_type, "杂物", rank);
            }
        }

        fn summary(&self) -> Vec<GachaPoolSummary> {
            summarize_gacha(self.game, &self.records, &HashMap::new())
        }
    }

    fn find<'a>(pools: &'a [GachaPoolSummary], key: &str) -> &'a GachaPoolSummary {
        pools.iter().find(|pool| pool.pool_key == key).unwrap()
    }

    fn keys(pools: &[GachaPoolSummary]) -> Vec<&str> {
        pools.iter().map(|pool| pool.pool_key.as_str()).collect()
    }

    /// 每个五星的 `(名称, 抽数, 是否歪, 是否大保底)`。
    fn pulls(pool: &GachaPoolSummary) -> Vec<(&str, u32, bool, bool)> {
        pool.five_stars
            .iter()
            .map(|pull| {
                (
                    pull.name.as_str(),
                    pull.pity,
                    pull.is_off_banner,
                    pull.is_guaranteed,
                )
            })
            .collect()
    }

    #[test]
    fn pools_match_the_published_rules() {
        for (game, gacha_type, key, name, pity_limit, is_up) in [
            (Game::Genshin, "301", "301", "角色活动祈愿", 90, true),
            (Game::Genshin, "400", "301", "角色活动祈愿", 90, true),
            (Game::Genshin, "302", "302", "武器活动祈愿", 80, true),
            (Game::Genshin, "200", "200", "常驻祈愿", 90, false),
            (Game::Genshin, "500", "500", "集录祈愿", 90, false),
            (Game::StarRail, "11", "11", "角色活动跃迁", 90, true),
            (Game::StarRail, "12", "12", "光锥活动跃迁", 80, true),
            (Game::StarRail, "1", "1", "群星跃迁", 90, false),
            (Game::StarRail, "21", "21", "联动角色跃迁", 90, true),
            (Game::StarRail, "22", "22", "联动光锥跃迁", 80, true),
        ] {
            let pool = normalize_pool(game, gacha_type).unwrap();
            assert_eq!(
                (pool.key, pool.name, pool.pity_limit, pool.is_up),
                (key, name, pity_limit, is_up)
            );
        }
        assert_eq!(normalize_pool(Game::Genshin, "11"), None);
        assert_eq!(normalize_pool(Game::StarRail, "400"), None);
    }

    #[test]
    fn both_character_banners_share_one_pity() {
        let mut puller = Puller::new(Game::Genshin);
        puller.miss("301", 30);
        puller.miss("400", 20);
        puller.five_star("301", "芙宁娜", 10);
        puller.miss("400", 7);
        // 其他卡池的记录穿插其间，不影响保底。
        puller.miss("302", 5);
        puller.miss("301", 1);

        let pools = puller.summary();
        let pool = find(&pools, "301");
        assert_eq!(pulls(pool), [("芙宁娜", 60, false, false)]);
        assert_eq!((pool.total_pulls, pool.current_pity), (68, 8));
        assert_eq!(pool.avg_pulls, Some(60.0));
        assert_eq!(find(&pools, "302").current_pity, 5);
    }

    #[test]
    fn losing_guarantees_the_next_one_which_does_not_count_towards_win_rate() {
        let mut puller = Puller::new(Game::Genshin);
        puller.five_star("301", "芙宁娜", 70); // 小保底，没歪
        puller.five_star("301", "刻晴", 80); // 小保底，歪
        puller.five_star("400", "那维莱特", 60); // 大保底
        puller.five_star("301", "七七", 75); // 小保底，歪
        puller.five_star("301", "玛薇卡", 15); // 大保底
        puller.miss("301", 12);

        let pools = puller.summary();
        let pool = find(&pools, "301");
        assert_eq!(
            pulls(pool),
            [
                ("玛薇卡", 15, false, true),
                ("七七", 75, true, false),
                ("那维莱特", 60, false, true),
                ("刻晴", 80, true, false),
                ("芙宁娜", 70, false, false),
            ],
            "由新到旧"
        );
        assert_eq!((pool.total_pulls, pool.current_pity), (312, 12));
        assert_eq!(pool.five_star_count, 5);
        assert_eq!(pool.avg_pulls, Some(60.0), "不含已垫的抽数");
        // 三次小保底只有一次没歪，两次大保底不计。
        let win_rate = pool.win_rate.unwrap();
        assert!((win_rate - 100.0 / 3.0).abs() < 1e-9, "{win_rate}");
    }

    #[test]
    fn weapon_and_light_cone_pools_have_a_lower_limit() {
        let mut genshin = Puller::new(Game::Genshin);
        genshin.five_star("302", "天空之翼", 77);
        genshin.five_star("302", "静水流涌之辉", 80);
        let pools = genshin.summary();
        let pool = find(&pools, "302");
        assert_eq!(pool.pity_limit, 80);
        assert_eq!(
            pulls(pool),
            [
                ("静水流涌之辉", 80, false, true),
                ("天空之翼", 77, true, false)
            ]
        );
        assert_eq!(pool.win_rate, Some(0.0));

        let mut starrail = Puller::new(Game::StarRail);
        starrail.five_star("12", "梦应归于何处", 66);
        starrail.five_star("12", "如泥酣眠", 3);
        let pools = starrail.summary();
        let pool = find(&pools, "12");
        assert_eq!(pool.pity_limit, 80);
        assert_eq!(
            pulls(pool),
            [
                ("如泥酣眠", 3, true, false),
                ("梦应归于何处", 66, false, false)
            ]
        );
        assert_eq!(pool.win_rate, Some(50.0));
    }

    #[test]
    fn standard_pools_never_lose() {
        for (game, gacha_type, names) in [
            (Game::Genshin, "200", ["刻晴", "天空之刃"]),
            (Game::Genshin, "500", ["琴", "风鹰剑"]),
            (Game::StarRail, "1", ["姬子", "时节不居"]),
        ] {
            let mut puller = Puller::new(game);
            for name in names {
                puller.five_star(gacha_type, name, 50);
            }
            let pools = puller.summary();
            let pool = find(&pools, gacha_type);
            assert!(!pool.is_up_pool);
            assert_eq!(pool.win_rate, None);
            assert_eq!(
                pulls(pool),
                [(names[1], 50, false, false), (names[0], 50, false, false)]
            );
        }
    }

    #[test]
    fn standard_lists_belong_to_their_own_game() {
        let mut puller = Puller::new(Game::StarRail);
        // 联动池同样会歪；另一款游戏的常驻角色不算。
        puller.five_star("21", "布洛妮娅", 40);
        puller.five_star("21", "刻晴", 10);
        let pools = puller.summary();
        assert_eq!(
            pulls(find(&pools, "21")),
            [("刻晴", 10, false, true), ("布洛妮娅", 40, true, false)]
        );
    }

    #[test]
    fn optional_pools_appear_only_with_records() {
        assert_eq!(
            keys(&Puller::new(Game::Genshin).summary()),
            ["301", "302", "200"]
        );
        let mut puller = Puller::new(Game::StarRail);
        assert_eq!(keys(&puller.summary()), ["11", "12", "1"]);
        puller.miss("22", 1);
        puller.miss("999", 1); // 未知的卡池
        assert_eq!(keys(&puller.summary()), ["11", "12", "1", "22"]);
    }

    #[test]
    fn empty_pool_has_no_averages() {
        for pool in Puller::new(Game::Genshin).summary() {
            assert_eq!(
                (pool.total_pulls, pool.current_pity, pool.five_star_count),
                (0, 0, 0)
            );
            assert_eq!((pool.avg_pulls, pool.win_rate), (None, None));
            assert!(pool.five_stars.is_empty());
        }
    }

    /// 流水号的位数会增加，须按数值而不是文本排序；接口由新到旧返回，与统计的方向相反。
    #[test]
    fn records_are_sorted_by_numeric_id() {
        let mut puller = Puller::new(Game::Genshin);
        puller.miss("301", 1); // 998
        puller.pull("301", "刻晴", "5"); // 999
        puller.pull("301", "芙宁娜", "5"); // 1000
        puller.miss("301", 1); // 1001
        puller.records.reverse();
        let pools = puller.summary();
        let pool = find(&pools, "301");
        assert_eq!(
            pulls(pool),
            [("芙宁娜", 1, false, true), ("刻晴", 2, true, false)]
        );
        assert_eq!(pool.current_pity, 1);
        assert_eq!(pool.five_stars[0].time, "time-1000");
    }

    #[test]
    fn known_characters_carry_their_id() {
        let mut puller = Puller::new(Game::Genshin);
        puller.pull("301", "芙宁娜", "5");
        puller.pull("301", "未拥有的角色", "5");
        let ids = HashMap::from([("芙宁娜".to_owned(), 10_000_089)]);
        let pools = summarize_gacha(Game::Genshin, &puller.records, &ids);
        let ids: Vec<_> = find(&pools, "301")
            .five_stars
            .iter()
            .map(|pull| pull.character_id)
            .collect();
        assert_eq!(ids, [None, Some(10_000_089)]);
    }
}
