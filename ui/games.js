// 两款游戏在界面上的全部差异：术语、部位、元素，以及词条的分级与换算。
// 其他模块不直接判断是哪款游戏，只使用这里的数据与函数。
//
// 属性一律以接口的属性 ID 区分：「攻击力」等名称同时用于固定值与百分比，而两款游戏的编号
// 互不相通。

export const GAMES = {
  genshin: {
    name: "原神",
    rank: { name: "命座", unit: "命" },
    weapon: "武器",
    refinement: "精炼",
    talent: "天赋",
    equip: "圣遗物",
    wish: "祈愿",
    elements: {
      Pyro: "火",
      Hydro: "水",
      Anemo: "风",
      Electro: "雷",
      Dendro: "草",
      Cryo: "冰",
      Geo: "岩",
    },
    /** 部位的简称与全称，依次对应 `pos` 1、2、3…… */
    slots: [
      ["花", "生之花"],
      ["羽", "死之羽"],
      ["沙", "时之沙"],
      ["杯", "空之杯"],
      ["头", "理之冠"],
    ],
    /**
     * 装备的分组：`field` 是后端 `BuildDetail` 中的字段，`slots` 是所含的部位。`setTileAfter`
     * 表示在第几件之后插入套装概览，省略时套装显示在标题旁。
     */
    rings: [{ field: "artifacts", title: "圣遗物", slots: [1, 2, 3, 4, 5], setTileAfter: 2 }],
    /** 简称默认取前两字，这里只列出前两字不好辨认的套装，见 `shortSetName`。 */
    setNicknames: {
      被怜爱的少女: "少女",
      昔日宗室之仪: "宗室",
      流浪大地的乐团: "乐团",
      炽烈的炎之魔女: "魔女",
      渡过烈火的贤人: "渡火",
      平息鸣雷的尊者: "平雷",
      悠古的磐岩: "磐岩",
    },
    /** 天赋 / 行迹在 `BuildDetail` 中的字段。 */
    talentField: "talents",
    /** 副词条的三个级别，见 `substatTier`。 */
    substatTiers: [
      [20, 22], // 暴击率、暴击伤害
      [23, 28, 3, 6, 9], // 元素充能效率、元素精通、百分比生命 / 攻击 / 防御
      [2, 5, 8], // 固定生命 / 攻击 / 防御
    ],
    /** 初始词条在接口的 `times` 中计为几次。 */
    initialTimes: 0,
    /** 列表卡片上的关键面板，每行三项。 */
    quickStats: [
      [2000, "生命"],
      [2001, "攻击"],
      [2002, "防御"],
      [20, "暴击"],
      [22, "暴伤"],
      [23, "充能"],
      [28, "精通"],
    ],
    /** 面板的展示顺序，每行三项。 */
    panelOrder: [
      [2000, 2001, 2002], // 生命、攻击、防御
      [20, 22, 23], // 暴击率、暴击伤害、充能
      [28, 30, 40, 41, 42, 43, 44, 45, 46, 26], // 精通、元素伤害、治疗
      [27], // 受治疗加成
    ],
    /** 几乎总是为零的面板属性，为零时不展示。 */
    rareStats: [27],
  },
  starrail: {
    name: "星穹铁道",
    rank: { name: "星魂", unit: "魂" },
    weapon: "光锥",
    refinement: "叠影",
    talent: "行迹",
    equip: "遗器",
    wish: "跃迁",
    elements: {
      physical: "物理",
      fire: "火",
      ice: "冰",
      lightning: "雷",
      wind: "风",
      quantum: "量子",
      imaginary: "虚数",
    },
    slots: [
      ["头", "头部"],
      ["手", "手部"],
      ["躯", "躯干"],
      ["脚", "脚部"],
      ["球", "位面球"],
      ["绳", "连结绳"],
    ],
    rings: [
      { field: "relics", title: "外圈遗器", slots: [1, 2, 3, 4] },
      { field: "ornaments", title: "内圈饰品", slots: [5, 6] },
    ],
    talentField: "traces",
    substatTiers: [
      [52, 53, 51], // 暴击率、暴击伤害、速度
      [59, 56, 57, 54, 32, 33, 34], // 击破、命中、抵抗、充能、百分比生命 / 攻击 / 防御
      [27, 29, 31], // 固定生命 / 攻击 / 防御
    ],
    initialTimes: 1,
    quickStats: [
      [1, "生命"],
      [2, "攻击"],
      [4, "速度"],
      [5, "暴击"],
      [6, "暴伤"],
      [58, "击破"],
      [9, "充能"],
    ],
    panelOrder: [
      [1, 2, 3], // 生命、攻击、防御
      [5, 6, 4], // 暴击率、暴击伤害、速度
      [58, 9, 12, 14, 16, 18, 20, 22, 24], // 击破、充能、属性伤害
      [10, 11, 7], // 命中、抵抗、治疗
      [71], // 欢愉度
    ],
    rareStats: [71],
  },
};

/** 副词条的级别：1 为双暴等核心词条，2 为增益与百分比词条，3 为固定数值；未知属性为 0。 */
export function substatTier(game, stat) {
  return GAMES[game].substatTiers.findIndex((types) => types.includes(stat.property_type)) + 1;
}

/**
 * 副词条被强化过几次，不含初始词条，两款游戏含义一致。
 *
 * 接口的 `times` 并非如此：原神从 0 算起，星铁把初始词条计为 1。
 */
export function upgradeCount(game, stat) {
  if (stat.is_preview) return 0;
  return Math.max(0, (stat.times ?? 0) - GAMES[game].initialTimes);
}

/**
 * 抽到五星所用的抽数是多是少：`lucky`、`normal` 或 `unlucky`。
 *
 * `limit` 是卡池的保底抽数。大约从 `unlucky` 的下限开始，每一抽的概率才会逐渐提高。
 */
export function luckLevel(pity, limit) {
  const [lucky, unlucky] = limit > 80 ? [45, 73] : [40, 64];
  if (pity <= lucky) return "lucky";
  return pity >= unlucky ? "unlucky" : "normal";
}

export function isZero(stat) {
  return parseFloat(stat.value) === 0;
}

/** 按展示顺序排列的面板，未知属性放在最后。 */
export function panelStats(game, panel) {
  const { panelOrder, rareStats } = GAMES[game];
  const order = panelOrder.flat();
  const position = ({ property_type }) => {
    const index = order.indexOf(property_type);
    return index < 0 ? order.length : index;
  };
  return panel
    .filter((stat) => !(rareStats.includes(stat.property_type) && isZero(stat)))
    .sort((a, b) => position(a) - position(b));
}

/** 并列展示多个套装时使用的简称，不超过三个字。星铁的套装名本来就是简短的前缀，保持不变。 */
export function shortSetName(game, name) {
  const { setNicknames } = GAMES[game];
  if (!setNicknames || name.length <= 3) return name;
  return setNicknames[name] ?? name.slice(0, 2);
}

/** 已激活的套装效果件数：3 件只激活 2 件套，5 件只激活 4 件套。 */
export function activePieces(count) {
  return count >= 4 ? 4 : 2;
}
