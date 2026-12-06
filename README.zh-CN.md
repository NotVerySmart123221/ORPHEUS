# ORPHEUS

[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Public source checks](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

[English](README.md) · [架构文档](docs/NATIVE_SERVER_ARCHITECTURE.md) · [运行包指南](data/README.md) · [Lua Mod 文档](docs/LUA_MOD_API.md) · [进度状态](docs/STATE.md) · [路线图](docs/ROADMAP.md)

**ORPHEUS** 是面向 **《守望先锋 1》（零售版 1.74.0.0.104319）** 的开源纯 Rust 专用服务端复刻项目。

- **原生 ECS 与 StateScript（`orpheus-sim`、`orpheus-statescript`）：** 基于 Bevy ECS 与每房间独立驻留 OS 线程（`orpheus-room-<id>`）的 62.5 Hz 权威模拟，支持多胶囊骨骼受击盒、投射物、护盾与 32 英雄通用启动/战斗。
- **零外部依赖 104319 CASC 自动派生（`orpheus-casc`、`orpheus-stu`、`orpheus-assets`）：** 直接读取本地 1.74 客户端目录自动派生并缓存完整运行包（免 `.NET`、免 Python、免抓包），配合纯 Rust 客户端中继 `orpheus-relay`（`owwfd_relay.dll`）。
- **三层零冲突扩展（`orpheus-workshop`、`orpheus-lua-mod`）：** 原生 OW1 创意工坊规则（`--workshop-script`）与沙盒化 Lua 5.4 Super-Mod 叠加层（`--mod-script`，ABI v3，支持中英文 `!skin <名称或GUID>` 与终端 `reload` 热重载）。
- **Loopback Web 3D 查看器与房主操作台（`orpheus-inspector`）：** 零外部依赖浏览器实时透视碰撞网格、射线、StateScript VM 状态与房间单步控制（`--features inspector --debug-port 3726 --debug-control`）。

[![场景检查器预览](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

---

## 快速开始

环境要求：**Windows**、**Git**、**Rust `>= 1.85.0`**、**x64 MSVC Build Tools** 及本地合法持有的 **Overwatch 1.74.0.0.104319** 安装目录。

```powershell
# 一键自动派生运行包、编译服务端并启动 Overwatch.exe
.\scripts\PLAY_ORPHEUS.cmd

# 或直接使用统一 CLI（同时加载原生 OW1 创意工坊与 Lua 5.4 Super-Mod）
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --workshop-script assets/workshop/parkour_and_arena.ow `
  --mod-script assets/mods/custom_skins.lua `
  --mod-script assets/mods/one_key_ultimate.lua
```

**独立开服 / 局域网联机 / Linux Proton：**

```powershell
# 绑定局域网地址开服（默认 127.0.0.1）
orpheus serve --host 192.168.1.10 --debug-port 3726 --debug-control --log-level info

# 房主 / 联机 / Linux Proton 辅助
orpheus host
orpheus join 192.168.1.10:1119
orpheus proton --help
```

对局期间在服务端终端输入 `reload` + 回车即可实时热重载 Lua Mod。详见 [data/README.md](data/README.md) 与 [docs/LUA_MOD_API.md](docs/LUA_MOD_API.md)。

---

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
- **文档：** [架构与边界](docs/NATIVE_SERVER_ARCHITECTURE.md) · [行为契约](docs/BEHAVIOR_CONTRACTS.md) · [进度与对等状态](docs/STATE.md) · [路线图](docs/ROADMAP.md) · [贡献指南](CONTRIBUTING.md)
- **许可：** [MIT 协议](LICENSE)，上游研究与致谢记录见 [CREDITS.md](CREDITS.md)。ORPHEUS 为独立游戏保存与协议研究项目，与暴雪娱乐无任何隶属关系。严禁向仓库提交游戏客户端、商业资源、密钥、凭据或原始抓包。
