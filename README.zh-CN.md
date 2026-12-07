# ORPHEUS

[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Public source checks](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Latest Release](https://img.shields.io/github/v/release/leafall903/ORPHEUS)](https://github.com/leafall903/ORPHEUS/releases)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

[English](README.md) · [发布页 Releases](https://github.com/leafall903/ORPHEUS/releases) · [架构文档](docs/NATIVE_SERVER_ARCHITECTURE.md) · [运行包指南](data/README.md) · [Lua Mod 文档](docs/LUA_MOD_API.md) · [进度状态](docs/STATE.md) · [路线图](docs/ROADMAP.md)

**ORPHEUS** 是面向 **《守望先锋 1》（零售版 1.74.0.0.104319）** 的开源 100% 纯 Rust 专用服务端复刻项目。

- **原生单世界 ECS 与 StateScript（`orpheus-sim`、`orpheus-statescript`）：** 基于 Bevy ECS 与每房间独立 OS 线程（`orpheus-room-<id>`）的 62.5 Hz 权威模拟，支持多胶囊骨骼受击盒、投射物、护盾与 32 英雄通用 StateScript 执行。
- **零外部依赖 104319 CASC 自动派生（`orpheus-casc`、`orpheus-stu`、`orpheus-assets`）：** 直接读取本地 1.74 客户端目录自动派生并缓存完整运行包（免 `.NET`、免 Python、免抓包），配合纯 Rust 客户端中继 `orpheus-relay`（`owwfd_relay.dll`）。
- **三层零冲突扩展（`orpheus-workshop`、`orpheus-lua-mod`）：** 原生 OW1 创意工坊规则（`--workshop-script`）与沙盒化 Lua 5.4 Super-Mod 叠加层（`--mod-script`，ABI v3，支持中英文 `!skin <名称或GUID>` 与终端 `reload` 热重载）。
- **Loopback Web 3D 查看器与房主操作台（`orpheus-inspector`）：** 零外部依赖浏览器实时透视碰撞网格、射线、StateScript VM 状态与房间单步控制（`--debug-port 3726 --debug-control`）。

[![场景检查器预览](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

---

## 如何启动并进入游戏

### 前置准备

只需本地合法持有一份 **Overwatch 1（1.74.0.0.104319）** 客户端目录（目录内包含 `.build.info` 和 `_retail_\Overwatch.exe`）。

### 方式一：直接下载 GitHub Release 预编译包启动（推荐，无需安装 Rust）

1. 前往 [GitHub Releases](https://github.com/leafall903/ORPHEUS/releases) 下载最新的 `orpheus-v*-windows-x86_64.zip` 并解压，确保 `orpheus.exe`、`owwfd_relay.dll` 和 `assets/` 在同一文件夹内。
2. 在解压目录打开 PowerShell 运行：

```powershell
# 首次启动（如果游戏未自动识别，用 --game 指定一次 1.74 目录，后续会自动记住）
.\orpheus.exe play --game "D:\Overwatch" --windowed --debug-port 3726 --debug-control

# 以后每次启动直接运行
.\orpheus.exe play --windowed --debug-port 3726 --debug-control
```

3. **进入游戏步骤：**
   - 首次运行会自动从本地客户端派生 104319 运行包并缓存到 `%LOCALAPPDATA%\ORPHEUS\runtime-104319`，随后自动启动本地服务端、注入 `owwfd_relay.dll` 并拉起 `Overwatch.exe`。
   - 游戏启动后会直连本地 `127.0.0.1`（若弹出登录界面，随意输入任意账号密码点击登录即可进入主菜单，不连接暴雪官方服务器）。
   - 进入主菜单后即可体验 **训练靶场（Practice Range）**、**怪鼠复仇（Junkenstein's Revenge）** 或 **自定义比赛（Game Browser）**。
   - 浏览器打开 `http://127.0.0.1:3726` 即可使用实时 3D 场景查看器与房主控制台。

### 方式二：开发者从源码编译启动

需要 **Windows**、**Git**、**Rust `>= 1.85.0`** 与 **Visual Studio x64 MSVC 生成工具**。

> **注意：** 请务必在**仓库根目录**（`ORPHEUS\`）下执行 `cargo` 命令，**不要**加 `--manifest-path rust/Cargo.toml`。

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS

# 纯净原版启动（自动派生运行包、编译服务端并启动 Overwatch.exe）
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --windowed --debug-port 3726 --debug-control

# 加载原生 OW1 创意工坊 (.ow) 与 Lua 5.4 Super-Mod 启动
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --windowed --debug-port 3726 --debug-control `
  --workshop-script assets/workshop/parkour_and_arena.ow `
  --mod-script assets/mods/custom_skins.lua `
  --mod-script assets/mods/one_key_ultimate.lua
```

对局期间在服务端终端输入 `reload` + 回车即可实时热重载 Lua Mod。详见 [data/README.md](data/README.md) 与 [docs/LUA_MOD_API.md](docs/LUA_MOD_API.md)。

### 方式三：独立开服 / 局域网联机 / 诊断自检

```powershell
# 环境与运行包自检
.\orpheus.exe doctor --game "D:\Overwatch"

# 查看当前同步版本号与构建修订号
.\orpheus.exe --version

# 仅启动服务端并绑定局域网 IP（默认 127.0.0.1）
.\orpheus.exe serve --host 192.168.1.10 --debug-port 3726 --debug-control --log-level info

# 局域网房主 / 加入别人服务器 / Linux Proton 辅助
.\orpheus.exe host
.\orpheus.exe join 192.168.1.10:1119
orpheus proton --help
```

---

## 版本号与自动发布机制

- 每次编译均通过 `rust/build.rs` 自动注入与 Git 同步的构建版本号（干净提交为 `0.1.X+r<修订数>.<短SHA>`，本地未提交修改自动附带 `.dev.<指纹>`）。
- 每次向 `rust` 分支合入 Pull Request 时，GitHub Actions 会自动递增 `Cargo.toml` / `Cargo.lock` 版本号、同步提交并打标签回 `rust` 分支，自动构建发布新版 Windows x64 [GitHub Release](https://github.com/leafall903/ORPHEUS/releases)，并自动清理旧版，始终仅保留最新一个 Release。

## 运行测试

公开工作区测试无需游戏客户端文件即可直接运行：

```powershell
cargo test --locked --workspace
cargo run --bin orpheus -- test-affected --run
```

104319 实机数据测试（`--ignored`）与完整 CI 门禁见 [CONTRIBUTING.md](CONTRIBUTING.md)。

---

## 文档与许可

- **分支：** [`rust`](https://github.com/leafall903/ORPHEUS/tree/rust)（默认活跃开发分支）· [`python`](https://github.com/leafall903/ORPHEUS/tree/python)（历史参考归档）。[分支说明](docs/BRANCH_TRANSITION.md)
- **文档：** [架构与边界](docs/NATIVE_SERVER_ARCHITECTURE.md) · [行为契约](docs/BEHAVIOR_CONTRACTS.md) · [Proton 指南](docs/PROTON_HELPER.md) · [进度与对等状态](docs/STATE.md) · [路线图](docs/ROADMAP.md) · [贡献指南](CONTRIBUTING.md)
- **许可：** [MIT 协议](LICENSE)，上游研究与致谢记录见 [CREDITS.md](CREDITS.md)。ORPHEUS 为独立游戏保存与协议研究项目，与暴雪娱乐无任何隶属关系。严禁向仓库提交游戏客户端、商业资源、密钥、凭据或原始抓包。
