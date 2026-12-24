// 导出供大语言模型阅读的账号概况。

import { h, icon, notice } from "./dom.js";
import { exportAiContext } from "./ipc.js";
import { toast } from "./toast.js";

export function createExport(game) {
  let context = "";
  const text = h("pre", { class: "selectable", tabindex: "0" });
  const size = h("span", { class: "muted" });
  const toolbar = h(
    "div",
    { class: "toolbar" },
    h("p", {}, "粘贴给大语言模型，询问配队或抽取建议。只含角色与配装，不含 UID 和昵称。"),
    size,
    h("button", { class: "button", onclick: copy }, icon("copy"), "复制"),
  );
  const pane = h("div", { class: "scroll export" });

  async function copy() {
    try {
      await navigator.clipboard.writeText(context);
      toast("已复制到剪贴板");
    } catch {
      toast("无法访问剪贴板，请选中文字后按 Ctrl+C 复制", { error: true });
    }
  }

  return {
    element: h("div", { class: "view" }, toolbar, pane),

    async load() {
      try {
        context = await exportAiContext(game);
      } catch (err) {
        toolbar.hidden = true;
        pane.replaceChildren(notice("暂时无法导出", err.message));
        return;
      }
      toolbar.hidden = false;
      size.textContent = `${context.length.toLocaleString()} 字符`;
      // 每名角色单独一行，便于阅读。JSON 中的换行不影响含义，复制按钮仍复制最紧凑的原文。
      text.textContent = context.replaceAll("],[", "],\n[").replace('"rows":[', '"rows":[\n');
      pane.replaceChildren(text);
    },

    selectAll: () => getSelection().selectAllChildren(text),
  };
}
