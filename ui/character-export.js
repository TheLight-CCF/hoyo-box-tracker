// 仅绘制抽屉传入的角色快照。两张位图依次从本地缓存读取，用完即释放。
import {
  GAMES, activePieces, critScore, effectiveCount, isEffective, isZero, panelStats,
  shortSetName, totalEffectiveCount, upgradeCount,
} from "./games.js";
import {
  RAIL_ELEMENT, SERIF, circle, diamond, glow, gradient, label, line, polygon,
  readBitmap, renderPng, scallop, shape, sky, sparkle,
} from "./image-export.js";

const WIDTH = 1280;
const HEIGHT = 720;
const GOLD = "#f5d599";
const WHITE = "#f6f8ff";
const MUTED = "#b4c2d6";
const THEMES = {
  genshin: { rail: false, accent: GOLD, edge: "#998665", card: "#19253d", corner: 12, font: SERIF },
  starrail: { rail: true, accent: "#73edff", edge: "#496174", card: "#151e2b", corner: -9 },
};

export function characterFilename(game, id, date) {
  const suffix = /^[0-9]{1,8}$/.test(id) ? "-" + id : "";
  return `hoyo-character-${game}${suffix}-${date.replaceAll("-", "")}.png`;
}

function backdrop(ctx, { rail, accent }, date) {
  sky(ctx, WIDTH, HEIGHT, rail);
  if (rail) {
    glow(ctx, 360, 0, 390, "#407cbc41");
    for (let i = 0; i < 18; i++) {
      const x = 30 + i * 68;
      const y = 48 + (i * 37) % 95;
      line(ctx, gradient(ctx, x, y, 132, -y, "#67dfff00", "#67dfff42"), x, y, x + 132, 0, i % 3 + 1);
    }
    shape(ctx, 16, 16, 1248, 688, -26, null, "#968562", 1.6);
    polygon(ctx, [50, 16, 278, 16, 270, 24, 42, 24], GOLD);
    for (let i = 0; i < 4; i++) line(ctx, accent, 1195 + i * 10, 23, 1203 + i * 10, 15, 4);
    for (let i = 0; i < 89; i++) {
      const x = 256 + i * 9;
      line(ctx, "#708094", x, 685, x, i % 10 ? 680 : 673);
    }
    for (let i = 0; i < 32; i++) line(ctx, MUTED, 1110 + i * 4, 670, 1110 + i * 4, 686, (i * 7 % 5 + 1) * 0.6);
  } else {
    glow(ctx, 123, 116, 224, "#6582bd55");
    for (const r of [87, 95, 162, 168, 352]) circle(ctx, 126, 116, r, null, "#f6d79736");
    for (let i = 0; i < 12; i++) {
      const angle = i * Math.PI / 6;
      sparkle(ctx, 126 + Math.cos(angle) * 87, 116 + Math.sin(angle) * 87, i % 3 ? 3 : 7, GOLD);
    }
    for (const m of [14, 20]) scallop(ctx, m, m, WIDTH - m * 2, HEIGHT - m * 2, 44 - m, null, "#d9bc85bf", m === 14 ? 2 : 1);
    for (const x of [32, 1248]) for (const y of [32, 688]) sparkle(ctx, x, y, 8, GOLD);
    line(ctx, "#ddc28b80", 170, 678, 1096, 678);
    diamond(ctx, 640, 678, 10, "#202c45", GOLD);
    sparkle(ctx, 640, 678, 7, GOLD);
  }
  label(ctx, "离线导出", 51, 678, 14, accent, 94, 600);
  label(ctx, date, rail ? 143 : 1228, 678, 15, MUTED, 106, 500, rail ? "left" : "right");
}

async function portrait(ctx, game, item, read, x, y, size, corner) {
  shape(ctx, x, y, size, size, corner, gradient(ctx, x, y, 0, size, "#433753", "#b18458"), GOLD, 2);
  const bitmap = await readBitmap(game, item.id, read);
  if (!bitmap) {
    label(ctx, Array.from(item.name)[0] || "?", x + size / 2, y + size / 2, size * 0.5, WHITE, size, 600, "center", SERIF);
    return;
  }
  ctx.save();
  try {
    ctx.clip();
    const side = Math.min(bitmap.width, bitmap.height);
    ctx.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, x, y, size, size);
  } finally {
    bitmap.close();
    ctx.restore();
  }
}

async function profile(ctx, game, character, getAvatar, getItemIcon) {
  const { rail, accent, card, corner, edge, font } = THEMES[game];
  const terms = GAMES[game];
  const { name, element, rank, rarity, level, weapon_info: weapon, detail } = character;
  const color = RAIL_ELEMENT[element] || accent;
  if (rail) {
    shape(ctx, 42, 44, 6, 144, 0, color);
    shape(ctx, 54, 39, 154, 154, -20, null, color);
  } else {
    circle(ctx, 126, 116, 78, null, GOLD);
  }
  await portrait(ctx, game, character, getAvatar, rail ? 59 : 54, 44, 144, rail ? -18 : 72);
  label(ctx, terms.name + "  /  角色面板", 234, 56, 14, accent, 232, 600);
  label(ctx, name, 232, 96, 36, WHITE, 270, 700, "left", font);
  label(ctx, "★".repeat(rarity), 233, 133, 17, GOLD, 142);
  label(ctx, "Lv." + level, 234, 170, 22, WHITE, 76, 700, "left", font);
  for (const [x, text, ink] of [[320, terms.rank.name + " " + rank, accent], [410, terms.elements[element] || element, color]]) {
    shape(ctx, x, 156, 78, 27, corner, ink + "20", ink + "88");
    label(ctx, text, x + 39, 169, 15, ink, 68, 600, "center");
  }

  shape(ctx, 44, 211, 456, 72, corner, card, edge);
  if (weapon) {
    await portrait(ctx, game, weapon, getItemIcon, 52, 219, 56, corner);
    label(ctx, weapon.name, 124, 233, 19, WHITE, 270, 600);
    label(ctx, "★".repeat(weapon.rarity), 486, 233, 14, GOLD, 86, 400, "right");
    label(ctx, terms.weapon + "   Lv." + weapon.level, 124, 262, 15, MUTED, 140);
    label(ctx, terms.refinement + " " + weapon.refinement, 486, 262, 15, accent, 100, 600, "right");
  } else {
    label(ctx, "未装备" + terms.weapon, 272, 247, 17, MUTED, 220, 500, "center");
  }

  const talents = detail[terms.talentField] ?? [];
  label(ctx, terms.talent, 46, 318, 16, accent, 48, 600);
  const width = 404 / Math.max(1, talents.length);
  talents.forEach(({ kind, level, bonus }, i) => {
    const x = 96 + i * width;
    line(ctx, edge, x, 302, x, 338);
    label(ctx, kind, x + width / 2, 307, 14, MUTED, width - 6, 400, "center");
    const center = x + width / 2;
    if (bonus) {
      label(ctx, level + bonus, center - 3, 332, 21, accent, width / 2 - 6, 700, "right");
      label(ctx, `(${level}+${bonus})`, center, 333, 13, accent, width / 2 - 3, 600);
    } else {
      label(ctx, level, center, 332, 21, WHITE, width - 6, 700, "center");
    }
  });
}

function assessment(ctx, game, { detail, sets }, selected) {
  const { rail, accent, corner, font } = THEMES[game];
  const fill = rail
    ? gradient(ctx, 526, 0, 710, 0, "#263440", "#142535", "#111b24")
    : gradient(ctx, 526, 0, 710, 0, "#ffe9be", "#ebcb94", "#dbc195");
  const ink = rail ? accent : "#503a23";
  shape(ctx, 526, 42, 710, 85, corner, fill, accent);
  const metrics = [
    [GAMES[game].equip + "双爆分", critScore(game, detail).toFixed(1)],
    ["总有效词条数", totalEffectiveCount(game, detail, selected)],
  ];
  metrics.forEach(([title, value], i) => {
    const x = 609 + 165 * i;
    label(ctx, title, x, 65, 15, ink, 142, 600, "center");
    label(ctx, value, x, 99, 34, rail ? WHITE : ink, 142, 700, "center", font);
    line(ctx, ink + "66", x + 82, 58, x + 82, 111);
  });
  const active = sets.filter(({ count }) => count >= 2);
  label(ctx, "生效套装", 880, 65, 14, ink, 120, 600);
  if (!active.length) label(ctx, "无", 880, 99, 18, ink, 100);
  active.forEach(({ name, count }, i) => {
    const w = 342 / active.length;
    const x = 878 + i * w;
    shape(ctx, x, 84, w - 6, 28, rail ? -5 : 14, rail ? "#235061" : "#705334");
    const title = active.length === 1 ? name : shortSetName(game, name);
    label(ctx, title + " " + activePieces(count) + "件套", x + w / 2 - 3, 98, 15, rail ? WHITE : "#fff1d3", w - 20, 600, "center");
  });

  const { quickStats, panelOrder } = GAMES[game];
  const core = new Set([...panelOrder[0], ...quickStats.map(([type]) => type)]);
  const stats = panelStats(game, detail.panel).filter((s) => core.has(s.property_type) || !isZero(s));
  const rows = Math.max(4, Math.ceil(stats.length / 2));
  const h = 208 / rows;
  const size = Math.min(18, h * 0.63);
  stats.forEach(({ name, value }, i) => {
    const x = 526 + (i % 2) * 364;
    const y = 142 + Math.floor(i / 2) * h;
    if (i % 4 < 2) shape(ctx, x, y, 346, h - 2, rail ? -5 : 6, "#b1c7ff0f");
    diamond(ctx, x + 15, y + h / 2, 3, accent);
    label(ctx, name, x + 30, y + h / 2, size, MUTED, 189);
    label(ctx, value, x + 332, y + h / 2, size + 2, WHITE, 109, 600, "right");
  });
}

// 24 × 24 的部位线稿，顺序对应 GAMES.slots。
const EMBLEMS = {
  genshin: [
    "M12 8Q4 -3 4 8Q-3 13 8 15Q6 26 12 19Q19 26 16 15Q27 13 20 8Q20 -3 12 8Z M12 9L15 12L12 15L9 12Z",
    "M3 22L17 7 M6 18Q3 6 21 2L19 11L14 13L17 14Q11 20 6 18Z",
    "M5 2H19M5 22H19 M7 3C7 12 17 12 17 21H7C7 12 17 12 17 3Z M9 7H15M10 18H14",
    "M6 3H18Q18 15 12 15Q6 15 6 3Z M6 6H2Q2 12 9 12M18 6H22Q22 12 15 12M12 15V20M7 21H17",
    "M4 17L2 6L8 11L12 3L16 11L22 6L20 17Z M5 20H19 M12 11V14",
  ],
  starrail: [
    "M4 17V10Q4 3 12 3T20 10V17L15 21V14L18 10H6L9 14V21Z M12 3V7",
    "M5 20V15L2 9L5 7L8 11V4H11V8V2H14V8V4H17V9V6H20V14L17 20Z M6 17H17",
    "M8 3L12 7L16 3L22 6L19 12L17 11V21H7V11L5 12L2 6Z M9 12L12 15L15 12",
    "M4 3H14L13 12L21 16V20H3V16L5 12Z M4 16H13M5 7H13",
    "M20 12A8 8 0 1 1 4 12A8 8 0 1 1 20 12 M5 12C-8 25 30 9 20 8 M11 7L12 8",
    "M10 9L14 5C20 -1 25 6 19 11L15 15 M14 15L10 19C4 25 -1 18 5 13L9 9 M8 16L16 8",
  ],
};

function emblem(ctx, game, pos, x, y) {
  const { accent, rail } = THEMES[game];
  if (rail) shape(ctx, x - 17, y - 17, 34, 34, -7, "#214153", accent + "88");
  else circle(ctx, x, y, 17, "#574638", accent + "aa");
  ctx.save();
  ctx.translate(x - 12, y - 12);
  ctx.strokeStyle = accent;
  ctx.lineWidth = 1.65;
  ctx.lineJoin = ctx.lineCap = "round";
  ctx.stroke(new Path2D(EMBLEMS[game][pos - 1]));
  ctx.restore();
}

function equipmentCard(ctx, game, pos, item, selected, x, w) {
  const { rail, accent, edge, corner, card } = THEMES[game];
  const right = x + w - 13;
  shape(ctx, x, 397, w, 254, corner, card, edge);
  emblem(ctx, game, pos, x + 28, 425);
  label(ctx, GAMES[game].slots[pos - 1][1], x + 52, 425, 16, WHITE, w - 131, 600);
  if (!item) {
    diamond(ctx, x + w / 2, 505, 19, null, edge);
    sparkle(ctx, x + w / 2, 505, 12, edge);
    label(ctx, "未装备", x + w / 2, 552, 17, MUTED, w - 30, 500, "center");
    return;
  }
  shape(ctx, right - 59, 413, 60, 24, rail ? -5 : 12, accent);
  label(ctx, effectiveCount(game, item, selected) + " 词条", right - 29, 425, 14, "#182132", 53, 700, "center");
  label(ctx, item.name, x + 13, 461, 14, MUTED, w - 64);
  label(ctx, "+" + item.level, right, 461, 15, GOLD, 36, 600, "right");
  line(ctx, edge, x + 13, 478, right, 478);
  // 六列布局也要给「量子属性伤害提高」等长主词条留足空间。
  label(ctx, item.main_stat.name, x + 13, 499, rail ? 14 : 15, WHITE, w - 94, 600);
  label(ctx, item.main_stat.value, right, 499, 19, GOLD, 63, 700, "right");
  for (let i = 0; i < 4; i++) {
    const stat = item.sub_stats[i];
    const y = 536 + i * 30;
    if (!stat) {
      line(ctx, "#ffffff1a", x + 14, y, right, y);
      continue;
    }
    const effective = isEffective(stat, selected);
    const upgrades = upgradeCount(game, stat);
    const color = stat.is_preview ? "#7e8ba2" : effective ? accent : MUTED;
    if (effective) {
      shape(ctx, x + 6, y - 13, w - 12, 26, rail ? -4 : 6, accent + "17");
      diamond(ctx, x + 13, y, 3, accent);
    }
    label(ctx, stat.name, x + 21, y, 14, color, w - 124);
    if (stat.is_preview || upgrades) {
      label(ctx, stat.is_preview ? "预览" : "↑" + upgrades, right - 61, y, 12, color, 28, 600, "right");
    }
    label(ctx, stat.value, right, y, 15, color, 58, effective ? 700 : 400, "right");
  }
}

function equipment(ctx, game, detail, selected) {
  const { rail, accent } = THEMES[game];
  const { slots, rings } = GAMES[game];
  const gap = 10;
  const groupGap = rail ? 16 : 0;
  const w = (WIDTH - 88 - gap * (slots.length - 1) - groupGap) / slots.length;
  let x = 44;
  for (const ring of rings) {
    const title = rail ? (ring.field === "relics" ? "隧洞遗器" : "位面饰品") : ring.title;
    const end = x + ring.slots.length * (w + gap) - gap;
    diamond(ctx, x + 6, 373, 6, accent);
    label(ctx, title, x + 22, 373, 18, accent, 90, 600);
    line(ctx, accent + "66", x + 108, 373, end - 5, 373);
    sparkle(ctx, end - 5, 373, 5, accent);
    for (const pos of ring.slots) {
      const item = detail[ring.field].find((equip) => equip.pos === pos);
      equipmentCard(ctx, game, pos, item, selected, x, w);
      x += w + gap;
    }
    x += groupGap;
  }
}

export function renderCharacterImage(game, character, selected, date, getAvatar, getItemIcon) {
  return renderPng({ width: WIDTH, height: HEIGHT }, async (ctx) => {
    backdrop(ctx, THEMES[game], date);
    await profile(ctx, game, character, getAvatar, getItemIcon);
    assessment(ctx, game, character, selected);
    equipment(ctx, game, character.detail, selected);
  });
}
