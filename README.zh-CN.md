# ORPHEUS

[![Build](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Release](https://img.shields.io/github/v/release/leafall903/ORPHEUS)](https://github.com/leafall903/ORPHEUS/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)

[English](README.md) · [Releases](https://github.com/leafall903/ORPHEUS/releases) · [架构文档](docs/NATIVE_SERVER_ARCHITECTURE.md) · [Lua Mod 文档](docs/LUA_MOD_API.md) · [进度状态](docs/STATE.md) · [路线图](docs/ROADMAP.md)

《守望先锋 1》（`1.74.0.0.104319`）开源服务端，使用 Rust 编写。包含本地战网登录、大厅与 62.5 Hz 对局服（支持训练靶场、怪鼠复仇与自定义房间），首次启动直接从本地 1.74 客户端提取所需数据，支持创意工坊脚本（`.ow`）、Lua 5.4 Mod 与网页 3D 调试视图。

[![场景检查器](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

## 快速开始

需要 Windows 与本地 Overwatch `1.74.0.0.104319` 客户端（`_retail_\Overwatch.exe`）。

前往 [Releases](https://github.com/leafall903/ORPHEUS/releases) 下载最新压缩包，解压后在目录中运行：

```powershell
.\orpheus.exe play --game "D:\Overwatch" --windowed
```

`--game` 仅首次运行需要指定，之后会自动记住路径，提取的运行数据缓存在 `%LOCALAPPDATA%\ORPHEUS\runtime-104319`。如果客户端停在登录界面，输入任意账号密码即可进入主菜单。加上 `--debug-port 3726 --debug-control` 可在 `http://127.0.0.1:3726` 打开网页 3D 视图与房间控制台。

## 源码编译

需要 Rust `1.85+` 与 x64 MSVC Build Tools，在仓库根目录执行：

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS

cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play --windowed --debug-port 3726 --debug-control
```

加载创意工坊或 Lua Mod（对局期间在服务端终端输入 `reload` 回车可热重载）：

```powershell
.\orpheus.exe play --workshop-script assets/workshop/parkour_and_arena.ow --mod-script assets/mods/custom_skins.lua
```

## 独立开服与常用命令

```powershell
orpheus serve --host 192.168.1.10   # 仅启动服务端（默认绑定 127.0.0.1）
orpheus host                        # 监听局域网网卡开服
orpheus join 192.168.1.10:1119      # 用本机客户端连接指定服务器
orpheus doctor                      # 检查客户端路径、缓存与本地端口
cargo test --locked --workspace     # 运行测试套件（无需游戏文件）
```

Linux / Steam Proton 手动注入见 [docs/PROTON_HELPER.md](docs/PROTON_HELPER.md)。

## 文档与协议

- [架构文档](docs/NATIVE_SERVER_ARCHITECTURE.md) · [运行包指南](data/README.md) · [Lua Mod 文档](docs/LUA_MOD_API.md) · [行为契约](docs/BEHAVIOR_CONTRACTS.md) · [进度状态](docs/STATE.md) · [路线图](docs/ROADMAP.md) · [分支说明](docs/BRANCH_TRANSITION.md) · [贡献指南](CONTRIBUTING.md)
- 采用 [MIT 协议](LICENSE) 开源（上游研究致谢见 [CREDITS.md](CREDITS.md)）。本项目为独立社区开源项目，与暴雪娱乐无隶属关系，仓库不包含任何游戏资源或密钥。
