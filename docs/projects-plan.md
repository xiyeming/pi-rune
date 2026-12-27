# 项目（Project）——设计与草图（待确认）

> **历史设计草案（已被取代）**：本文是早期项目功能的规划草稿（含顶部项目切换器、「切换即重启 pi」与待确认问题）。当前已实现的方案是**左侧栏可展开项目树 + 各项目/会话并发后台运行时（懒启动、空闲休眠）**，详见 [README.zh-CN.md](../README.zh-CN.md) Features。保留本文仅作历史决策记录。

> 本文为简体中文（尚无英文版）。

## 0. 三个决定设计方向的事实（已核对源码/文档）

1. **pi 的工作目录就是进程 cwd，RPC 改不了。**
   `new_session { parentSession? }` 不带路径；`switch_session` 只换会话文件、不改 cwd；`pi` 不接受 `--dir`
   （`docs/rpc-commands.md`；`pi --help` 实测报 `Unknown option: --dir`）。
   → **换项目 = 换一个 `pi --mode rpc` 子进程**（`pi_supervisor::Config.cwd`）。
2. **会话本来就按工作目录归档。**
   `~/.pi/agent/sessions/--<cwd 编码>--/*.jsonl`（`sessions::dir_for`）。所以"会话挂载在项目下"
   不是新机制：切了 cwd，`sessions::scan` 自然只列出该项目的会话。
3. **我现在的进程模型是"一个 State = 一个 pi 子进程"。**
   `state.supervisor: Option<Supervisor>`，`Supervisor` 的 `Drop` 会 kill+wait。
   → 切项目必须 `shutdown()` 旧进程、`start()` 新进程，并清空属于旧项目的状态。

## 1. 数据模型

```rust
// crates/pi-client/apps/desktop/src/projects.rs （新增）

pub struct Project {
    pub path: PathBuf,        // 规范化后的绝对路径，去重键
    pub name: String,         // 目录名，重名时用最后两段 "org/app"
    pub opened: u64,          // 上次打开（秒），用于排序
}

pub struct Projects {
    pub list: Vec<Project>,   // 最近在前，上限 20
    pub active: Option<PathBuf>,
}
```

持久化：`$XDG_CONFIG_HOME/pi-client/projects.json`（缺省 `~/.config/pi-client/projects.json`）

```json
{
  "version": 1,
  "active": "/home/u/src/acme-api",
  "projects": [
    { "path": "/home/u/src/acme-api", "name": "acme-api", "opened": 1765800000 },
    { "path": "/home/u/src/pi-rune",  "name": "pi-rune",  "opened": 1765700000 }
  ]
}
```

写入用 **临时文件 + rename**（原子）；解析失败 → 用空表 + 一条 notice，**不覆盖**坏文件（先备份成 `.bad`）。

## 2. 草图

### 2.1 宽窗：侧栏顶部是项目切换器

```
┌──────────────────────────────┬──────────────────────────────────────────────┐
│  ▾ acme-api           2 会话 │  ● pi · connected      Kimi K2.8…  ▬▬ 31% · $0.42│
│  ┌─────────────────────────┐ │                                              │
│  │ Filter sessions…        │ │                 Why does the reconnect…       │
│  └─────────────────────────┘ │                                              │
│  仔细分析 @opencode-run…  now│   Both handlers call reconnect(): …           │
│  仔细分析 @opencode-rune… 23h│                                              │
│  exit                     23h│                                              │
│                              │                                              │
│                              │  ┌────────────────────────────────────────┐  │
│                              │  │ Ask anything, / for commands, @ for …  │  │
│                              │  │ + magpie / Kimi K2.8 · Kimi Code  High │  │
└──────────────────────────────┴──────────────────────────────────────────────┘
```

- `▾ acme-api` 是按钮（`projects-chip`），右边是该项目会话数（`sessions.len()`）。
- 项目名 = 目录名；两个项目同名时显示最后两段（`org/app`）。

### 2.2 点 `▾ acme-api`：弹出菜单（复用 `opencode_ui::popup`，与右键菜单同一套）

```
                 ┌────────────────────────────────┐
                 │ ✓ acme-api                     │  ← 当前项目带勾
                 │   /home/u/src/acme-api  3 会话 │  ← note 行：路径 + 会话数
                 │   pi-rune                      │
                 │   /home/u/src/pi-rune  14 会话 │
                 ├────────────────────────────────┤
                 │ + Add project…            ⌘O   │
                 │   Reveal in file manager       │
                 │ ⨯ Remove from list…            │  ← danger，仅移除条目
                 └────────────────────────────────┘
```

### 2.3 Add project：系统目录选择框

```
点 Add project…
  → Tx::open_folder("Add project")           ← 系统原生目录选择
  → 选中 /home/u/src/acme-web（空目录 / 非 git 仓库都可以）
  → 规范化路径 → 去重 → 插到列表首位 → active = 它 → 写 projects.json
  → 重启 pi（cwd=/home/u/src/acme-web）
  → 右下角 notice：Added acme-web · Open        （Open 打开目录，复用 Notice::Open）
```

### 2.4 切项目（点列表里的另一项）

```
if state.streaming           → refuse：
                                notice "Esc the running turn before switching projects"
else                          → pi::shutdown() → 清空旧项目状态 → pi::start(new cwd)
                              → notice "Switched to acme-web"
```

### 2.5 窄窗：项目进入表头抽屉

```
┌────────────────────────────────┐
│ Sessions ▸  ▾ acme-api  ● pi … │   ← 抽屉按钮 + 项目 chip 并排
```
抽屉打开时，抽屉顶部就是项目切换器 + Filter。

### 2.6 `+` 菜单与 ⇧⌘P 面板

```
+ ─ Attach files…
  ─ Attach folder…
  ─ Slash commands…
  ─ Add project…            ⌘O
  ─ Import session…
  ─ Command palette…        ⇧⌘P
```
⇧⌘P 增加：`Add project…`、`Switch project…`（列出最近项目，走 `run` 的通用动作）。

## 3. 切换项目时要清空/重建的状态（逐项）

| 字段 | 处理 | 原因 |
|---|---|---|
| `supervisor` | shutdown + 新 Supervisor | cwd 只能由进程决定 |
| `transcript`, `open_reply`, `streaming` | 清空 | 旧会话的正文 |
| `identity`（session_id/file/name/model/thinking） | 重置为未加载，并重新 `GetState/GetAvailableModels/GetCommands/…` | 新进程从零回答 |
| `queue`, `compaction`, `evicted` | 清空 | 属于旧进程 |
| `dialog`, `pending_cancels` | 先取消再清空 | 否则扩展永远等不到回答 |
| `sessions`, `files`, `cwd` | 重扫（`scan` / `index`） | 新工作区 |
| `composer`, `attachments`, `path_attachments`, `pill_values` | 清空（**草稿不跨项目**） | 草稿属于旧项目 |
| `view`（滚动/折叠/媒体） | 重置 | 时间线是另一个会话的 |
| `session_filter` | 保留 | 是**读列表**的偏好，不是某个会话的 |

## 4. 需要改动的文件

```
新增  apps/desktop/src/projects.rs      模型 + projects.json 读写 + 排序/去重/备份
改动  apps/desktop/src/state.rs         + projects: Projects、+ pi_waker: Option<Waker>
改动  apps/desktop/src/pi.rs            + switch_project(state, path)（含 streaming 守卫、状态清空）
改动  apps/desktop/src/view.rs          侧栏顶部项目 chip（宽窗）/ 表头 chip（窄窗）
改动  apps/desktop/src/menu.rs          + 菜单项 "Add project…" / 项目列表
改动  apps/desktop/src/host.rs          + open_folder 添加项目（含 note）
改动  apps/desktop/src/palette.rs       + Add project… / Switch project…
改动  apps/desktop/src/lib.rs           setup 里保存 waker；首启动把 --dir/当前目录加入列表
新增  docs/projects.md                  使用说明
```

## 5. 测试（先写断言，再写实现）

1. `projects.json`：写 → 读回一致；坏文件 → 空表 + `.bad` 备份 + 不覆盖。
2. 去重：同一路径两次 Add → 仍是 1 条，`opened` 刷新，置顶。
3. 同名目录：`/a/app`、`/b/app` → 名称分别为 `a/app`、`b/app`（用最后两段）。
4. 上限：加 25 个 → 留 20 个，最早的被丢。
5. 切换守卫：`streaming=true` 时 `switch_project` 不改 supervisor，只出一条 notice。
6. 切换副作用：切完 `transcript` 空、`cwd` 新、`sessions` 来自新目录、`composer` 空。
7. 布局：宽窗 `projects-chip` 在侧栏顶部且与 `session-filter` 同列；窄窗 `projects-chip` 在表头；`sessions.len()` 文案正确。

## 6. 明确不做（本轮）

- **不做**"每个项目常驻一个 pi 子进程"（切回时瞬时、内存换速度）：它要求 `State` 按项目分片
  （transcript/identity/queue/dialog 全都要 per-project），是本轮之后的一整块。
  本轮是**单进程、切项目 = 重启子进程**（≈0.5–1s，且在跑的时候会拒绝切换而不是丢掉那轮）。
- 不做项目内 worktree/git 分支。
- 不做"删除项目目录"——只从列表移除。

## 7. 需要你确认的三个选择

1. **切换代价**：接受"切项目重启 pi（约 1s，运行中拒绝切换）"作为本轮方案？
   （替代方案：多进程常驻，工作量约 3–5 倍。）
2. **`Remove from list…` 要不要二次确认弹窗**？我倾向不要（只动列表，不动磁盘），
   但会在 notice 里写清 "Removed from list · directory untouched"。
3. **快捷键 ⌘O / Ctrl+O** 给 "Add project…" 是否与你的系统冲突？（冲突就改用 `+` 菜单一条路径。）

## 8. 已确认的决定（2026-12 实现轮）

1. **切换即重启 pi**：接受（≈1s，运行中拒绝切换而不是丢掉那一轮）。
2. **`Remove from list…` 要二次确认**：已实现为 480pt 卡片（`project-removal`），文案写明
   "The directory and its sessions stay on disk."
3. **Ctrl+O** 不冲突，绑定 `Add project…`（capture 阶段，`ev.is_command('o')`）。

## 9. 后续需求步骤（本轮不做，记入设置中心）

**M8 设置中心**（`docs/settings.md`，与主题/字体/背景一起做）：

- 项目列表管理页：列表（名称/路径/会话数/最后打开）、添加、移除、Reveal、拖拽排序、置顶；
- 默认项目与"启动时打开上次项目"开关（当前行为写死为：`--dir` > 上次项目 > cwd）；
- 每个项目的独立偏好（模型、thinking 档位、草稿是否跨项目保留——当前是清空）；
- 项目 → 会话的批量操作（导出、删除、归档），当前只能在会话行右键单条做。

**M9 多进程常驻**（✅ 已实现，见 `apps/desktop/src/runtime.rs`）：

- `ProjectSnapshot` 按项目分片（supervisor / transcript / identity / queue / dialog / composer / view / 终端 / 文件标签全部 per-project），切换时停泊与恢复；
- 空闲 10 分钟且未流式输出、无待答对话框的停泊子进程自动休眠（`Supervisor::shutdown`），切回时自动 `switch_session` 恢复上次会话文件；最多常驻 4 个后台项目；
- 项目菜单显示「● 后台运行中 / 进程已常驻」状态。
