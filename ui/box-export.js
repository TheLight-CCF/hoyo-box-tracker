// 只接收角色概要、日期与本地头像读取函数，不读取账号、UID 或页面内容。
import { GAMES, activePieces, shortSetName } from "./games.js";

const CARD = 360;
const HEIGHT = 226;
const GAP = 14;
const MARGIN = 40;
const SCALE = 2;
const TAU = Math.PI * 2;
const SANS = '"Segoe UI", "Microsoft YaHei UI", sans-serif';
const SERIF = 'Georgia, "STZhongsong", "SimSun", serif';
const GOLD = {
  background: "#131218", card: "#1b1922", edge: "#65533d", rule: "#493f35",
  accent: "#f1ce8d", light: "#fff2d9", muted: "#bab0a3", tag: "#403325",
};
const BLUE = {
  background: "#0b0f1a", card: "#12192b", edge: "#3c5777", rule: "#2b4059",
  accent: "#95dfff", light: "#ebf5ff", muted: "#a4b5ce", tag: "#1d354f",
};
const ELEMENT = {
  physical: "#b5c6de", fire: "#ff7063", ice: "#68dcfa", lightning: "#cc88ff",
  wind: "#57dbbb", quantum: "#8981ff", imaginary: "#ffd575",
};

export function localDate(date) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function layout(count) {
  if (!Number.isInteger(count) || count < 1) throw new Error("没有可导出的角色");
  const cols = Math.min(3, count);
  const rows = Math.ceil(count / cols);
  const top = cols === 1 ? 168 : 132;
  const width = MARGIN * 2 + cols * (CARD + GAP) - GAP;
  const height = top + rows * (HEIGHT + GAP) - GAP + 76;
  if (height * SCALE > 32767 || width * height * SCALE ** 2 > 64 * 1024 ** 2) {
    throw new Error("图片尺寸过大，请筛选后分批导出");
  }
  return { width, height, top, cols, rows };
}

export function setLabel(game, { sets, equip_count: pieces }) {
  if (!sets.length) return pieces ? `散件 ${pieces} 件` : `未装备${GAMES[game].equip}`;
  return sets.map(({ name, count }) => {
    const full = game === "genshin" && sets.length === 1;
    return `${full ? name : shortSetName(game, name)} ${activePieces(count)}${full ? "件套" : ""}`;
  }).join(" + ");
}

function line(ctx, color, x, y, endX, endY, thickness = 1) {
  ctx.beginPath();
  ctx.moveTo(x, y);
  ctx.lineTo(endX, endY);
  ctx.lineWidth = thickness;
  ctx.strokeStyle = color;
  ctx.stroke();
}

function label(ctx, text, x, y, size, color, width, weight = 400, align = "left", font = SANS) {
  ctx.font = `${weight} ${size}px ${font}`;
  ctx.textAlign = align;
  ctx.textBaseline = "middle";
  ctx.fillStyle = color;
  // 为长武器名与旧快照中的完整套装名保留右侧空间。
  if (ctx.measureText(text).width > width * 1.25) {
    const chars = Array.from(text);
    while (chars.length && ctx.measureText(chars.join("") + "…").width > width * 1.25) chars.pop();
    text = chars.join("") + "…";
  }
  ctx.fillText(text, x, y, width);
}

// 正值为圆角，负值为 45° 切角。路径同时供头像裁剪使用。
function shape(ctx, x, y, w, h, corner, fill, edge, thickness = 1) {
  ctx.beginPath();
  if (corner >= 0) {
    ctx.roundRect(x, y, w, h, corner);
  } else {
    const d = -corner;
    ctx.moveTo(x + d, y);
    ctx.lineTo(x + w - d, y);
    ctx.lineTo(x + w, y + d);
    ctx.lineTo(x + w, y + h - d);
    ctx.lineTo(x + w - d, y + h);
    ctx.lineTo(x + d, y + h);
    ctx.lineTo(x, y + h - d);
    ctx.lineTo(x, y + d);
    ctx.closePath();
  }
  if (fill) {
    ctx.fillStyle = fill;
    ctx.fill();
  }
  if (edge) {
    ctx.lineWidth = thickness;
    ctx.strokeStyle = edge;
    ctx.stroke();
  }
}

function diamond(ctx, x, y, r, fill, edge) {
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(Math.PI / 4);
  const half = r / Math.SQRT2;
  shape(ctx, -half, -half, 2 * half, 2 * half, 0, fill, edge);
  ctx.restore();
}

function sparkle(ctx, x, y, r, color) {
  ctx.save();
  ctx.translate(x, y);
  ctx.beginPath();
  ctx.moveTo(0, -r);
  for (let i = 0; i < 4; i++) {
    ctx.quadraticCurveTo(r * 0.13, -r * 0.13, r, 0);
    ctx.rotate(Math.PI / 2);
  }
  ctx.fillStyle = color;
  ctx.fill();
  ctx.restore();
}

function gildedFrame(ctx, { width: w, height: h, top, cols }, count, date) {
  const small = cols === 1;
  const divider = top - 22;
  const gold = GOLD.accent;
  shape(ctx, 12, 12, w - 24, h - 24, 0, null, "#aa8b55");
  shape(ctx, 18, 18, w - 36, h - 36, 0, null, "#594930");
  for (const x of [18, w - 18]) {
    for (const y of [18, h - 18]) {
      const dx = x < w / 2 ? 1 : -1;
      const dy = y < h / 2 ? 1 : -1;
      diamond(ctx, x, y, 11, GOLD.background, gold);
      sparkle(ctx, x, y, 8, gold);
      diamond(ctx, x + dx * 26, y, 3, gold);
      diamond(ctx, x, y + dy * 26, 3, gold);
      line(ctx, gold, x + dx * 18, y, x, y + dy * 18);
    }
  }
  diamond(ctx, 68, 65, 25, null, "#937848");
  sparkle(ctx, 68, 65, 30, gold);
  diamond(ctx, 68, 65, 5, GOLD.background);
  label(ctx, "原神 · 角色池一览", 112, 54, small ? 26 : 31, GOLD.light, w - 148, 700, "left", SERIF);
  ctx.letterSpacing = "2.2px";
  label(ctx, "TEYVAT CHARACTER ARCHIVE", 114, 84, 11, gold, 268, 600, "left", SERIF);
  ctx.letterSpacing = "0px";
  const x = small ? w / 2 : w - 152;
  const y = small ? 117 : 65;
  shape(ctx, x - 112, y - 16, 224, 32, 16, "#29221e", "#9e814c");
  label(ctx, `${count} 名角色 · ${date}`, x, y, 15, gold, 194, 600, "center");
  for (const side of [-1, 1]) {
    line(ctx, "#94794e", w / 2 + side * 15, divider, w / 2 + side * (w / 2 - MARGIN), divider);
    diamond(ctx, w / 2 + 17 * side, divider, 3, gold);
  }
  diamond(ctx, w / 2, divider, 8, null, gold);
  diamond(ctx, w / 2, divider, 4, gold);
  label(ctx, "Hoyo Box Tracker · 离线导出", w / 2, h - 40, 14, "#c9b38d", 230, 500, "center");
  for (const side of [-1, 1]) {
    sparkle(ctx, w / 2 + side * 108, h - 40, 5, gold);
    line(ctx, GOLD.edge, w / 2 + side * 119, h - 40, w / 2 + side * 170, h - 40);
  }
}

function orbitalFrame(ctx, { width: w, height: h, top, cols }, count, date) {
  const small = cols === 1;
  const ice = BLUE.accent;
  const rule = top - 22;
  // 固定星点位置，同一份数据不会因随机背景而改变。
  for (let i = 1; i < h / 2; i++) {
    ctx.fillStyle = i % 5 ? "#364967" : "#799ac1";
    ctx.fillRect(24 + (i * 193.7) % (w - 48), 24 + (i * i * 17.3) % (h - 48), 1.2, 1.2);
  }
  for (const r of [0.46, 0.5, 0.65, 0.84]) {
    ctx.beginPath();
    ctx.ellipse(w * 0.7, 20, w * r, w * r / 3, -0.32, 0, TAU);
    ctx.strokeStyle = "#233550";
    ctx.stroke();
  }
  shape(ctx, 13, 13, w - 26, h - 26, -24, null, "#577798", 1.5);
  for (const x of [21, w - 21]) {
    for (let y = 51; y < h - 45; y += 12) {
      line(ctx, "#405672", x, y, x + (x === 21 ? 1 : -1) * (y % 60 === 51 ? 8 : 3), y);
    }
  }
  for (let i = 0; i < 5; i++) {
    line(ctx, i < 3 ? ice : BLUE.edge, w - 124 + i * 12, 22, w - 117 + i * 12, 13, 5);
  }
  ctx.beginPath();
  ctx.arc(69, 65, 21, 0, TAU);
  ctx.strokeStyle = "#6098c9";
  ctx.lineWidth = 1.5;
  ctx.stroke();
  ctx.beginPath();
  ctx.ellipse(69, 65, 32, 9, -0.55, 0, TAU);
  ctx.strokeStyle = ice;
  ctx.stroke();
  sparkle(ctx, 69, 65, 14, "#d2f5ff");
  sparkle(ctx, 95, 49, 6, ice);
  label(ctx, "崩坏：星穹铁道 · 角色池一览", 112, 65, small ? 23 : 29, BLUE.light, small ? w - 150 : w - 404, 700);
  const x = small ? w / 2 : w - 156;
  const y = small ? 117 : 65;
  shape(ctx, x - 116, y - 17, 232, 34, -9, "#13243b", "#658cba");
  label(ctx, `${count} 名角色 // ${date}`, x, y, 15, ice, 206, 600, "center");
  line(ctx, "#466989", MARGIN, rule, w - MARGIN, rule);
  for (let i = MARGIN; i < w - MARGIN; i += 16) {
    line(ctx, "#749bc2", i, rule, i, rule - (i % 80 === MARGIN ? 7 : 3));
  }
  line(ctx, ice, MARGIN, rule, Math.min(184, w / 2), rule, 2);
  ctx.letterSpacing = "2px";
  label(ctx, "HOYO BOX TRACKER // OFFLINE EXPORT", w / 2, h - 40, 12, "#91b3d8", w - 86, 600, "center");
  ctx.letterSpacing = "0px";
}

function portrait(ctx, theme, character, image) {
  const blue = theme === BLUE;
  const gradient = ctx.createLinearGradient(0, 16, 0, 96);
  gradient.addColorStop(0, blue ? "#182c47" : "#3e302b");
  gradient.addColorStop(1, blue ? "#405f81" : "#826347");
  const radius = blue ? -10 : 10;
  shape(ctx, 17, 16, 82, 82, radius, gradient, theme.accent, 1.5);
  if (image) {
    ctx.save();
    shape(ctx, 19, 18, 78, 78, radius);
    ctx.clip();
    const side = Math.min(image.width, image.height);
    ctx.drawImage(image, (image.width - side) / 2, (image.height - side) / 2, side, side, 19, 18, 78, 78);
    ctx.restore();
  } else {
    label(ctx, Array.from(character.name)[0] || "?", 58, 57, 36, theme.light, 64, 600, "center");
  }
}

function card(ctx, game, character, image) {
  const theme = game === "starrail" ? BLUE : GOLD;
  const blue = theme === BLUE;
  const { name, rank, level, weapon_info: weapon, talents, panel } = character;
  const terms = GAMES[game];
  shape(ctx, 0, 0, CARD, HEIGHT, blue ? -14 : 13, theme.card, theme.edge);
  if (blue) {
    const color = ELEMENT[character.element] || theme.accent;
    line(ctx, color, 2, 16, 2, HEIGHT - 16, 4);
    line(ctx, "#7eaad4", CARD - 51, 1, CARD - 14, 1, 2);
    line(ctx, "#7eaad4", CARD - 14, 1, CARD - 1, 14, 2);
  } else {
    sparkle(ctx, CARD - 16, HEIGHT - 14, 5, "#90744c");
  }
  portrait(ctx, theme, character, image);
  label(ctx, name, 114, 30, 21, theme.light, 121, 700);
  shape(ctx, 244, 17, 99, 25, blue ? -5 : 13, theme.tag, theme.edge);
  label(ctx, `${rank}${terms.rank.unit} · Lv.${level}`, 293.5, 29.5, 13, theme.accent, 87, 600, "center");
  label(ctx, weapon?.name || `未装备${terms.weapon}`, 114, 60, 15, theme.light, 165, 500);
  if (weapon) {
    label(ctx, `${terms.refinement} ${weapon.refinement}`, 342, 60, 13, theme.accent, 55, 500, "right");
  }
  label(ctx, terms.talent, 114, 87, 13, theme.muted, 35);
  const step = Math.min(40, 184 / Math.max(talents.length, 1));
  if (!talents.length) label(ctx, "–", 162, 87, 15, theme.muted, 20);
  talents.forEach(({ level, bonus }, i) => {
    const x = 169 + step * i;
    if (i) label(ctx, "/", x - step / 2, 87, 13, theme.edge, 7, 500, "center");
    label(ctx, String(level + bonus), x, 87, 16, bonus > 0 ? theme.accent : theme.light,
      step - 7, bonus > 0 ? 700 : 500, "center");
  });
  line(ctx, theme.rule, 18, 111, 342, 111);
  if (blue) line(ctx, theme.accent, 18, 111, 49, 111, 2);
  else diamond(ctx, 180, 111, 4, theme.card, theme.edge);
  terms.quickStats.forEach(([type, title], i) => {
    const stat = panel.find((entry) => entry.property_type === type);
    const x = 18 + (i % 3) * 112;
    const y = 134 + Math.floor(i / 3) * 33;
    label(ctx, title, x, y, 13, theme.muted, 29);
    label(ctx, stat?.value || "–", x + 98, y, 15, theme.light, 66, 600, "right");
  });
  shape(ctx, 130, 186, 212, 27, blue ? -6 : 14, theme.tag);
  label(ctx, setLabel(game, character), 236, 199.5, 13, theme.accent, 194, 500, "center");
}

async function readPortrait(game, id, getAvatar) {
  try {
    const bytes = await getAvatar(game, id);
    if (bytes.byteLength) return await createImageBitmap(new Blob([bytes], { type: "image/png" }));
  } catch {
    // 缓存缺失或损坏只影响这一张头像。
  }
  return null;
}

export async function renderBoxImage(game, characters, date, getAvatar) {
  const grid = layout(characters.length);
  const { width, height, top, rows, cols } = grid;
  const canvas = document.createElement("canvas");
  canvas.width = width * SCALE;
  canvas.height = height * SCALE;
  try {
    const ctx = canvas.getContext("2d", { alpha: false });
    if (!ctx) throw new Error("无法创建导出画布");
    ctx.scale(SCALE, SCALE);
    ctx.imageSmoothingQuality = "high";
    const blue = game === "starrail";
    ctx.fillStyle = blue ? BLUE.background : GOLD.background;
    ctx.fillRect(0, 0, width, height);
    const frame = blue ? orbitalFrame : gildedFrame;
    frame(ctx, grid, characters.length, date);

    // 每行并发读取三张，及时释放解码后的头像，不随角色数累积。
    for (let row = 0; row < rows; row++) {
      const group = characters.slice(row * cols, (row + 1) * cols);
      const images = await Promise.all(group.map(({ id }) => readPortrait(game, id, getAvatar)));
      try {
        group.forEach((character, col) => {
          ctx.save();
          ctx.translate(MARGIN + col * (CARD + GAP), top + row * (HEIGHT + GAP));
          card(ctx, game, character, images[col]);
          ctx.restore();
        });
      } finally {
        images.forEach((image) => image?.close());
      }
    }
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
    if (!blob) throw new Error("无法生成 PNG，请减少导出角色数量后重试");
    if (blob.size > 32 * 1024 ** 2) throw new Error("图片超过 32 MiB，请筛选后分批导出");
    return new Uint8Array(await blob.arrayBuffer());
  } finally {
    canvas.width = canvas.height = 0;
  }
}
