# 内存审计：逐条

> 本文为简体中文（尚无英文版）。

口径：**长生命周期容器**（进程/连接活多久它就活多久）、**每帧分配**（60 Hz 下的churn）、
**无界增长点**（输入速率可被对端控制）。每条都给出症状、根因、修法、守卫测试。

编译期无泄漏可见 —— 这些全部是「有界但没有正确上界」或「有上界但永远不归还」的问题。

| # | 症状 | 位置 | 根因 | 修法 | 守卫 |
|---|---|---|---|---|---|
| 1 | 一次 40 MiB 的巨型记录后，空闲连接永远占住 40 MiB | `pi-protocol/src/frame.rs` | `drain` 后 `Vec` 保留高水位容量；`clear()` 在超限时也不归还 | 排空且 `capacity > 1 MiB` 时 `shrink_to(8 KiB)`；超限路径改为换新 `Vec` | `a_drained_buffer_gives_its_memory_back`、`an_oversized_frame_frees_rather_than_clears` |
| 2 | 长回复流式期间 O(n²) 字节拷贝 | `pi-protocol/src/event.rs` `coalesce_from` | 每个 delta 都 `String::with_capacity` 重建整段已累积文本 | 把 `Value(String)` 取出、`push_str` 原地追加、放回（摊还增长） | `many_deltas_stay_one_allocation_sized_string` |
| 3 | 对端狂吐坏帧时 `notes` 无界增长 | `pi-supervisor/src/lib.rs` | 每条被拒帧 push 一个 `Note`，只在 UI 排空时释放 | `push_note()` 上限 `MAX_NOTES = 64`，丢最旧 | `notes_keep_the_newest_and_stop_growing` |
| 4 | 窗口关闭 / panic 后留下孤儿 `pi` 进程 | 同上 | 没有 `Drop`，只靠 writer 线程退出隐式关 stdin | `impl Drop`：`writer = None`，再 `try_wait` 确认存活后 `kill` + `wait`（顺手收尸，避免僵尸） | 集成测试 `a_child_that_exits_is_reaped_and_restarted` 覆盖句柄路径；Drop 行为靠代码评审 |
| 5 | 会话跑一天，整段历史留在内存里 | `apps/desktop/src/state.rs` | `transcript.messages` 只增不减 | `MAX_MESSAGES = 2000` + `EVICT_SLACK = 256` 批量弹出；**同步修正 `open` 索引**，否则流式文本会写进错行 | `a_long_session_is_trimmed_to_its_budget`、`trimming_keeps_the_open_turn_pointing_at_the_same_message`、`an_open_turn_that_is_evicted_is_closed_rather_than_left_dangling` |
| 6 | `--selftest` 超时后 `pi` 仍在跑 | `apps/desktop/src/lib.rs` | 早退路径 `return Err(..)` 早于 `shutdown()` | 拆出 `selftest_probe()`，无论成败都 `shutdown()`，再由 Drop 兜底 | 手动：`timeout 25 pi-client --selftest && ! pgrep -f "mode rpc"` |
| 7 | 第二个对话框被静默丢弃，扩展一直挂到自己的 timeout | `apply.rs` + `pi.rs` | 只显示一个对话框，其余既不显示也不回复 | `pending_cancels` 队列，poll 里逐个写 `cancelled`；队列本身上限 32 | `a_refused_second_dialog_is_queued_for_cancellation` |
| 8 | 崩溃重启后，旧对话框仍挂在界面上（且永远答不了） | `pi.rs` | 重启只清 `messages`/`identity` | 重启时 `dialog = None`、`pending_cancels.clear()`、`evicted = 0` | 同上 + 重启路径集成测试 |
| 9 | `get_messages` 时整段历史被复制两次 | `pi-protocol/src/record.rs` | `parsed()` 先 `data.clone()` 再 `from_value` | 改为对 `&Value` 反序列化；新增 `into_parsed()` 供调用方直接交出所有权 | `cargo test -p pi-protocol`（46） |
| 10 | 每帧把可见行整段文本深拷贝一次 | `apps/desktop/src/view.rs` | 行构造函数取 `message: Message`（所有权），闭包只能 `.clone()` | 改取 `&Message` | `apps/desktop/tests/session.rs`（4 个无头布局测试） |
| 11 | pi 不读 stdin 时命令无限堆积 | `pi-supervisor/src/lib.rs` | `mpsc::channel` 无界 + `send` 阻塞语义 | `sync_channel(256)` + `try_send`；满则报 `WriteFailed` 并返回 `None`（调用方可重试），绝不阻塞 UI | 集成测试 `a_peer_that_stops_reading_is_reported_not_accumulated`（`sh -c sleep 300`） |
| 12 | 卡死的 `pi` 因 `stopping` 标记跳过 kill | 同上 | Drop 用 `if !stopping` 判断，而 `shutdown()` 已把它置真 | Drop 改为查子进程实际状态（`try_wait`），不信任标记 | 同 #4 |
| 13 | 每次重启 4 个线程 × 2 MiB 栈（虚拟） | 同上 | 默认线程栈 | `.stack_size(256 KiB)`（读/写/stderr/reaper 都无深递归） | — |
| 14 | 队列最坏 20 000 条记录 × 消息 JSON | `pi-supervisor/src/queue.rs` | `CAPACITY = 20_000` | 降到 `8_192`（UI 每帧排 256，即 ~0.13 s 积压），并把 `dropped` 计数暴露给 UI | `capacity_drops_the_oldest_and_counts_it` |
| 15 | 记录被丢弃时用户毫无察觉 | `pi.rs` + `state.rs` | 只记计数，没人读 | `dropped_seen` 比对，增长时一条 fault：`N stream records dropped` | 手动（`--scene` 无法构造） |
| 16 | 每帧克隆 stderr 尾巴（最多 200 行） | `pi.rs` | 无条件 `stderr_tail()` | 仅当本帧有 `SpawnFailed` 才取 | — |
| 17 | 流式每个字都触发整段重新投影 | `state.rs` | 所有变更都 `bump_structural_rev` | 拆成 `touch_text`（只 bump 视图版本）与 `touch_rows`（结构变更） | `text_changes_do_not_restructure_the_projection` |

## 有界但未优化（已知 churn，非泄漏）

| 项 | 现状 | 何时处理 |
|---|---|---|
| `view.rs::truncate_lines` 每帧为每个可见工具行拼一次字符串 | 10 行 × ~1 KB ≈ 10 KB/帧 | M1 行 memo（`rune::memo` + 内容哈希）一并解决 |
| `pi-adapter` 为每个 `toolResult` 复制一次输出文本 | 一页 = 每页工具输出总量 | 可改成借用视图；先接受，因为 `Transcript` 需要所有权 |
| `model_with_thinking` 每帧格式化一次 | 短字符串 | 与上同，M1 chrome stamp |

## 不算问题但确认过

* `faults` 上限 3（`State::note_fault`）。
* `stderr` 上限 200 行（`STDERR_TAIL`）。
* `dialog` / `TextEdit` / `Blocks` 都随消息或对话框释放。
* `EventQueue`、`notes`、`stderr` 都是 `Arc<Mutex<..>>`，随 `Supervisor` 及 4 个线程一起释放；线程在 EOF/通道关闭后退出。
* `START_DIR` 是进程级 `thread_local`，只存一个 `PathBuf`。

## 复查方法

```sh
cargo test --workspace                        # 全部单元与集成测试，含上述守卫
cargo clippy --all-targets                   # 本仓库零告警
pi-client --selftest                         # 真实 pi 往返，退出后无残留进程
cargo run -p pi-client-desktop -- --snap --scene demo
```

长期驻留场景建议在 M1 用 `rune-perf-monitor` 的 RSS 打点，跑一个 5 000 条消息的 fixture 来回滚动，
断言 RSS 幂等（滚动不增长）—— 这正是 `enforce_budget` 与行 memo 要一起验证的地方。
