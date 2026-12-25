//! 抽卡统计：保底、大小保底与「歪」的判定。

use std::collections::{BTreeSet, HashMap};

use crate::models::{
    FiveStarPull, GachaFiveStarEntry, GachaPoolPity, GachaPoolSummary, GachaRecord, Game,
    gacha_id_order,
};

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

/// 常驻五星。UP 池中抽到它们就是「歪」了；逐条的抽卡记录不含当期 UP，只能以此判断。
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
/// 三个主要卡池始终列出，其余的只在有记录时列出。`char_ids_by_name` 与 `weapon_ids_by_name` 分别是
/// 本地已有的角色，以及有图标的武器 / 光锥的名称 → ID，用于显示头像与图标。
pub fn summarize_gacha(
    game: Game,
    records: &[GachaRecord],
    char_ids_by_name: &HashMap<String, u32>,
    weapon_ids_by_name: &HashMap<String, u32>,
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
            (pool.core || !own.is_empty()).then(|| {
                let (five_stars, current_pity) = count_pulls(game, pool, &own);
                summarize_pool(
                    pool,
                    &five_stars,
                    current_pity,
                    char_ids_by_name,
                    weapon_ids_by_name,
                )
            })
        })
        .collect()
}

/// 按卡池汇总米游社统计好的五星，`entries` 的顺序不限。结果与 [`summarize_gacha`] 的含义相同，只是
/// 没有抽取时间。
///
/// 是否「歪」以官方的 `is_up` 为准，不使用本地的常驻名单：星铁可以自选歪的角色。
pub fn summarize_five_star_entries(
    game: Game,
    pities: &[GachaPoolPity],
    entries: &[GachaFiveStarEntry],
    char_ids_by_name: &HashMap<String, u32>,
    weapon_ids_by_name: &HashMap<String, u32>,
) -> Vec<GachaPoolSummary> {
    pools(game)
        .iter()
        .filter_map(|pool| {
            let mut five_stars: Vec<_> = entries
                .iter()
                .filter(|entry| entry.pool_key == pool.key)
                .map(|entry| FiveStar {
                    id: &entry.id,
                    name: &entry.name,
                    item_type: &entry.item_type,
                    time: "",
                    pity: entry.pity,
                    is_off_banner: pool.is_up && !entry.is_up,
                })
                .collect();
            five_stars.sort_by_key(|five_star| gacha_id_order(five_star.id));
            let current_pity = pities
                .iter()
                .find(|pity| pity.pool_key == pool.key)
                .map_or(0, |pity| pity.current_pity);
            (pool.core || current_pity > 0 || !five_stars.is_empty()).then(|| {
                summarize_pool(
                    pool,
                    &five_stars,
                    current_pity,
                    char_ids_by_name,
                    weapon_ids_by_name,
                )
            })
        })
        .collect()
}

/// 抽到过的五星武器的名称，不含重复。只适用于《原神》的逐条记录。
pub fn five_star_weapon_names(records: &[GachaRecord]) -> BTreeSet<&str> {
    records
        .iter()
        .filter(|record| record.rank_type == "5" && record.item_type == "武器")
        .map(|record| record.name.as_str())
        .collect()
}

/// 一次五星，尚未判定是大保底还是小保底。
struct FiveStar<'a> {
    id: &'a str,
    name: &'a str,
    item_type: &'a str,
    time: &'a str,
    pity: u32,
    is_off_banner: bool,
}

/// 逐条累计抽数，返回其中的五星，以及最近一个五星之后的抽数。`records` 须由旧到新排列。
fn count_pulls<'a>(
    game: Game,
    pool: &GachaPool,
    records: &[&'a GachaRecord],
) -> (Vec<FiveStar<'a>>, u32) {
    let mut pity = 0;
    let mut five_stars = Vec::new();
    for record in records {
        pity += 1;
        if record.rank_type != "5" {
            continue;
        }
        five_stars.push(FiveStar {
            id: &record.id,
            name: &record.name,
            item_type: &record.item_type,
            time: &record.time,
            pity,
            is_off_banner: pool.is_up && is_standard(game, &record.name),
        });
        pity = 0;
    }
    (five_stars, pity)
}

/// 判定大小保底并汇总。`five_stars` 须由旧到新排列。
fn summarize_pool(
    pool: &GachaPool,
    five_stars: &[FiveStar],
    current_pity: u32,
    char_ids_by_name: &HashMap<String, u32>,
    weapon_ids_by_name: &HashMap<String, u32>,
) -> GachaPoolSummary {
    // 已经换来五星的抽数。
    let mut spent = 0_u32;
    let mut guaranteed = false;
    // 小保底的次数，以及其中没有歪的次数。
    let (mut attempts, mut wins) = (0_u32, 0_u32);
    let mut pulls = Vec::with_capacity(five_stars.len());
    for five_star in five_stars {
        spent = spent.saturating_add(five_star.pity);
        if pool.is_up && !guaranteed {
            attempts += 1;
            wins += u32::from(!five_star.is_off_banner);
        }
        let character_id = char_ids_by_name.get(five_star.name).copied();
        let weapon_id = match character_id {
            Some(_) => None,
            None => weapon_ids_by_name.get(five_star.name).copied(),
        };
        pulls.push(FiveStarPull {
            id: five_star.id.to_owned(),
            name: five_star.name.to_owned(),
            item_type: five_star.item_type.to_owned(),
            time: five_star.time.to_owned(),
            pity: five_star.pity,
            is_off_banner: five_star.is_off_banner,
            is_guaranteed: guaranteed,
            character_id,
            weapon_id,
        });
        guaranteed = five_star.is_off_banner;
    }
    pulls.reverse();

    let five_star_count = u32::try_from(pulls.len()).unwrap_or(u32::MAX);
    GachaPoolSummary {
        pool_key: pool.key.to_owned(),
        name: pool.name.to_owned(),
        pity_limit: pool.pity_limit,
        total_pulls: spent.saturating_add(current_pity),
        current_pity,
        five_star_count,
        avg_pulls: (five_star_count > 0).then(|| f64::from(spent) / f64::from(five_star_count)),
        is_up_pool: pool.is_up,
        win_rate: (attempts > 0).then(|| f64::from(wins) / f64::from(attempts) * 100.0),
        five_stars: pulls,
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
            summarize_gacha(self.game, &self.records, &HashMap::new(), &HashMap::new())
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

    /// 每个五星的 `(角色 ID, 图标 ID)`。
    fn pull_ids(pool: &GachaPoolSummary) -> Vec<(Option<u32>, Option<u32>)> {
        let pulls = pool.five_stars.iter();
        pulls
            .map(|pull| (pull.character_id, pull.weapon_id))
            .collect()
    }

    fn known(ids: &[(&str, u32)]) -> HashMap<String, u32> {
        let ids = ids.iter().map(|(name, id)| ((*name).to_owned(), *id));
        ids.collect()
    }

    #[test]
    fn known_characters_and_weapons_carry_their_id() {
        let mut puller = Puller::new(Game::Genshin);
        for name in ["芙宁娜", "静水流涌之辉", "两者都有", "未知"] {
            puller.pull("301", name, "5");
        }
        let characters = known(&[("芙宁娜", 10_000_089), ("两者都有", 1)]);
        let weapons = known(&[("静水流涌之辉", 11_513), ("两者都有", 2)]);
        let pools = summarize_gacha(Game::Genshin, &puller.records, &characters, &weapons);
        assert_eq!(
            pull_ids(find(&pools, "301")),
            [
                (None, None),
                (Some(1), None),
                (None, Some(11_513)),
                (Some(10_000_089), None),
            ],
            "角色头像优先"
        );
    }

    #[test]
    fn only_five_star_weapons_are_listed_and_never_twice() {
        let mut puller = Puller::new(Game::Genshin);
        puller.pull("301", "芙宁娜", "5");
        for (name, rank) in [
            ("天空之翼", "5"),
            ("西风剑", "4"),
            ("风鹰剑", "5"),
            ("天空之翼", "5"),
        ] {
            puller.pull("302", name, rank);
            puller.records.last_mut().unwrap().item_type = "武器".to_owned();
        }
        let names = five_star_weapon_names(&puller.records);
        assert_eq!(names, BTreeSet::from(["天空之翼", "风鹰剑"]));
    }

    fn entry(id: u32, pool_key: &str, name: &str, pity: u32, is_up: bool) -> GachaFiveStarEntry {
        GachaFiveStarEntry {
            id: id.to_string(),
            pool_key: pool_key.to_owned(),
            name: name.to_owned(),
            item_type: "角色".to_owned(),
            pity,
            is_up,
        }
    }

    fn pity(pool_key: &str, current_pity: u32) -> GachaPoolPity {
        GachaPoolPity {
            pool_key: pool_key.to_owned(),
            current_pity,
        }
    }

    fn summarize_entries(
        pities: &[GachaPoolPity],
        entries: &[GachaFiveStarEntry],
    ) -> Vec<GachaPoolSummary> {
        let none = HashMap::new();
        summarize_five_star_entries(Game::StarRail, pities, entries, &none, &none)
    }

    /// 自选歪的角色之后，本地的常驻名单已不足以判断，名字也可能与名单相反。
    #[test]
    fn official_flag_decides_whether_an_entry_is_off_banner() {
        // 接口由新到旧返回，途中流水号的位数会变化。
        let entries = [
            entry(1002, "11", "黄泉", 15, true),     // 大保底
            entry(1001, "11", "流萤", 75, false),    // 小保底，歪了自选的角色
            entry(1000, "11", "知更鸟", 60, true),   // 大保底
            entry(999, "11", "布洛妮娅", 80, false), // 小保底，歪
            entry(998, "11", "姬子", 70, true),      // 小保底，没歪
        ];
        let pools = summarize_entries(&[pity("11", 12)], &entries);
        let pool = find(&pools, "11");
        assert_eq!(
            pulls(pool),
            [
                ("黄泉", 15, false, true),
                ("流萤", 75, true, false),
                ("知更鸟", 60, false, true),
                ("布洛妮娅", 80, true, false),
                ("姬子", 70, false, false),
            ],
            "由新到旧"
        );
        assert_eq!((pool.total_pulls, pool.current_pity), (312, 12));
        assert_eq!(pool.five_star_count, 5);
        assert_eq!(pool.avg_pulls, Some(60.0), "不含已垫的抽数");
        // 三次小保底只有一次没歪，两次大保底不计。
        let win_rate = pool.win_rate.unwrap();
        assert!((win_rate - 100.0 / 3.0).abs() < 1e-9, "{win_rate}");
        assert!(pool.five_stars.iter().all(|pull| pull.time.is_empty()));
    }

    #[test]
    fn entries_of_standard_pools_never_lose() {
        let entries = [
            entry(1, "1", "姬子", 50, false),
            entry(2, "1", "时节不居", 90, false),
        ];
        let pools = summarize_entries(&[pity("1", 3)], &entries);
        let pool = find(&pools, "1");
        assert_eq!(
            pulls(pool),
            [("时节不居", 90, false, false), ("姬子", 50, false, false)]
        );
        assert_eq!((pool.win_rate, pool.avg_pulls), (None, Some(70.0)));
        assert_eq!(pool.total_pulls, 143);
    }

    #[test]
    fn optional_pools_appear_with_entries_or_pity() {
        let shown = |pities: &[GachaPoolPity], entries: &[GachaFiveStarEntry]| {
            let pools = summarize_entries(pities, entries);
            let keys = pools.iter().map(|pool| pool.pool_key.clone());
            keys.collect::<Vec<_>>()
        };
        let none = ["11", "12", "1", "21", "22"].map(|key| pity(key, 0));
        assert_eq!(shown(&none, &[]), ["11", "12", "1"]);
        assert_eq!(shown(&[], &[]), ["11", "12", "1"]);
        assert_eq!(shown(&[pity("22", 1)], &[]), ["11", "12", "1", "22"]);
        let entries = [
            entry(1, "21", "Saber", 9, true),
            entry(2, "99", "未知", 9, true),
        ];
        assert_eq!(shown(&none, &entries), ["11", "12", "1", "21"]);

        let empty = &summarize_entries(&none, &[])[0];
        assert_eq!(
            (empty.total_pulls, empty.avg_pulls, empty.win_rate),
            (0, None, None)
        );
    }

    #[test]
    fn known_items_among_entries_carry_their_id() {
        let characters = known(&[("流萤", 1310)]);
        let weapons = known(&[("梦应归于何处", 23_025)]);
        let entries = [
            entry(1, "11", "流萤", 9, true),
            entry(2, "12", "梦应归于何处", 9, true),
            entry(3, "12", "如泥酣眠", 9, false),
        ];
        let game = Game::StarRail;
        let pools = summarize_five_star_entries(game, &[], &entries, &characters, &weapons);
        assert_eq!(pull_ids(find(&pools, "11")), [(Some(1310), None)]);
        assert_eq!(
            pull_ids(find(&pools, "12")),
            [(None, None), (None, Some(23_025))]
        );
    }

    /// 同样的抽卡历史，两种来源应当得到完全相同的统计，只有时间不同。
    #[test]
    fn both_sources_agree_on_the_same_history() {
        let mut puller = Puller::new(Game::StarRail);
        puller.five_star("11", "流萤", 70);
        puller.five_star("12", "如泥酣眠", 66);
        puller.five_star("11", "姬子", 80);
        puller.miss("1", 30);
        puller.five_star("11", "黄泉", 12);
        puller.five_star("1", "白露", 41);
        puller.five_star("21", "瓦尔特", 3);
        puller.miss("11", 25);
        puller.miss("22", 4);

        let mut expected = puller.summary();
        let mut pities = Vec::new();
        let mut entries = Vec::new();
        for pool in &mut expected {
            pities.push(pity(&pool.pool_key, pool.current_pity));
            for pull in &mut pool.five_stars {
                pull.time.clear();
                entries.push(GachaFiveStarEntry {
                    id: pull.id.clone(),
                    pool_key: pool.pool_key.clone(),
                    name: pull.name.clone(),
                    item_type: pull.item_type.clone(),
                    pity: pull.pity,
                    is_up: pool.is_up_pool && !pull.is_off_banner,
                });
            }
        }
        assert_eq!(keys(&expected), ["11", "12", "1", "21", "22"]);
        assert_eq!(summarize_entries(&pities, &entries), expected);
    }

    /// 抽数由服务器给出，异常大的数值不应使程序崩溃。
    #[test]
    fn absurd_counts_do_not_overflow() {
        let entries = [
            entry(1, "11", "甲", u32::MAX, true),
            entry(2, "11", "乙", u32::MAX, true),
        ];
        let pools = summarize_entries(&[pity("11", u32::MAX)], &entries);
        assert_eq!(pools[0].total_pulls, u32::MAX);
    }
}
