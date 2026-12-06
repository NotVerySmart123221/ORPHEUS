# ORPHEUS

[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Public source checks](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

[English](README.md) · [快速上手与启动指南](#快速上手构建运行包并启动游戏windows) · [Web 3D 查看器](#交互式网页-3d-场景查看器与实时调试器) · [Lua 5.4 Mod 工坊](#lua-54-mod-与地图工坊系统) · [当前进度](#当前进度) · [参与贡献](#参与贡献) · [Discord](https://discord.gg/tqukqjAk7)

**ORPHEUS 是面向《守望先锋 1》零售版 1.74.0.0.104319 的独立开源 Rust 专用服务端复刻项目。** 项目面向协议研究、自定义地图工坊（Mod）开发与游戏保存，内置高频 Bevy ECS 战斗物理模拟、**交互式网页 3D 场景查看器（Web 3D Viewer）** 以及 **沙盒化 Lua 5.4 Mod / 工坊脚本虚拟机**。

- **Rust ECS 房间模拟与通用 StateScript VM。** 基于纯数据 Bevy ECS（`orpheus-sim`）与统一 `EntityScriptHost`，在每房间独立驻留 OS 线程（`orpheus-room-<id>`）上驱动 62.5 Hz 房间物理、骨骼多胶囊体受击盒、飞行物、护盾部署物以及全部 32 名英雄的通用启动与技能逻辑；底层拆分为 `orpheus-wire`、`orpheus-collision`、`orpheus-runtime`、`orpheus-statescript`、`orpheus-relay`（纯 Rust `owwfd_relay.dll`）等无环独立 crate。
- **交互式网页 3D 场景查看器与房主操作台（`--debug-port`、`--debug-control`）。** 零外部依赖浏览器原生运行，提供 **3D 自由旋转缩放透视视口（`X / Y / Z`）** 与正交俯视/立面三视图，实时透视地图碰撞三角网、3D 包围盒、角色胶囊体、武器/脚本射线、AI 巡逻路径、StateScript VM 状态、房间暂停/单步调试，以及 Loopback 安全边界内的房主操作台（系统广播、踢人、清 Bot、实时改 `time_scale`/阶段、一键热重载工坊/Lua Mod 栈）。
- **三层零冲突扩展体系（`orpheus-workshop` + `orpheus-lua-mod` ABI v3）。** 原生 OW1 创意工坊引擎（数组、HUD 文本、Chase Variable Over Time / At Rate）与凌驾其上的多脚本 Lua 5.4 Super-Mod 叠加层零冲突共存，支持中英文皮肤名模糊反查（`!skin <名称或GUID>`）、金武覆写、一键大招与无感热重载。
- **无需安装游戏即可运行测试。** 公开工作区回归测试完全基于合成夹具运行，开箱即测。

[![场景检查器在合成场景中展示巡逻路径、射线、碰撞网格和服务端耗时](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

*项目内置的 Web 3D 场景查看器与调试面板（合成竞技场与耗时示例）。[查看静态截图](docs/assets/scene-inspector.png)。*

**分支说明。** [`rust`](https://github.com/leafall903/ORPHEUS/tree/rust) 是 GitHub 默认主分支，也是当前全部活跃开发的目标分支；[`python`](https://github.com/leafall903/ORPHEUS/tree/python) 归档保留旧版 Python 参考服务端、启动器、提取脚本与早期参考测试（已停止维护）。详见 [分支指南](docs/BRANCH_TRANSITION.md)。

---

## 交互式网页 3D 场景查看器与实时调试器

使用 `--features inspector` 编译（`scripts/setup_and_play.ps1` 默认自动开启）并传入 `--debug-port 3726`，即可在浏览器打开 **`http://127.0.0.1:3726/`** 实时查看服务端三维物理与脚本运行态：

- **交互式 3D 旋转视口 + 双正交投影视图：** 全宽 **3D Orbit（`X / Y / Z`）** 透视画布支持鼠标拖拽自由旋转视角、滚轮无级缩放与一键复位，并与下方 **俯视图（`X / Z`）**、**立面图（`X / Y`）** 实时联动。
- **三维碰撞网格与弹道射线透视：** 支持按任意 `(X, Y, Z)` 坐标或锁定任意在场玩家/机器人实时采样地图碰撞三角网格、宽相接触包围盒（AABB）、地面探测射线、接触法线、命中判定射线/StateScript 射线，并提供 `/api/debug/v1/collision-compare` 双碰撞引擎对比接口。
- **StateScript VM 实时检视与性能遥测：** 实时展开房间内任意实体的 StateScript 图实例树、活跃状态节点与同步变量，同时展示工作线程 Tick 耗时分位数与房间故障隔离记录。
- **房间时间控制与房主实时操作台（`--debug-control`）：** 直接在 Loopback 网页工具栏对活跃房间执行 **暂停（Pause）**、**逐帧单步推进（Step 1..60 ticks）**、**系统广播**、**踢出玩家**、**清理 Bot**、**实时调整 `time_scale` / 比赛阶段**，以及**一键热重载 Workshop / Lua Super-Mod 栈**。

```powershell
cargo run --locked --features inspector,lua-mods --bin orpheus -- serve --data-dir 'C:\path\to\local-state' --debug-port 3726 --debug-control --log-level info
```

---

## 三层零冲突扩展体系：原生 OW1 创意工坊 + Lua 5.4 Super-Mod（ABI v3）

ORPHEUS 采用严格确定性的**三层分层扩展架构**，让原版模式、原生守望先锋 1 创意工坊与凌驾其上的高权限 Lua 5.4 Super-Mod 同开零冲突：

1. **Layer 1 — 纯数据 ECS 与 104319 原版 StateScript**（`orpheus-sim`、`orpheus-statescript`）：每房间独立工作线程 + Windows 1ms 定时器守卫 + 载荷即刻裸 ACK 的 62.5 Hz 权威模拟。
2. **Layer 2 — 原生 OW1 创意工坊引擎（`--workshop-script <file.ow>`，`orpheus-workshop`）**：直接解析执行守望先锋 1 原生工坊规则语法（`settings`、`variables`、`rule`、`Ongoing - Global`、`Ongoing - Each Player`、`Player Dealt/Took Damage`、数组操作 `Empty Array`/`Append`/`Remove`/`Filtered Array`/`Count Of`/`Value In Array`、`Create/Destroy HUD Text`、`Chase Variable Over Time / At Rate`、`Wait`、`Abort If`、`Apply Impulse`、`Heal` 等），示例见 [`assets/workshop/parkour_and_arena.ow`](assets/workshop/parkour_and_arena.ow)。
3. **Layer 3 — 凌驾于游戏与原生工坊之上的 Lua 5.4 Super-Mod 叠加层（可重复 `--mod-script <file.lua>`，`orpheus-lua-mod` ABI v3）**：使用 `--features lua-mods`（或 `inspector,lua-mods`）编译，支持同时叠加多个独立沙盒 Lua 5.4 虚拟机（每 Mod 512 KiB 内存上限、16,384 指令预算、零文件/系统/网络权限、控制台 `reload` 原子热重载）。ABI v3 新增**局内实时自定义皮肤与金色武器覆写**（`set_skin` 接入 `extracted_items.json` 中英文皮肤名模糊反查 + 内置 `!skin <名称或GUID>`、`set_weapon_skin`、`clear_skin_override`）以及**按键边沿监听一键大招/瞬发技能**（`on_button`、`trigger_ultimate`、`trigger_ability`），同时 100% 向下兼容 ABI v1/v2。完整接口文档见 **[docs/LUA_MOD_API.md](docs/LUA_MOD_API.md)**。

- **内置 ABI v3 Super-Mod 与原生 OW1 创意工坊示例：**
  - [`assets/workshop/parkour_and_arena.ow`](assets/workshop/parkour_and_arena.ow) — Layer 2 原生 OW1 创意工坊示例（跳板冲量 + 攻击吸血）
  - [`assets/mods/custom_skins.lua`](assets/mods/custom_skins.lua) — Layer 3 ABI v3 自定义皮肤与金武覆写（`!skin <0xGUID>`、`!gold on|off`、`!clearskin`）
  - [`assets/mods/one_key_ultimate.lua`](assets/mods/one_key_ultimate.lua) — Layer 3 ABI v3 一键大招（按互动键 `F` 或发送 `!ult` 瞬间满能量并释放大招）
  - [`assets/mods/dance_party_workshop.lua`](assets/mods/dance_party_workshop.lua) — ABI v2 全功能演示（`!danceall`、`!hero`、`!bot`、`!fireball`、`!slowmo`、`!grav`、`!ult`、`!tp`、`!stun`）
  - [`assets/mods/low_gravity_arena.lua`](assets/mods/low_gravity_arena.lua) / [`assets/mods/headshot_only_practice.lua`](assets/mods/headshot_only_practice.lua)

```powershell
# 原生 OW1 创意工坊 + 多个 Lua 5.4 Super-Mod 同开（零冲突）：
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --workshop-script assets/workshop/parkour_and_arena.ow `
  --mod-script assets/mods/custom_skins.lua `
  --mod-script assets/mods/one_key_ultimate.lua
```

对局过程中在服务端终端输入 `reload` + 回车，即可在不重启服务端与客户端的情况下实时热更新 Mod 脚本。

---

## 快速上手：构建运行包并启动游戏（Windows）

只需准备好你自己合法持有的 **《守望先锋 1》零售版 1.74.0.0.104319** 本地安装目录，即可**全自动从零生成并校验完整运行包**（一次性包含训练靶场 `0688`、怪鼠复仇 `06C9`、全部 32 名英雄、1:1 骨骼多胶囊体受击盒、全套表情/问候时长、本地化语音与连杀/受击播报、65 条原版状态/光环脚本闭包及地图血包/跳板/移动平台）——**无需任何外部协议表、抓包文件、私钥或额外补充包**。

标准构建也会提取所有带原版模式的地图变体的实体放置、模式过滤、出生点和碰撞缓存。护送、混合、攻防作战和占领要点还会提取对应的目标及重生房数据。

### 环境准备（仅需配置一次）

所有流程均原生兼容 Windows 自带的 **PowerShell 5.1**，**不再需要安装 Python 或 `.NET 8 SDK`**：

1. **守望先锋 1.74.0.0.104319 本地游戏目录**（包含 `.build.info` 和 `_retail_\Overwatch.exe` 的文件夹）。
2. **Git**。
3. **稳定版 Rust（`>= 1.85.0`）** + **x64 MSVC C++ Build Tools** 与 **Windows SDK**。

### 第一步：克隆仓库（默认 `rust` 分支）

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS
```

### 第二步：一键启动（首次运行全自动纯 Rust 派生并缓存运行包）

将下面命令中的 `"C:\Games\Overwatch"` 替换为你本机守望先锋 1.74 的安装目录：

```powershell
# 统一 CLI：首次自动纯 Rust 派生运行包、起服并拉起 Overwatch.exe
cargo run --release --locked --features "inspector,lua-mods" --bin orpheus -- play --game "C:\Games\Overwatch"

# 仅运行专用服务端（检测到 --game 或已保存游戏路径时自动派生缓存）
cargo run --release --locked --features "inspector,lua-mods" --bin orpheus -- serve --game "C:\Games\Overwatch"

# 一键体检（校验 104319 安装目录、ORPHEUS_DERIVATIONS_KEY 缓存、Relay DLL 与本地端口）
cargo run --release --locked --bin orpheus -- doctor --game "C:\Games\Overwatch"

# 纯 Rust 派生并校验 104319 运行包与 StateScript 图集
cargo run --release --locked --bin orpheus -- check-runtime --graphs --game "C:\Games\Overwatch"

# 也可以在 Windows 直接双击 scripts\PLAY_ORPHEUS.cmd：
.\scripts\PLAY_ORPHEUS.cmd -GameExe "C:\Games\Overwatch"

# 同时加载内置 ABI v2 工坊 Mod 与 Web 3D 查看器启动：
.\scripts\PLAY_ORPHEUS.cmd -ModScript assets\mods\dance_party_workshop.lua
```

**首次运行与后续升级会自动完成以下全部工作：**
- 通过纯 Rust `orpheus-casc` + `orpheus-stu` + `orpheus-assets` 直接读取本地 104319 游戏 CASC 目录，并将完整运行包原子化缓存到 `%LOCALAPPDATA%\ORPHEUS\runtime-104319`（Linux 下为 `$XDG_DATA_HOME/ORPHEUS/runtime-104319`）。
- 运行包内自动写入包含 `ORPHEUS_DERIVATIONS_KEY` 源码哈希的 `derived.txt`：代码升级后下次启动会自动校验并无感重建，无需手动敲任何打包命令。
- 自动编译单一统一 Release CLI（`target\release\orpheus.exe`，默认开启 `inspector,lua-mods`）并在需要时自动编译/注入纯 Rust TLS 中继（`owwfd_relay.dll`）。
- 自动执行 `check-runtime` 预检、在 `127.0.0.1` 拉起服务端、自动启动并连接 `Overwatch.exe`，同时开放 **`http://127.0.0.1:3726/`** 实时 Web 3D 场景查看器（支持 `--log-level` / `ORPHEUS_LOG` 分级日志）。
- 自动将账号设置、饰品配置与生涯战绩持久化保存到 `%LOCALAPPDATA%\ORPHEUS\state`。

更多纯 Rust 运行包缓存与排错说明见[运行包指南](data/README.md)。

---

## 运行公开 Rust 测试（无需游戏本体）

安装 **Git** 与 **稳定版 Rust**（`>= 1.85.0`）。在 Windows 上还需安装 **x64 MSVC C++ Build Tools** 与 **Windows SDK**（仓库内置 `.cargo/config.toml` 已自动开启 `rust-lld.exe` 高速并行链接）。

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS
cargo test --locked --workspace --all-targets
```

<details>
<summary>可选 Lua AI 巡逻覆盖与公开 CI 检查</summary>

使用 `--features lua-debug` 编译并传入 `--ai-script <文件>`，可用支持热重载的本地 Lua 脚本覆盖机器人默认 StateScript 巡逻决策。[贡献指南](CONTRIBUTING.md) 收录了 Clippy、Inspector、Lua、最低 Rust 版本（MSRV）和 StateScript 共享契约的完整验证命令。

</details>

---

## 当前进度

| 模块 | 已实现（`rust`） | 下一步 |
| --- | --- | --- |
| **登录、存档与英雄画廊** | 原生 Battle.net RPC、JAM 大厅、玩家设置持久化（`profile-settings-v1`）、生涯数据落盘，以及英雄画廊装备预览（含 23 个 NPC 预览）。 | 扩展大厅流程，持续打磨英雄画廊镜头构图。 |
| **靶场与 32 英雄战斗** | Bevy ECS 模拟机器人与投射物、骨骼多胶囊体受击盒、护盾与部署物、火力全开 HUD、精彩回放/最佳镜头、语音/表情/快捷轮盘，以及全部 32/32 名英雄通用启动与技能闭环（含 [memcpy](https://github.com/memorycpy) 贡献的莱因哈特［大锤］与查莉娅［毛妹］技能机制及裂地猛击地波/护盾原语）。 | 推进全部 32 名英雄边界手感打磨与多客户端联机对局验收。 |
| **PvE 与 PvP 模式** | 基于 `game_queues_174.json` 的统一数据驱动开局管线（训练靶场、快速游戏、人机对战、竞技、全部可用街机卡片含 14 张怪鼠复仇卡牌与节日地图变体、自定比赛）、纯 Rust `0x0D8` `game_params_174.json` 与可组合 PvP 模式契约（`pvp_mode.rs`：运载/攻防/混合/占领）。 | 持续打磨多人联机 PvP/PvE 边界手感。 |
| **Web 3D 查看器与 Mod 系统** | 内置交互式 Web 3D 场景查看器 + Loopback 房主操作台（`debug_http/`）、双碰撞对比接口、房间单步控制器、原生 OW1 创意工坊（`orpheus-workshop`）与多脚本 Lua 5.4 Super-Mod ABI v3（`orpheus-lua-mod` + `!skin <名称>`）。 | 扩展三维世界图标接口与更多社区工坊/Mod 示例。 |

更多详情见 [架构与迁移](docs/NATIVE_SERVER_ARCHITECTURE.md) · [Lua Mod 接口文档](docs/LUA_MOD_API.md) · [进度与对等状态](docs/STATE.md) · [行为契约](docs/BEHAVIOR_CONTRACTS.md) · [路线图](docs/ROADMAP.md)。

---

## 架构与目录结构

```mermaid
flowchart LR
    Client["104319 客户端"] <--> Server["原生服务端 / orpheus-wire"]
    Server --> ECS["Bevy ECS 房间模拟"]
    Runtime["已准备的运行时数据"] --> Server
    ECS --> Collision["三维碰撞与骨骼受击盒"]
    ECS --> StateScript["StateScript VM"]
    ECS <--> LuaMod["沙盒 Lua 5.4 Mod / 工坊 VM"]
    ECS -.-> Inspector["Web 3D 场景查看器与实时调试器"]
```

| 路径 | 职责 |
| --- | --- |
| `rust/src/`（`orpheus`） | 单一统一 CLI（`orpheus`：`play`/`serve`/`host`/`join`/`proton`/`doctor`/`check-runtime`/`script-query`/`test-affected`）、表驱动 `LobbyRouter`、每房间独立 OS 线程（`orpheus-room-<id>`）、同步投递、统一 ECS 战斗模拟（`game_combat/` + `SceneScriptWorld`）与 Lua Mod 宿主 |
| `rust/crates/casc/`、`stu/`、`assets/` | 纯 Rust 104319 CASC 读取器（`orpheus-casc`）、STUv1/v2 解码器（`orpheus-stu`）与全量 382 文件自动派生/缓存管理器（`orpheus-assets`，含 `game_queues_174.json`、`0x0D8` `game_params_174.json`、`pve_voice_174.json`、`npc_combat_profiles_174.json`、`.003` `entity_mirror_components`） |
| `rust/crates/core/`、`wire/`、`bnet/`、`content/` | 基础原语与分级结构化日志（`orpheus-core`，`ORPHEUS_LOG`/`--log-level`）、JAM 加密分帧握手（`orpheus-wire`）、本地 Battle.net RPC（`orpheus-bnet`）与目录/英雄/生涯/中英文皮肤解析（`orpheus-content`） |
| `rust/crates/lobby/`（`orpheus-lobby`） | 与模拟内核完全解耦的大厅会话、`QueueCatalog`、账号存档、饰品收集、组队、排位、自定义房间与匹配交接（对 `sim`/`physics`/`statescript`/`inspector` 零依赖） |
| `rust/crates/sim/`、`workshop/`、`lua-mod/` | 纯数据 ECS 组件、`EntityRegistry` 与统一 `EntityScriptHost`（`orpheus-sim`）、原生 OW1 创意工坊引擎（`orpheus-workshop`）与沙盒 Lua 5.4 ABI v3 Super-Mod VM（`orpheus-lua-mod`） |
| `rust/crates/inspector/`（`orpheus-inspector`） | 独立解耦的可选 Loopback HTTP 3D 场景查看器与房主操作台子包（`--features inspector`） |
| `rust/crates/physics/`、`collision/` | 统一三维碰撞缓存/射线/GJK 求解器（`orpheus-collision`）、角色移动器与 `0x12` 导航数据加载器（`orpheus-physics`） |
| `rust/crates/statescript/`（`orpheus-statescript`） | 图加载、字节码懒编译表达式求值（`CompiledExpr`）、编解码表和独立 VM 核心 |
| `rust/crates/runtime/`（`orpheus-runtime`） | 运行时清单校验、`--check-runtime` 自检与 `prepare_server_runtime` 打包工具 |
| `rust/crates/launcher/`、`relay/` | 跨平台 1.74 客户端启动器（`orpheus-launcher`）与纯 Rust `cdylib` WFD TLS 中继 + 英雄画廊预览/名单扩展 DLL（`orpheus-relay` → `owwfd_relay.dll`，免运行期 MSVC `cl.exe`） |
| `assets/{mods,workshop,ai}/` | 内置 Layer 2 原生 OW1 创意工坊规则、Layer 3 Lua 5.4 Super-Mod 与 AI 巡逻脚本 |
| `rust/assets/inspector/` | 零外部依赖的交互式 Web 3D 旋转视口 + 俯视/立面场景查看器前端（`index.html`、`debug.js`、`debug.css`） |
| `fixtures/behavior/`、`docs/specs/`、`scripts/` | JSON 行为夹具、协议/回放规范文本（`docs/specs/`）、`setup_and_play.ps1` 一键整合启动器及跨语言校验脚本 |

## 参与贡献

- **Rust 与协议。** 持续完善英雄技能细节与 StateScript 状态的客户端投递覆盖。[投递任务示例（#166）](https://github.com/leafall903/ORPHEUS/issues/166)
- **Web 3D 查看器、Lua 工坊与 ECS。** 在 [#62](https://github.com/leafall903/ORPHEUS/issues/62)、[#63](https://github.com/leafall903/ORPHEUS/issues/63) 和 [#65](https://github.com/leafall903/ORPHEUS/issues/65) 的基础上扩展三维可视化图层、工坊脚本能力与寻路表现。
- **实机玩法反馈。** 使用 104319 客户端在本地体验靶场、自定义 Mod 或怪鼠复仇，反馈可复现的技能手感或协议差异。[路线图](docs/ROADMAP.md)

欢迎阅读[贡献指南](CONTRIBUTING.md)、查看[待处理 Issue](https://github.com/leafall903/ORPHEUS/issues?q=is%3Aissue+is%3Aopen)，或加入 [Discord](https://discord.gg/tqukqjAk7)。

## 许可与声明

源码采用 [MIT 协议](LICENSE)，贡献者与致谢（含莱因哈特/大锤与查莉娅/毛妹机制及重装原语贡献者 [memcpy](https://github.com/memorycpy)）详见 [CREDITS.md](CREDITS.md)。ORPHEUS 是独立研究与游戏保存项目，与暴雪娱乐无隶属关系。严禁向公开仓库提交游戏客户端、商业资源、签名输入、密钥、账号数据或原始网络抓包。
