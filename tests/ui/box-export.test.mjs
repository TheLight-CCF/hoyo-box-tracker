// 不需要真实样本、桌面窗口或系统剪贴板。
import assert from "node:assert/strict";
import { test } from "node:test";
import { layout, localDate, renderBoxImage, setLabel } from "../../ui/box-export.js";

test("导出日期按本地日历计算，网格最多三列，末行按需增加高度", () => {
  assert.equal(localDate(new Date(2026, 0, 2, 0, 1)), "2026-01-02");
  assert.deepEqual([1, 2, 3, 4].map((n) => layout(n).cols), [1, 2, 3, 3]);
  assert.equal(layout(3).width, layout(4).width);
  assert.equal(layout(4).height, layout(6).height);
  assert.ok(layout(4).height > layout(3).height);
  assert.throws(() => layout(0));
  assert.throws(() => layout(1000));
});

test("套装显示激活件数，保留两件套组合和散件状态", () => {
  const gear = (name, count) => ({ name, count });
  assert.equal(setLabel("genshin", { sets: [gear("黄金剧团", 5)] }), "黄金剧团 4件套");
  assert.equal(setLabel("genshin", { sets: [gear("昔日宗室之仪", 3), gear("黄金剧团", 2)] }), "宗室 2 + 黄金 2");
  assert.equal(setLabel("starrail", { sets: [gear("铁骑", 4), gear("劫火", 2)] }), "铁骑 4 + 劫火 2");
  assert.equal(setLabel("starrail", { sets: [], equip_count: 1 }), "散件 1 件");
});

// 记录 Canvas 的文字、坐标变换和图片调用，验证传给绘图层的内容。
for (const game of ["genshin", "starrail"]) {
  test(`${game}：按传入顺序离线绘制，缺图回退且隐藏 UID`, async (t) => {
    const calls = [];
    const ctx = new Proxy({
      measureText: (str) => ({ width: str.length * 9 }),
      createLinearGradient: () => ({ addColorStop() {} }),
    }, {
      get(obj, key) {
        return obj[key] ?? ((...args) => calls.push([key, ...args, obj.fillStyle]));
      },
    });
    const canvas = {
      getContext: () => ctx,
      toBlob(resolve, type) {
        assert.equal(type, "image/png");
        assert.equal(this.width, layout(4).width * 2);
        assert.equal(this.height, layout(4).height * 2);
        resolve(new Blob(["mock"]));
      },
    };
    let closed = 0;
    globalThis.document = { createElement: () => canvas };
    globalThis.createImageBitmap = async () => ({ width: 32, height: 32, close: () => closed++ });
    t.after(() => {
      delete globalThis.document;
      delete globalThis.createImageBitmap;
    });
    const input = [4, 2, 8, 1].map((id) => ({
      id, name: `角色${id}`, uid: "123456789", rank: 2, level: 80, element: "ice",
      talents: [{ level: 10, bonus: 2 }], sets: [], equip_count: 0, panel: [],
      weapon_info: { name: "长名称".repeat(20), refinement: 3 },
    }));
    const reads = [];
    await renderBoxImage(game, input, "2026-01-02", async (which, id) => {
      assert.equal(which, game);
      reads.push(id);
      if (id === 2) throw new Error("缺图");
      return id === 4 ? new Uint8Array([1]) : new Uint8Array();
    });
    const labels = calls.filter(([key]) => key === "fillText").map((entry) => entry[1]);
    assert.deepEqual(reads, [4, 2, 8, 1]);
    assert.deepEqual(labels.filter((v) => /^角色\d$/.test(v)), ["角色4", "角色2", "角色8", "角色1"]);
    assert.equal(labels.filter((v) => v === "角").length, 3);
    assert.equal(closed, 1);
    assert.equal(canvas.width, 0);
    assert.ok(!labels.join("").includes("123456789"));
    assert.ok(labels.some((v) => v.endsWith("…")));
    assert.ok(labels.includes(game === "genshin" ? "精通" : "击破"));
    const boost = calls.find(([key, value]) => key === "fillText" && value === "12");
    assert.equal(boost.at(-1), game === "genshin" ? "#f1ce8d" : "#95dfff");
  });
}
