// 窗口底部的操作结果。同一时间只显示一条，新的取代旧的。

import { h, icon } from "./dom.js";

const DURATION_MS = 6000;

const container = document.querySelector("#toasts");

/**
 * 显示一条提示，数段文字各占一行。`action` 是可选的后续操作 `{ label, run }`；
 * `error` 为 true 时不会自动消失，等用户看过后关闭。
 */
export function toast(text, { error = false, action } = {}) {
  const lines = [text].flat();
  const element = h(
    "div",
    { class: "toast", "data-error": error },
    icon(error ? "alert" : "check"),
    h(
      "div",
      { class: "selectable" },
      lines.map((line) => h("p", {}, line)),
    ),
    action && h("button", { class: "button", onclick: () => (close(), action.run()) }, action.label),
    h("button", { class: "icon-button", title: "关闭", "aria-label": "关闭", onclick: close }, icon("close")),
  );
  function close() {
    element.remove();
  }
  container.replaceChildren(element);
  if (!error) setTimeout(close, DURATION_MS);
}
