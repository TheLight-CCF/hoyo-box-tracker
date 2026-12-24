// 创建界面元素的小工具。接口返回的文字一律作为文本节点插入，不拼接 HTML。

/**
 * 创建元素。`on` 开头的属性是事件监听；值为 null、undefined 或 false 的属性与子节点会被忽略。
 */
export function h(tag, attributes = {}, ...children) {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (value == null || value === false) continue;
    if (name.startsWith("on")) element.addEventListener(name.slice(2), value);
    else element.setAttribute(name, value === true ? "" : value);
  }
  element.append(...children.flat(Infinity).filter((child) => child != null && child !== false));
  return element;
}

const SVG = "http://www.w3.org/2000/svg";

/** 在 index.html 中定义的图标。 */
export function icon(name) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(SVG, "use");
  use.setAttribute("href", `#icon-${name}`);
  svg.append(use);
  return svg;
}

/** 占满整个面板的提示：没有数据、没有结果或读取失败。 */
export function notice(title, text, action) {
  return h("div", { class: "notice" }, h("h2", {}, title), text && h("p", {}, text), action);
}

/** 毫秒时间戳 → `12-25 01:09`，不是今年时带上年份。 */
export function formatTime(millis) {
  const time = new Date(millis);
  const [month, day, hour, minute] = [
    time.getMonth() + 1,
    time.getDate(),
    time.getHours(),
    time.getMinutes(),
  ].map((part) => String(part).padStart(2, "0"));
  const year = time.getFullYear() === new Date().getFullYear() ? "" : `${time.getFullYear()}-`;
  return `${year}${month}-${day} ${hour}:${minute}`;
}
