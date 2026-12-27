# Hoyo Box Tracker

追踪《原神》与《崩坏：星穹铁道》国服账号角色池与配装变化的 Windows 桌面程序，使用 Rust 与 Tauri v2 编写。

- **角色**：查看全部角色的武器 / 光锥、面板、天赋 / 行迹与圣遗物 / 遗器词条，可搜索、筛选和排序。
- **变更**：每次同步与上一次的数据对比，记录新角色、命座 / 星魂、等级、天赋、武器与装备的变化。
- **抽卡历史**：查看各卡池的已垫抽数、平均出金与不歪率，以及每个五星的头像或图标、用了多少抽、是否歪了。可以用扫码登录的账号自动同步，无需启动游戏；也可以在本机的游戏内打开「历史记录」后读取游戏缓存，无需登录。官方只提供近期的记录，同步过的会一直保存在本机；缺少较早的记录时，可以点击「补全历史」重新拉取全部。
  - 《崩坏：星穹铁道》的自动同步来自米游社的「跃迁记录统计」，只有五星与已垫的抽数，没有抽取时间，数据可能延迟一两个小时；不可用时自动改读游戏缓存。两种数据分别保存，界面展示最近同步的一种。
- **AI 导出**：生成一段紧凑的 JSON，粘贴给大语言模型，询问配队或抽取建议，也可以保存为 `.json` 文件，不含 UID 与昵称。

数据只保存在本机。只有点击「同步」「同步抽卡」「读游戏缓存」或「扫码登录」时才会访问米游社或游戏的官方接口。版本检查使用独立的无 Cookie 客户端，启动检查默认关闭。

## 下载与安装

在 GitHub Releases 中提供两种版本，功能相同，区别只在于安装方式与数据位置：

| | 便携版 | 安装版 |
| --- | --- | --- |
| 文件 | `hoyo-box-tracker-v<版本>-windows-x64-portable.zip` | `hoyo-box-tracker-v<版本>-windows-x64-setup.exe` |
| 使用方式 | 解压到任意可写的文件夹，运行 `hoyo-box-tracker.exe` | 按中文向导安装，可选择安装目录，并在完成页选择是否创建桌面快捷方式 |
| 数据位置 | 程序旁边的 `data/` | `%APPDATA%\hoyo-box-tracker\data\` |
| 升级 | 用新版的文件覆盖旧文件，保留 `data/` | 直接运行新版安装程序，数据不受影响 |
| 卸载 | 删除整个文件夹 | 在 Windows 设置中卸载，默认保留数据；勾选「删除应用程序数据」则一并删除 |

- 便携版靠程序旁边的空文件 `.portable` 识别，**不要删除它**，否则程序会改用安装版的数据位置。便携版不要放在 `C:\Program Files` 等没有写入权限的目录。
- 安装程序可以只为当前用户安装，也可以为所有用户安装；使用管理员账户运行时会请求管理员权限。
- 两种版本都需要 WebView2 运行时。Windows 11 自带；缺少时安装版会自动下载，便携版需要自行安装。
- 程序没有代码签名，首次运行时 Windows SmartScreen 可能会拦截，需要点击「更多信息」→「仍要运行」。

## 检查更新

在「设置 → 关于」点击「检查更新」查看最新正式版和更新摘要。开启「启动时检查更新」后，每次启动只检查一次，有新版时点击底部提示里的「前往更新」即可查看。只有点击「立即更新」才会下载安装包。

- 便携版校验后只替换当前程序并重启，保留 `data/` 和 `.portable`。安装版会退出并打开安装向导。开发态只能检查版本和查看说明。
- 更新中转留空时使用 `https://update.123847.xyz`。连接失败时按自定义中转、默认中转、GitHub 的顺序尝试。程序会用同版 `SHA256SUMS.txt` 核对安装包。清单和安装包来自同一来源，请只使用可信的 HTTPS 中转。

## 数据存放在哪里

首次使用时自动创建 `data/`：

| 运行方式 | `data/` 所在的目录 |
| --- | --- |
| 便携版 | 程序所在的文件夹 |
| 安装版 | `%APPDATA%\hoyo-box-tracker\` |
| 从源码运行 | 项目根目录 |

| 路径 | 内容 |
| --- | --- |
| `data/tracker.db` | 角色快照、变更记录与抽卡记录（SQLite） |
| `data/settings.json` | 关闭主窗口时的行为、启动检查开关和更新中转地址 |
| `data/credentials.json` | 米游社登录凭证，**明文保存** |
| `data/avatars/` | 角色头像与武器 / 光锥图标的缓存，删除后会在下次同步时重新下载 |

- **搬家或备份**：先关闭程序，再复制 `data/`。便携版直接复制整个文件夹即可，注意带上 `.portable`。
- **在两种版本之间切换**：关闭程序后，把 `data/` 复制到另一种版本的对应目录。
- **分享程序**：只分享下载到的原始文件，不要分享用过的便携版文件夹。`data/credentials.json` 等同于登录状态，不要交给别人。
- **从源码目录运行**：`target/` 中的程序改用项目根目录的 `data/`，因此开发版与构建出的程序共用数据，`cargo clean` 也不会删除它。

界面自身的缓存位于 `%LOCALAPPDATA%\local.hoyo-box-tracker`，不含账号数据，可以随时删除。

## 从源码运行

需要 Rust（MSVC 工具链）与 WebView2 运行时（Windows 11 自带）。界面是原生 JavaScript 与 CSS，不需要 Node.js 或打包步骤。

```powershell
cargo run -p hoyo-box-tracker
```

## 构建

首次构建前安装 Tauri 命令行工具：

```powershell
cargo install tauri-cli --version "^2" --locked
```

只构建程序，产物是 `target/release/hoyo-box-tracker.exe`：

```powershell
cargo tauri build --no-bundle
```

单独复制这个 `.exe` 时会使用安装版的数据位置；要改为便携版，在它旁边新建一个名为 `.portable` 的空文件。

构建发布用的便携版与安装版，输出到 `dist-release/`。版本号取自 `Cargo.toml`，首次运行时会下载 NSIS：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package-release.ps1
```

发布时将 `dist-release/` 中的便携压缩包、安装程序和 `SHA256SUMS.txt` 一起上传至同一个 GitHub Release。缺少清单或校验失败会阻止安装。

## 测试

```powershell
cargo test --workspace
```

```powershell
cargo clippy --workspace --all-targets
```

```powershell
node --test tests/ui/*.test.mjs
```

测试使用 `data/raw_samples/` 中的真实样本。样本含账号数据，不会入库；首次测试前先扫码登录，再运行 `cargo run --example test_fetch` 拉取一次。界面规则的测试需要 Node.js 24 或更高版本。
