// 一款游戏的工作区：左侧是角色列表、变更记录、抽卡历史或 AI 导出，右侧是共用的角色详情。
//
// 两款游戏各有一个实例，切换游戏时只切换显隐，因此各自的滚动位置、筛选条件与选中的角色都会
// 保留。

import { createBox } from "./box.js";
import { h } from "./dom.js";
import { createExport } from "./export.js";
import { createGacha } from "./gacha.js";
import { createInspector } from "./inspector.js";
import { getBox } from "./ipc.js";
import { createTimeline } from "./timeline.js";

/** `session` 供抽卡历史查询登录状态与发起登录，见 main.js。 */
export function createWorkspace(game, session) {
  const inspector = createInspector(game, {
    onStep: (delta) => views.box.step(delta),
    onClose: () => views.box.deselect(),
  });
  const views = {
    box: createBox(game, { onSelect: inspector.open }),
    events: createTimeline(game, {
      find: (id) => views.box.character(id),
      onSelect: (id) => views.box.select(id),
    }),
    gacha: createGacha(game, session),
    export: createExport(game),
  };
  const element = h(
    "section",
    { class: "workspace", hidden: true },
    Object.values(views).map((view) => view.element),
    inspector.element,
  );
  /** 数据已更新、下次打开时需要重新读取的视图。 */
  const outdated = new Set();
  let current = "box";

  async function show(name) {
    current = name;
    for (const [key, view] of Object.entries(views)) view.element.hidden = key !== name;
    if (outdated.delete(name)) await views[name].load();
  }

  return {
    element,
    show,

    /**
     * 重新读取本地数据，返回数据所属的 UID。从未同步过或读取失败时，展示 `emptyNotice()` 或
     * `errorNotice(err)` 返回的提示。
     */
    get syncing() { return views.gacha.syncing; },

    async refresh({ emptyNotice, errorNotice, allViews }) {
      let uid = null;
      try {
        const data = await getBox(game);
        uid = data.uid;
        if (data.synced_at === null) views.box.showNotice(emptyNotice());
        else views.box.render(data.characters);
      } catch (err) {
        views.box.showNotice(errorNotice(err));
      }
      await inspector.refresh(views.box.character);
      if (allViews) {
        await Promise.all([views.events.load(), views.gacha.load(), views.export.load()]);
        return uid;
      }
      outdated.add("events").add("gacha").add("export");
      await show(current);
      return uid;
    },

    focusSearch: () => views.box.focusSearch(),

    /** Ctrl+A：只选中导出的文字，不会带上命令栏中的 UID 与昵称。其他视图没有可全选的内容。 */
    selectAll() {
      if (current === "export") views.export.selectAll();
    },

    /** Esc：先关闭详情面板，再清空搜索。 */
    dismiss() {
      if (inspector.isOpen) inspector.close();
      else views.box.clearSearch();
    },
  };
}
