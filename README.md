# Hoyo Box Tracker

追踪《原神》与《崩坏：星穹铁道》国服账号角色池与配装变化的 Windows 桌面程序，使用 Rust 与 Tauri v2 编写。

- **角色**：查看全部角色的武器 / 光锥、面板、天赋 / 行迹与圣遗物 / 遗器词条，可搜索、筛选和排序。
- **变更**：每次同步与上一次的数据对比，记录新角色、命座 / 星魂、等级、天赋、武器与装备的变化。
- **AI 导出**：生成一段紧凑的 JSON，粘贴给大语言模型，询问配队或抽取建议，不含 UID 与昵称。

数据只保存在本机。程序不会在后台联网，只有点击「同步」或「扫码登录」时才会访问米游社。

## 从源码运行

需要 Rust（MSVC 工具链）与 WebView2 运行时（Windows 11 自带）。界面是原生 JavaScript 与 CSS，不需要 Node.js 或打包步骤。

```powershell
cargo run -p hoyo-box-tracker
```

## 构建独立程序

首次构建前安装 Tauri 命令行工具：

```powershell
cargo install tauri-cli --version "^2" --locked
```

```powershell
cargo tauri build --no-bundle
```

产物是 `target/release/hoyo-box-tracker.exe`，无需安装，可以复制到任意文件夹运行。

## 数据存放在哪里

数据都在程序旁边的 `data/` 中，首次使用时自动创建：

| 路径 | 内容 |
| --- | --- |
| `data/tracker.db` | 角色快照与变更记录（SQLite） |
| `data/credentials.json` | 米游社登录凭证，**明文保存** |
| `data/avatars/` | 角色头像缓存，删除后会在下次同步时重新下载 |

- **搬家或备份**：先关闭程序，再把 `.exe` 与 `data/` 一起复制。只复制 `.exe` 会从空白数据开始。
- **分享程序**：只发送 `.exe`。`data/credentials.json` 等同于登录状态，不要交给别人。
- **从源码目录运行**：`target/` 中的程序改用项目根目录的 `data/`，因此开发版与构建出的程序共用数据，`cargo clean` 也不会删除它。

界面自身的缓存位于 `%LOCALAPPDATA%\local.hoyo-box-tracker`，不含账号数据，可以随时删除。

## 测试

```powershell
cargo test --workspace
```

```powershell
cargo clippy --workspace --all-targets
```

```powershell
node --test tests/ui/games.test.mjs
```

测试使用 `data/raw_samples/` 中的真实样本。样本含账号数据，不会入库；首次测试前先扫码登录，再运行 `cargo run --example test_fetch` 拉取一次。界面规则的测试需要 Node.js 24 或更高版本。
