// 只接收当前卡池的统计和本地读取函数。坐标按 864px 逻辑宽度设计，输出放大两倍。
import { luckLevel } from "./games.js";
import { SERIF, checkSize, diamond, label, line, readBitmap, renderPng, shape, sparkle } from "./image-export.js";

const WIDTH = 864;
const GOLD = "#e4ca99";
const WHITE = "#fafbff";
const TAU = Math.PI * 2;

export function layout(game, count) {
  if (!Number.isSafeInteger(count) || count < 0) throw new Error("无效的五星数量");
  // top 是首行中心，底部为最后半行和页脚留白。
  const rail = game === "starrail";
  const top = rail ? 482 : 437;
  const step = rail ? 61 : 67;
  const height = top + step * count + (rail ? 60 : 45);
  checkSize(WIDTH, height);
  return { width: WIDTH, height, top, step };
}

export function gachaFilename(game, poolKey, date) {
  const key = /^\d{1,3}$/.test(poolKey) ? poolKey : "pool";
  return `hoyo-gacha-${game}-${key}-${date.replaceAll("-", "")}.png`;
}

function gradient(ctx, x, y, dx, dy, ...colors) {
  const g = ctx.createLinearGradient(x, y, x + dx, y + dy);
  colors.forEach((color, i) => g.addColorStop(i / (colors.length - 1), color));
  return g;
}

function glow(ctx, x, y, r, color) {
  const g = ctx.createRadialGradient(x, y, 0, x, y, r);
  g.addColorStop(0, color);
  g.addColorStop(1, color.slice(0, 7) + "00");
  ctx.fillStyle = g;
  ctx.fillRect(x - r, y - r, r * 2, r * 2);
}

function paint(ctx, fill, edge, width = 1) {
  if (fill) {
    ctx.fillStyle = fill;
    ctx.fill();
  }
  if (edge) {
    ctx.strokeStyle = edge;
    ctx.lineWidth = width;
    ctx.stroke();
  }
}

function polygon(ctx, points, fill, edge, width) {
  ctx.beginPath();
  ctx.moveTo(points[0], points[1]);
  for (let i = 2; i < points.length; i += 2) ctx.lineTo(points[i], points[i + 1]);
  ctx.closePath();
  paint(ctx, fill, edge, width);
}

function circle(ctx, x, y, r, fill, edge, width) {
  ctx.beginPath();
  ctx.arc(x, y, r, 0, TAU);
  paint(ctx, fill, edge, width);
}

// 锁定星点分布，重复导出时背景不跳动。
function sky(ctx, height, rail) {
  ctx.fillStyle = rail
    ? gradient(ctx, 0, 0, WIDTH, 0, "#0c1019", "#131721", "#0d111b")
    : gradient(ctx, 0, 0, 0, height, "#101727", "#151c31", "#202c45");
  ctx.fillRect(0, 0, WIDTH, height);
  if (!rail) {
    glow(ctx, 630, 207, 330, "#43599b48");
    glow(ctx, 311, 302, 224, "#6871a622");
  }
  let seed = 301;
  const random = () => {
    seed = (seed * 16807) % 2147483647;
    return seed / 2147483647;
  };
  for (let i = 0; i < height * 0.85; i++) {
    const x = random() * WIDTH;
    const y = random() * height;
    const bright = !rail && y < 206;
    ctx.globalAlpha = (bright ? 0.85 : 0.23) * random();
    circle(ctx, x, y, 0.25 + random() ** 4 * 1.1, "#cadfff");
    if (bright && i % 11 === 0) sparkle(ctx, x, y, 2.7, WHITE);
  }
  ctx.globalAlpha = 1;
}

// 四角的圆心位于矩形顶点，弧线向内凹。
function scallop(ctx, x, y, w, h, r, fill, edge, width) {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arc(x + w, y, r, Math.PI, TAU / 4, true);
  ctx.arc(x + w, y + h, r, -TAU / 4, -Math.PI, true);
  ctx.arc(x, y + h, r, 0, -TAU / 4, true);
  ctx.arc(x, y, r, TAU / 4, 0, true);
  ctx.closePath();
  paint(ctx, fill, edge, width);
}

function gem(ctx, x, y, r, prism = false) {
  glow(ctx, x, y, r * 1.85, "#ffcf805c");
  ctx.save();
  ctx.translate(x, y);
  const faces = prism
    ? ["#ffede8", "#dfc6fc", "#b8e8ff", "#6094ca", "#eefbff", "#84b9fa", "#ecdfff", "#fff6eb"]
    : ["#fffce0", "#fce4a7", "#fff3ba", "#d6a458", "#f6ca79", "#fff7c8", "#fbdd8b", "#fff9de"];
  const d = r * 0.33;
  for (let i = 0; i < 4; i++) {
    polygon(ctx, [0, 0, 0, -r, d, -d], faces[2 * i], "#fff7e4ae", 0.7);
    polygon(ctx, [0, 0, d, -d, r, 0], faces[2 * i + 1], "#fff7e4ae", 0.7);
    ctx.rotate(TAU / 4);
  }
  ctx.restore();
}

function wishFrame(ctx, height, pool, date) {
  ctx.save();
  ctx.beginPath();
  ctx.rect(0, 0, WIDTH, 332);
  ctx.clip();
  const orbit = "#d6bd892e";
  for (const r of [82, 89, 132, 137, 211, 234]) circle(ctx, 807, 56, r, null, orbit, 1.4);
  ctx.setLineDash([2, 5]);
  circle(ctx, 807, 56, 146, null, orbit, 2);
  ctx.setLineDash([]);
  for (const angle of [0.5, 1.58, 2.62, Math.PI]) {
    const x = 807 + Math.cos(angle) * 234;
    const y = 56 + Math.sin(angle) * 234;
    line(ctx, orbit, 807, 56, x, y);
    circle(ctx, x, y, 7, orbit);
    circle(ctx, x, y, 14, null, orbit);
    diamond(ctx, 807 + Math.cos(angle) * 88, 56 + Math.sin(angle) * 88, 6, "#af9d7966");
  }
  // 金色彗尾。
  ctx.shadowColor = "#ffc06b";
  ctx.shadowBlur = 12;
  for (const size of [6, 2]) {
    ctx.beginPath();
    ctx.moveTo(456, 109);
    ctx.quadraticCurveTo(514, 62, 648, 29);
    paint(ctx, null, gradient(ctx, 456, 109, 192, -80, size === 6 ? "#f5c18579" : "#fff3ca", "#ffd39000"), size);
  }
  sparkle(ctx, 456, 109, 5, "#fff5cd");
  ctx.restore();

  for (const m of [19, 27]) {
    scallop(ctx, m, m, WIDTH - m * 2, height - m * 2, 51 - m, null, "#c9b38cb8", m === 19 ? 2.5 : 1.3);
  }
  for (const x of [27, 837]) {
    for (const y of [27, height - 27]) sparkle(ctx, x, y, 10, "#b9a280");
  }
  gem(ctx, 91, 103, 31, true);
  label(ctx, "原神 · 祈愿记录", 140, 92, 39, GOLD, 298, 700, "left", SERIF);
  label(ctx, "TEYVAT WISH CHRONICLE", 140, 127, 18, "#c2ad8a", 288, 600);
  shape(ctx, 536, 85, 270, 35, 18, "#232b42da", "#bbaa8b", 1.4);
  label(ctx, `${pool} · ${date}`, 671, 102, 19, GOLD, 232, 600, "center");
  for (const x of [539, 803]) diamond(ctx, x, 102, 6, "#20273a", GOLD);
  for (const dir of [-1, 1]) {
    const x = 432 + dir * 34;
    line(ctx, gradient(ctx, x, 0, 330 * dir, 0, GOLD, "#cfb99433"), x, 173, 432 + dir * 354, 173, 1.6);
    diamond(ctx, x, 173, 7, "#131d30", GOLD);
    sparkle(ctx, 432 + dir * 368, 173, 8, "#ad967b");
    line(ctx, "#b6a17f99", 432 + dir * 126, height - 53, 432 + dir * 215, height - 53);
    diamond(ctx, 432 + dir * 140, height - 53, 4, "#202b44", "#c1a878");
  }
  gem(ctx, 432, 173, 15);
  label(ctx, "Hoyo Box Tracker · 离线导出", 432, height - 53, 17, "#cdb992", 239, 600, "center");
}

// 车票边缘和票根缺口共用一条路径，同时用于裁剪虹彩光带。
function ticketPath(ctx, h) {
  ctx.beginPath();
  ctx.moveTo(74, 37);
  ctx.lineTo(790, 37);
  ctx.lineTo(827, 74);
  ctx.arc(827, 216, 21, -TAU / 4, -3 * TAU / 4, true);
  ctx.lineTo(827, h - 74);
  ctx.lineTo(790, h - 37);
  ctx.lineTo(74, h - 37);
  ctx.lineTo(37, h - 74);
  ctx.arc(37, 216, 21, TAU / 4, -TAU / 4, true);
  ctx.lineTo(37, 74);
  ctx.closePath();
}

function pass(ctx, x, y, w, h, angle, metal, pool, date) {
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(angle);
  ctx.translate(-w / 2, -h / 2);
  ctx.beginPath();
  ctx.moveTo(6, 0);
  ctx.lineTo(w - 6, 0);
  ctx.lineTo(w, 6);
  for (const t of [0.25, 0.5, 0.75]) ctx.arc(w, h * t, h * 0.074, -TAU / 4, -3 * TAU / 4, true);
  ctx.lineTo(w, h - 6);
  ctx.lineTo(w - 6, h);
  ctx.lineTo(6, h);
  ctx.lineTo(0, h - 6);
  for (const t of [0.75, 0.5, 0.25]) ctx.arc(0, h * t, h * 0.074, TAU / 4, -TAU / 4, true);
  ctx.lineTo(0, 6);
  ctx.closePath();
  ctx.shadowBlur = 14;
  ctx.shadowColor = "#000b";
  paint(ctx, metal, "#f6dfaa");
  ctx.shadowBlur = 0;
  if (pool) {
    shape(ctx, 9, 6, w - 18, h - 12, 5, "#1c1b1e", GOLD);
    shape(ctx, 20, 10, w - 33, h - 20, 3, null, "#b3a37a");
    for (let i = 12; i < h - 10; i += 3) line(ctx, GOLD, 13, i, 17, i);
    label(ctx, pool, w / 2 + 4, 25, 20, GOLD, w - 48, 700, "center");
    label(ctx, "// " + date, w / 2 + 4, 49, 17, "#cbcbd0", w - 48, 500, "center");
  } else {
    shape(ctx, 4, 4, w - 8, h - 8, -4, null, "#5d5140");
    line(ctx, "#675840", w / 2, 7, w / 2, h - 7, 2);
    circle(ctx, w / 2, h / 2, 11, "#89bac0", "#564c3c", 2);
    sparkle(ctx, w / 2, h / 2, 10, "#fff4d8");
  }
  ctx.restore();
}

function warpFrame(ctx, h, pool, date) {
  const foil = gradient(ctx, 36, 36, 763, 176, "#838b96", "#9de6ef", "#fbe4a3", "#888c94", "#e2c68d");
  ctx.save();
  ticketPath(ctx, h);
  ctx.clip();
  ctx.save();
  ctx.translate(652, 112);
  ctx.rotate(-0.39);
  ctx.scale(3.6, 1);
  ctx.globalCompositeOperation = "screen";
  glow(ctx, 0, 0, 107, "#54688191");
  for (const [i, color] of ["#fc8c44", "#ffd783", "#7dd9e3", "#a79dff"].entries()) {
    ctx.save();
    ctx.translate(i * 9 - 13, 0);
    ctx.transform(1, 0, -0.5, 1, 0, 0);
    ctx.scale(0.15, 1.1);
    glow(ctx, 0, 0, 113, color + "9a");
    ctx.restore();
  }
  ctx.scale(1, 0.24);
  glow(ctx, 0, 0, 82, "#fff1b571");
  ctx.scale(1, 0.4);
  glow(ctx, 0, 0, 65, "#fff1b592");
  ctx.restore();
  shape(ctx, 37, h - 70, 790, 35, 0, "#1b212c", "#46515f");
  ctx.restore();
  ticketPath(ctx, h);
  paint(ctx, null, foil, 2.6);
  polygon(ctx, [59, 47, 523, 47, 533, 37, 72, 37], foil);
  polygon(ctx, [37, h - 291, 51, h - 277, 51, h - 170, 37, h - 156],
    gradient(ctx, 0, h - 290, 0, 132, "#81c9d5", "#fce8a4", "#949699"));
  for (const x of [36, 828]) {
    const dx = x < 432 ? 1 : -1;
    for (const y of [36, h - 36]) {
      const dy = y < h / 2 ? 1 : -1;
      polygon(ctx, [x, y + dy * 26, x, y + dy * 6, x + dx * 6, y, x + dx * 26, y], foil);
    }
  }
  for (let y = 85; y < Math.min(553, h - 81); y += 5) {
    if (y < 183 || y > 297) line(ctx, "#818a998a", y % 25 === 0 ? 807 : 814, y, 823, y);
  }
  ctx.setLineDash([7, 5]);
  line(ctx, "#828c98", 59, 216, 805, 216, 1.5);
  ctx.setLineDash([]);

  diamond(ctx, 116, 136, 41, null, GOLD);
  ctx.beginPath();
  ctx.ellipse(116, 136, 44, 10, 0.76, 0, TAU);
  paint(ctx, null, gradient(ctx, 84, 108, 65, 56, GOLD, "#70bacc"), 4);
  const metal = gradient(ctx, 0, 0, 28, 62, "#ffedb9", "#b99160");
  pass(ctx, 116, 136, 39, 69, 0.59, metal);
  label(ctx, "崩坏：星穹铁道 · 跃迁记录", 175, 124, 34, GOLD, 405, 700);
  label(ctx, "ASTRAL EXPRESS WARP LOG", 175, 159, 17, "#a4b3c3", 285, 500);
  pass(ctx, 705, 133, 173, 73, 0.12, metal, pool, date);
  for (const start of [87, 663]) {
    for (let x = 0; x < 113; x += 4) {
      line(ctx, "#637082", start + x, h - 60, start + x, h - 47, 1 + (x * 7 % 11) % 3);
    }
  }
  label(ctx, "ASTRAL EXPRESS // HOYO BOX TRACKER · OFFLINE EXPORT", 432, h - 53,
    14, "#aab3be", 400, 400, "center", "Consolas, monospace");
}

function metrics(ctx, rail, pool) {
  const { avg_pulls: avg, win_rate: rate } = pool;
  const stats = [
    ["总抽数", pool.total_pulls],
    ["已垫抽数", pool.current_pity, " / " + pool.pity_limit],
    ["五星数", pool.five_star_count],
    ["平均出金", avg == null ? "–" : avg.toFixed(1), avg == null ? "" : " 抽"],
    ["不歪率", !pool.is_up_pool || rate == null ? "–" : rate.toFixed(1) + "%"],
  ];
  stats.forEach(([title, value, unit], i) => {
    ctx.save();
    ctx.translate(rail ? 72 + 147 * i : 58 + 152.5 * i, rail ? 248 : 209);
    const w = rail ? 132 : 138;
    const h = rail ? 112 : 101;
    const highlight = i === 2;
    const color = highlight ? "#f3cb83" : rail && i === 1 ? "#92d9ee" : rail && i === 4 ? "#78d6cd" : WHITE;
    if (rail) {
      const edge = highlight ? "#dab977" : "#8794a3";
      const metal = i % 2 ? "#a7ecfb" : "#ffdf97";
      polygon(ctx, [9, 0, w - 9, 0, w, 9, w, h - 9, w - 9, h, 104, h, 95, h - 11,
        36, h - 11, 27, h, 9, h, 0, h - 9, 0, 9], highlight ? "#312c23" : "#1c222d", edge, 1.6);
      for (const d of [14, 19, 24, 29, 34]) {
        line(ctx, edge, d, 0, 0, d, d === 14 ? 3 : 0.6);
        line(ctx, edge, w - d, h, w, h - d, d === 14 ? 3 : 0.6);
      }
      const strip = gradient(ctx, 32, 0, 68, 0, metal + "96", WHITE, metal + "96");
      ctx.shadowColor = metal;
      ctx.shadowBlur = 16;
      polygon(ctx, [32, h, 38, h - 6, 94, h - 6, 100, h], strip);
      ctx.shadowBlur = 0;
    } else {
      shape(ctx, 0, 0, w, h, 10, "#333c52a1", "#ab9778", 1.3);
      scallop(ctx, 5, 5, w - 10, h - 10, 13, null, "#a691727d");
      for (const x of [8, w - 8]) {
        for (const y of [8, h - 8]) sparkle(ctx, x, y, 4, "#b29b7c");
      }
    }
    label(ctx, title, w / 2, 30, 18, rail && !highlight ? "#bec5d0" : GOLD, w - 24, 600, "center");
    const y = rail ? 66 : 64;
    if (unit) {
      const middle = w / 2 + (i === 1 ? -5 : 23);
      label(ctx, value, middle, y, 34, color, middle - 9, 700, "right");
      label(ctx, unit, middle, y + 5, 21, i === 1 ? "#9da5b2" : WHITE, w - middle - 6, 600);
    } else {
      label(ctx, value, w / 2, y, 34, color, w - 15, 700, "center");
    }
    ctx.restore();
  });
}

const BARS = {
  lucky: ["#4a9d88", "#7debab", "#88f5d6"],
  normal: ["#a77542", "#ffc666", "#ffdf92"],
  unlucky: ["#9c3945", "#ff7276", "#ff8078"],
};

function progress(ctx, rail, x, y, width, pity, limit) {
  const [base, warm, cool] = BARS[luckLevel(pity, limit)];
  const tip = rail ? cool : warm;
  const length = Math.min(1, pity / limit) * width;
  ctx.save();
  ctx.translate(x, y);
  if (rail) ctx.transform(1, 0, -0.4, 1, 0, 0);
  const half = rail ? 11 : 13;
  shape(ctx, 0, -half, width, half * 2, rail ? 3 : 6, rail ? "#0c111b" : "#111a2b65",
    rail ? "#394555" : "#414d655c", 1.5);
  if (length > 0) {
    const fill = gradient(ctx, 0, 0, length, 0, base + (rail ? "eb" : "59"), tip);
    ctx.shadowColor = tip + "9b";
    ctx.shadowBlur = rail ? 17 : 14;
    shape(ctx, 0, -half, length, half * 2, rail ? 3 : 6, fill, tip + "bc", 1.6);
    ctx.shadowBlur = 0;
    ctx.clip();
    if (rail) shape(ctx, 1.5, -half + 1.5, length, half * 2 - 3, 2, null, "#101724aa", 3);
    for (let i = rail ? 4 : Math.max(0, length - 77); i < length + 16; i += rail ? 13 : 20) {
      line(ctx, rail ? "#ffffff38" : "#ffffff19", i - 11, half - 3, i + 5, 3 - half, rail ? 5 : 7);
    }
    glow(ctx, length, 0, 15, "#ffffff38");
  }
  ctx.restore();
  return tip;
}

function stamp(ctx, rail, y) {
  ctx.save();
  ctx.translate(rail ? 796 : 792, y);
  ctx.rotate(0.22);
  if (rail) {
    shape(ctx, -14, -14, 28, 28, 3, "#251a22c9", "#d95f58", 1.8);
    line(ctx, "#d95f58", -10, -11, -4, -11);
    line(ctx, "#d95f58", 4, 11, 10, 11);
  } else {
    const rim = [];
    for (let i = 0; i < 64; i++) {
      const a = TAU * i / 64;
      const r = 22 + Math.sin(8 * a) + 0.6 * Math.cos(5 * a);
      rim.push(r * Math.cos(a), r * Math.sin(a));
    }
    ctx.shadowBlur = 8;
    ctx.shadowColor = "#060912";
    polygon(ctx, rim, gradient(ctx, -10, -19, 20, 38, "#d9725c", "#8f302c", "#52151e"), "#571d22");
    ctx.shadowBlur = 0;
    circle(ctx, 0, 0, 18, "#862929", "#e68469", 1.4);
    circle(ctx, 0, 0, 15.5, null, "#57151e", 1.4);
  }
  label(ctx, "歪", 0, 0, rail ? 20 : 22, rail ? "#fa7066" : "#ffc59b", 23, 700, "center", SERIF);
  ctx.restore();
}

function portrait(ctx, rail, y, image, name) {
  ctx.save();
  ctx.translate(rail ? 82 : 69, y - 24);
  const frame = rail ? shape : scallop;
  frame(ctx, 0, 0, 48, 48, 5, gradient(ctx, 0, 0, 0, 48, "#76513a", "#dca458"), GOLD, 1.5);
  ctx.save();
  ctx.clip();
  if (image) {
    const s = Math.min(image.width, image.height);
    ctx.drawImage(image, (image.width - s) / 2, (image.height - s) / 2, s, s, 0, 0, 48, 48);
  } else {
    label(ctx, Array.from(name)[0] || "?", 24, 23, 26, WHITE, 39, 700, "center");
  }
  ctx.restore();
  frame(ctx, 2, 2, 44, 44, 4, null, "#ffedbe8c");
  ctx.restore();
}

function row(ctx, rail, y, pool, pull, image, offset) {
  const pity = pull ? pull.pity : pool.current_pity;
  const x = rail ? 72 : 58;
  const half = rail ? 25 : 28.5;
  const panel = rail ? "#1c222e" : "#2a344bd9";
  shape(ctx, x, y - half, WIDTH - 2 * x, half * 2, 8, panel, rail ? "#374355" : "#485576", 1.6);
  if (!pull) {
    gem(ctx, rail ? 106 : 93, y, 15, rail);
    progress(ctx, rail, rail ? 144 : 133, y, rail ? 505 : 528, pity, pool.pity_limit);
    const tx = rail ? 776 : 147 + Math.min(1, pity / pool.pity_limit) * 528;
    label(ctx, `已垫 ${pity} 抽`, tx, y, 21, rail ? "#ccd4de" : WHITE, rail ? 113 : 125, 700,
      rail ? "right" : "left");
    return;
  }
  if (rail) line(ctx, GOLD, 73, y - 20, 73, y + 20, 3);
  portrait(ctx, rail, y, image, pull.name);
  const tip = progress(ctx, rail, rail ? 144 + offset : 133, y, rail ? 550 - offset : 553, pity, pool.pity_limit);
  ctx.save();
  ctx.shadowColor = "#080f1c";
  ctx.shadowBlur = 7;
  label(ctx, pull.name, rail ? 144 : 159, y, 21, WHITE,
    rail ? offset - 15 : 490, 700);
  ctx.restore();
  const off = pool.is_up_pool && pull.is_off_banner;
  const right = rail ? 775 : 759;
  label(ctx, `${pity} 抽`, right, y, rail ? 22 : 24, rail ? tip : WHITE, rail ? 73 : 70, 700, "right");
  if (off) stamp(ctx, rail, y);
}

export async function renderGachaImage(game, pool, date, getAvatar, getItemIcon) {
  if (!pool?.total_pulls) throw new Error("当前卡池没有抽卡记录");
  const grid = layout(game, pool.five_stars.length);
  const rail = game === "starrail";
  return renderPng(grid, async (ctx) => {
    sky(ctx, grid.height, rail);
    const frame = rail ? warpFrame : wishFrame;
    frame(ctx, grid.height, pool.name, date);
    metrics(ctx, rail, pool);
    row(ctx, rail, rail ? 413 : 362, pool);
    // 星铁预留等宽名称列，整张票上的轨道始终对齐。
    const longest = Math.max(0, ...pool.five_stars.map(({ name }) => Array.from(name).length));
    const offset = Math.min(196, Math.max(90, longest * 19 + 15));
    // 仅保留当前行的位图，即使绘制中断也及时释放。
    for (const [index, pull] of pool.five_stars.entries()) {
      const id = pull.character_id ?? pull.weapon_id;
      const read = pull.character_id != null ? getAvatar : getItemIcon;
      const image = id == null ? null : await readBitmap(game, id, read);
      try {
        row(ctx, rail, grid.top + index * grid.step, pool, pull, image, offset);
      } finally {
        image?.close();
      }
    }
  });
}
