// 角色池、角色面板与抽卡历史共用的离线 PNG 绘制工具。尺寸与编码限制对应 box_image.rs。
const SCALE = 2;
const TAU = Math.PI * 2;
const SANS = '"Segoe UI", "Microsoft YaHei UI", sans-serif';
export const SERIF = 'Georgia, "STZhongsong", "SimSun", serif';
export const RAIL_ELEMENT = {
  physical: "#b5c6de", fire: "#ff7063", ice: "#68dcfa", lightning: "#cc88ff",
  wind: "#57dbbb", quantum: "#8981ff", imaginary: "#ffd575",
};

export function localDate(date) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function checkSize(width, height) {
  if (Math.max(width, height) * SCALE > 32767 || width * height * SCALE ** 2 > 64 * 1024 ** 2) {
    throw new Error("图片尺寸过大，无法生成单张高清图片");
  }
}

export function line(ctx, color, x, y, endX, endY, thickness = 1) {
  ctx.beginPath();
  ctx.moveTo(x, y);
  ctx.lineTo(endX, endY);
  ctx.lineWidth = thickness;
  ctx.strokeStyle = color;
  ctx.stroke();
}

export function label(ctx, text, x, y, size, color, width, weight = 400, align = "left", font = SANS) {
  ctx.font = `${weight} ${size}px ${font}`;
  ctx.textAlign = align;
  ctx.textBaseline = "middle";
  ctx.fillStyle = color;
  text = String(text);
  if (ctx.measureText(text).width > width * 1.25) {
    const chars = Array.from(text);
    while (chars.length && ctx.measureText(chars.join("") + "…").width > width * 1.25) chars.pop();
    text = chars.join("") + "…";
  }
  ctx.fillText(text, x, y, width);
}

// 正值为圆角，负值为 45° 切角。路径同时供头像裁剪使用。
export function shape(ctx, x, y, w, h, corner, fill, edge, thickness = 1) {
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

export function gradient(ctx, x, y, dx, dy, ...colors) {
  const g = ctx.createLinearGradient(x, y, x + dx, y + dy);
  colors.forEach((color, i) => g.addColorStop(i / (colors.length - 1), color));
  return g;
}

export function glow(ctx, x, y, r, color) {
  const g = ctx.createRadialGradient(x, y, 0, x, y, r);
  g.addColorStop(0, color);
  g.addColorStop(1, color.slice(0, 7) + "00");
  ctx.fillStyle = g;
  ctx.fillRect(x - r, y - r, r * 2, r * 2);
}

export function paint(ctx, fill, edge, width = 1) {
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

export function polygon(ctx, points, fill, edge, width) {
  ctx.beginPath();
  ctx.moveTo(points[0], points[1]);
  for (let i = 2; i < points.length; i += 2) ctx.lineTo(points[i], points[i + 1]);
  ctx.closePath();
  paint(ctx, fill, edge, width);
}

export function circle(ctx, x, y, r, fill, edge, width) {
  ctx.beginPath();
  ctx.arc(x, y, r, 0, TAU);
  paint(ctx, fill, edge, width);
}

// 锁定星点分布，重复导出时背景不跳动。
export function sky(ctx, width, height, rail) {
  ctx.fillStyle = rail
    ? gradient(ctx, 0, 0, width, 0, "#0c1019", "#131721", "#0d111b")
    : gradient(ctx, 0, 0, 0, height, "#101727", "#151c31", "#202c45");
  ctx.fillRect(0, 0, width, height);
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
    const x = random() * width;
    const y = random() * height;
    const bright = !rail && y < 206;
    ctx.globalAlpha = (bright ? 0.85 : 0.23) * random();
    circle(ctx, x, y, 0.25 + random() ** 4 * 1.1, "#cadfff");
    if (bright && i % 11 === 0) sparkle(ctx, x, y, 2.7, "#fafbff");
  }
  ctx.globalAlpha = 1;
}

// 四角的圆心位于矩形顶点，弧线向内凹。
export function scallop(ctx, x, y, w, h, r, fill, edge, width) {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arc(x + w, y, r, Math.PI, TAU / 4, true);
  ctx.arc(x + w, y + h, r, -TAU / 4, -Math.PI, true);
  ctx.arc(x, y + h, r, 0, -TAU / 4, true);
  ctx.arc(x, y, r, TAU / 4, 0, true);
  ctx.closePath();
  paint(ctx, fill, edge, width);
}

export function diamond(ctx, x, y, r, fill, edge) {
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(Math.PI / 4);
  const half = r / Math.SQRT2;
  shape(ctx, -half, -half, 2 * half, 2 * half, 0, fill, edge);
  ctx.restore();
}

export function sparkle(ctx, x, y, r, color) {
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

export async function readBitmap(game, id, read) {
  try {
    const bytes = await read(game, id);
    if (bytes.byteLength) return await createImageBitmap(new Blob([bytes], { type: "image/png" }));
  } catch {
    // 缓存缺失或损坏只影响这一张图标。
  }
  return null;
}

export async function renderPng({ width, height }, draw) {
  const canvas = document.createElement("canvas");
  canvas.width = width * SCALE;
  canvas.height = height * SCALE;
  try {
    const ctx = canvas.getContext("2d", { alpha: false });
    if (!ctx) throw new Error("无法创建导出画布");
    ctx.scale(SCALE, SCALE);
    ctx.imageSmoothingQuality = "high";
    await draw(ctx);
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
    if (!blob) throw new Error("无法生成 PNG");
    if (blob.size > 32 * 1024 ** 2) throw new Error("图片超过 32 MiB，无法导出");
    return new Uint8Array(await blob.arrayBuffer());
  } finally {
    canvas.width = canvas.height = 0;
  }
}
