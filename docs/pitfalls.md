# 踩坑记录（集成 Rune / session-view / pi）

> 本文为简体中文（尚无英文版）。

每条都是**实际撞上并修掉**的：现象 → 根因 → 修法 → 守卫。文档里不写"应该注意"，只写发生过的事。
内存类问题单独在 [memory.md](memory.md)，复用决策在 [reuse.md](reuse.md)。

---

## 构建

### 1. `rust-version = "1.85"` 让 `rune-image` 编译不过
- **现象**：`cargo check` 报 `no method named loop_count found for GifDecoder/WebPDecoder/ApngDecoder`，全在 `rune-image` 里。
- **根因**：Cargo 1.99 做 MSRV 感知解析，声明的 1.85 让它挑了 `image 0.25.9`；Rune 的实现要 `0.25.10` 的 API。
- **修法**：工作区 `rust-version = "1.99"`（Rune 自己的 `rust-toolchain.toml` 就是 1.99.1）。
- **守卫**：`rust-toolchain.toml` 固定 `channel = "1.99.1"`。

### 2. `[patch.crates-io]` 不会被依赖继承
- **现象**：`rune` 编译时 `winit`/`naga`/`wgpu-hal`/`parley_engine`/`sctk-adwaita` 与 Rune 期望的 rev 不一致。
- **根因**：Cargo 的 patch 只在**自己的**根 `Cargo.toml` 生效，不会从 git 依赖继承。
- **修法**：五个 fork 全部写进本仓库根 `Cargo.toml`，**URL 与 rev 与 `rune` 完全一致**。
- **后续（Rune `591bc516` 起）**：Rune 改用第一方 `rune-window`/`rune-gpu`/`rune-layout`/`rune-text` 后端，`winit`/`wgpu` 等 fork 退出依赖图，这五个 git patch **已全部删除**；改由 `scripts/check-pins.py` 守护单一 `rune` rev 并拒绝残留的旧 Rune patch。

### 3. 默认 debug profile 把磁盘吃穿
- **现象**：接入 `session-view` 后 `target/` 到 **36 GB**，一次测试链接超过 15 分钟，磁盘从 99G 空闲掉到 50G。
- **根因**：Rune + session-view 的 DWARF 巨大。
- **修法**：`[profile.dev] debug = 0`、`strip = "debuginfo"`，依赖 `opt-level = 1`、`rune` `-O2`。冷编译 5 分 25 秒，之后测试秒级。
- **守卫**：无（属于构建配置）；顺手清了 8.4 GB incremental 缓存。

---

## Rune 元素 API

### 4. `virtual_rows` 必须配 `.growth(GrowthSpec)`
- **现象**：运行期 panic：``.virtualize(..) at "#0/timeline/#0" needs `.growth(GrowthSpec)` on the same element``。
- **修法**：同一个元素上同时 `.growth(GrowthSpec::default()).virtual_rows(..)`。

### 5. `Arc<Pal>` 的临时值活不过一次 deref 强转
- **现象**：`let p: &Pal = &pal(dark);` 报"temporary value dropped while borrowed"。
- **根因**：`pal()` 返回 `Arc<Pal>`，`&Arc<Pal>` → `&Pal` 是一次 deref 强制转换，不享受临时值延长。
- **修法**：先 `let pal_arc = pal(dark);` 再 `let p: &Pal = &pal_arc;`。

### 6. `'static` 回调不能捕获 `&Pal`
- **现象**：`virtual_rows` 的 build 闭包要求 `'static`，捕获 `p` 直接编译失败。
- **修法**：`thread_local! { static DARK: Cell<bool> }`，view 每帧写入明暗，闭包内 `pal(DARK.get())`（`pal` 本身按外观记忆化，取到的是缓存的 `Arc`）。

### 7. `El::selected` 不存在
- **现象**：侧栏选中态写 `.selected(open)` 编译失败。
- **修法**：用 `fill(if open { p.row_active } else { .. })` 表达选中，`role("option") + label` 表达无障碍语义。

### 8. `Button::on_press` 的闭包签名不能写 `|s, _|`
- **现象**：`.on_press(|s: &mut State, _| ...)` 报 `IntoPressHandler` 未实现。
- **修法**：写成 `Fn(&mut S)` 或 `Fn(&mut S, &mut Tx)` 的完整形式，不省略参数类型。

---

## 时间线（session-view）

### 9. 每帧必须跑 `session_view::poll`
- **现象**：流式回复在界面上**永远是空的**；headless 里只看到表头。
- **根因**：逐字 drip（`line_reveal`）、Working 扫光、折叠弹簧、投影、图片解码全在 `session_view::poll(s, now, tx)` 里推进。少了它，时间线就是静止图。
- **修法**：`pi::poll` 第一件事 `state.clock = seconds; changed |= session_view::poll(state, seconds, tx);`。

### 10. headless `Runtime` 不会跑 AppSpec 的 `poll`
- **现象**：测试里渲染出来只有壳，正文空缺。
- **修法**：测试用 `rt.update(|s, tx| { pi::poll(s, clock, tx); });` 手动泵帧，`clock` 递增让 drip 排空。

### 11. 内联代码被 bidi isolate 包裹
- **现象**：`contains("Two files: main.rs and lib.rs.")` 失败，实际文本是 `Two files: ⁦main.rs⁩ and ⁦lib.rs⁩.`
- **根因**：时间线给行内 code 加了 `U+2066`/`U+2069`（LRI/PDI），RTL 下才能正确排序。
- **修法**：测试助手剥掉 `U+2066..=U+2069` 再断言（`texts()`）。

### 12. `session_id` 三方必须一致
- **现象**：spike 首次渲染全空。
- **根因**：`prepare_page` 用的 session 名、`active_session_id()`、`transcript(session)` 三者不一致 → 时间线找不到 transcript。
- **修法**：`State.session_id` 单一来源；`transcript_version/transcript` 都按它比较。

### 13. `Assistant::completed` 不设，回复永远在"Working"
- **根因**：`Transcript::busy()` 看最后一条 assistant 的 `completed`。
- **修法**：`message_end` 时 `assistant.completed = OptTimestamp::some(timestamp)`。

### 14. `contentIndex` 是 part 下标，不是到达顺序
- **现象**：工具行和正文错位；index 1 的工具调用挡住 index 2 的文本。
- **根因**：pi 会跳过客户端未映射的块（图片等），下标有空洞。
- **修法**：`State::pad_parts` 用空 `Part::Text` 补齐到目标下标，再 `parts.set/update`。

### 15. 流式每个字都会重新投影
- **现象**：长回复时每帧整段重投影（后来用测试锁住的性能坑）。
- **根因**：所有变更都 `bump_structural_rev`，而投影的键就是它。
- **修法**：拆 `touch_text`（只 bump 视图版本）与 `touch_rows`（结构变更才 bump `structural_rev`）。
- **守卫**：`text_changes_do_not_restructure_the_projection`。

---

## pi 协议

### 16. `get_messages` 的整段历史被复制两次
- **修法**：`Response::parsed` 改为对 `&Value` 反序列化；新增 `into_parsed` 供"用完即弃"的路径移交所有权。

### 17. 流式中发 prompt 会被拒绝
- **现象**：运行中直接 `prompt` 失败。
- **修法**：`state.streaming` 时改发 `steer`（pi 要求显式 `streamingBehavior` 或走 `steer`）。

### 18. Esc 的顺序：先 `clear_queue`，再 `abort`
- **根因**：pi 的 abort 会**继续投递**队列里剩下的消息；顺序反了会把用户的话发出去。
- **修法**：`clear_queue` 的响应带回被丢的文本 → 追加到草稿（不覆盖已输入内容）→ 再 `abort`。
- **守卫**：`a_cleared_queue_gives_its_words_back_and_stops_the_run`。

### 19. 对话框必须回 `cancelled`
- **根因**：pi 会**阻塞**发起请求的扩展，直到同 id 的响应到达；不回就挂到它自己的 timeout。
- **修法**：`pending_cancels` 队列，poll 里逐个写 `cancelled`；重启时清空（旧 id 对新进程无意义）。
- **守卫**：`a_refused_second_dialog_is_queued_for_cancellation`。

### 20. 会话文件目录名要**先去掉开头分隔符**
- **现象**：侧栏永远"没有会话"。
- **根因**：pi 的规则是"移除开头分隔符，再把 `/`、`\`、`:` 换成 `-`"；我少做了第一步，得到 `---home-…--`。
- **守卫**：`the_directory_name_encodes_the_workspace`。

### 21. edition 2024 里 `std::env::set_var` 是 `unsafe`
- **现象**：测试里改 `HOME` 编译失败，因为工作区 `unsafe_code = "forbid"`。
- **修法**：`scan_in(root, cwd)` / `dir_in(root, cwd)` 接受显式 root，测试用临时目录，不碰进程环境。

---

## 组件对齐

### 22. `compact_option_row` 只是行壳
- **现象**：`select` 对话框里选项列表空白。
- **根因**：它只设置 `role="option"`、高度、内缩与 hover 填充；**文字是调用方的子元素**。
- **修法**：`.child(text(label).font(UI).color(p.text).grow(1.0))`。

### 23. `Fit::Fixed` 卡片里 body 必须 `grow`
- **现象**：列表对话框的页脚浮在标题下方，而不是贴底。
- **修法**：层间 body 用 `.grow(1.0).shrink().min_h(0.0)`，卡片高度固定时才有"剩余空间"。

### 24. `Title`/`Subtitle` 卡片忘了用 `col()`
- **现象**：附件 chip 的名字和"PNG · 240 KB"挤在同一行、被裁掉。
- **根因**：`el()` 默认是 Flex **Row**；参考的 `card_frame` 是 `col()` + 8pt gap。
- **修法**：`col().w(160).padding(8).gap(6)`，副标题再包一层 `row()` 保证基线居中。

### 25. 透明盒子不吃指针事件 → 按钮"点了没反应"
- **现象**：输入框工具栏的 `+` 按下去毫无反应，看不出报错。
- **根因**：`el()` 默认不参与命中测试；没有 `.fill()`（透明）就没有命中区域，press 落到它身后的 composer 上。
- **修法**：`.hit()` 显式接管指针。
- **守卫**：`the_add_button_is_clickable_and_takes_its_press`（点击后断言处理器的副作用真的发生了）。

### 26. Send 紧贴模型 chip 而不是在右端
- **现象**：工具栏渲染成 `[+] [模型 chip] [↑]`，发送键被挤在 chip 右边。
- **根因**：`session_view` 的工具栏是 `items ++ trailing`（`composer/view.rs:380-388`），而 Desktop 的 `composer_toolbar_items` **在自己列表末尾塞了一个会撑开的 spacer**（`toolbar.rs:346`）。少了它，trailing 紧贴 items。
- **修法**：`composer_toolbar_items` 末尾 `push(spacer().key("room").h(28.0).min_w(0.0).grow(1.0))`。
- **守卫**：`the_send_button_sits_at_the_toolbar_s_right_edge`。

### 27. 输入框没有居中
- **现象**：composer 有 `max_w(dock_w)`，但贴着会话列左边，右侧一大片空白。
- **根因**：`max_w` 只封顶，不居中；Desktop 在 dock 里再套一层 `col().w_full().center()`（`composer/dock.rs:498`、`532`）。
- **修法**：`composer-dock` 里给 composer 包一层 `col().key("composer-body").w_full().center()`；队列条同理包 `queue-room`。
- **守卫**：`the_composer_is_centred_in_the_session_column`（比较左右空隙 < 2pt）。

### 28. `+` 点了完全没反应 —— 文件对话框是**非默认特性**
- **现象**：处理器的副作用确实执行了（测试可见），但系统对话框不出现，也没有报错。
- **根因**：`rune` 的文件对话框后端在 `native-file-dialog` 特性后面（rfd / NSOpenPanel / IFileDialog / XDG portal），**它不在 `default` 里**。没有这个特性时 `Tx::open_files` 回 `Err`，而我们的回调只处理了 `Ok`。
- **修法**：workspace 的 `rune` 依赖加 `features = ["native-file-dialog"]`；回调里对 `Err` 也要有反馈。
- **守卫**：`the_add_button_is_clickable_and_takes_its_press`（处理器）、人工验证对话框。

### 29. 只能加图片 —— pi 没有路径通道，但"附加文件"要有别的承载
- **现象**：`+` 只筛图片。
- **根因**：pi 的 `prompt` 只接受 `images`（base64 字节），没有文件引用字段；RPC 模式还会**拒绝 `@file` 参数展开**。
- **修法**：分两类承载 —— 图片走 `prompt.images`（字节），其它文件/文件夹走 `PathAttachment` 芯片（`composer_path_attachments`，参考实现自带的渲染），发送时以 `@<相对路径>` 行附在 prompt 文本后，由 agent 用自己的工具去读。
- **守卫**：`attach::tests::a_non_image_file_is_not_attached`（旧语义）、`push_path` 路径去重；菜单行为靠 `menu`/`files` 的测试覆盖。

### 30. `clippy::unnecessary_fold` 说用 `any()`，但这里要跑完整个迭代
- **现象**：多选粘贴时只处理了第一个成功的文件。
- **根因**：`any` 短路；`push_path` 有副作用（每个都要尝试，重复由它自己拒绝）。
- **修法**：显式 `for` 循环 + `took` 标志，并写明为什么不短路。

### 31. `Tx::popup_menu` 在 Linux 上永远不弹
- **现象**：启用 `native-file-dialog` 后 `+` 仍然毫无反应。
- **根因**：`rune::popup_menu_supported()` **只在 macOS 与 Win32 为 true**（`popup_menu/{macos,win32}.rs`），Linux 走 `SUPPORTED = false` 的兜底主机，`popup_menu` 立刻回调 `None`。Desktop 为此做了应用内菜单（`add_menu::shell()`），而不是依赖原生菜单。
- **修法**：`+` 改用应用内菜单（`state.add_menu_open` + `menu.rs`），与 `/`、`@` 共用同一套行渲染与 ↑↓/Enter/Esc。
- **守卫**：`the_add_menu_opens_from_the_button_and_lists_both_actions`。

### 32. 弹出菜单飘在列中间，而不是贴着输入框左边缘
- **现象**：`/`、`@`、`+` 的列表水平居中于会话列，看着像另一个对话框。
- **根因**：菜单是 `composer-body`（整列宽、`center()`）的子元素，居中对齐作用在了菜单上；composer 自己是 `max_w(dock_w)`，两者宽度不同源。
- **修法**：分两步。① 菜单不再占布局：`El::anchored_fit("composer", Side::Top, Align::Start, 6.0)` 让它成为贴着 composer 左上角的**浮层**（`position_absolute`），时间线因此不再被顶短。② 新增 `composer-stack` 列，宽 `max_w(dock_w)`（**就是 composer 的宽**），保证锚点与菜单同源。
- **守卫**：`the_send_button_sits_at_the_toolbar_s_right_edge` 顺带验证 stack 宽度（它曾因 stack 收缩到内容宽而失败）；浮层效果靠 `--snap --scene add-menu` 目视 + 时间线高度不变（glyphs 从 157 回到 380）。

### 33. 从文本推导的菜单，Esc 关不掉
- **现象**：`/`、`@` 菜单按 Esc 消失一帧，下一帧又回来了。
- **根因**：菜单是**从 composer 文本推导**的（单行以 `/` 开头 / 末词以 `@` 开头）。Esc 没有改变文本，所以推导结果依旧是"开着"。这不是 bug 而是设计副作用：好处是 IME/粘贴/撤销都不会失步，代价是要显式记住"这次关在哪个文本上"。
- **修法**：`state.menu_dismissed: Option<String>` 记录关闭时的**完整文本**；`open()` 只在当前文本与它不同时才返回菜单。任何输入因此自动重新打开，不需要额外清标志。
- **守卫**：`escape_dismisses_a_text_menu_until_the_draft_changes`。

### 34. `!` 的 shell 模式与 prompt 是两条发送路径
- **现象**：`!cargo test` 被当成普通 prompt 发给模型。
- **根因**：参考实现的 shell 模式（`composer_shell_mode`）在发送时切换命令；pi 侧对应的是 `bash` 命令（输出进上下文），不是 `prompt`。
- **修法**：`ComposerHost::composer_shell_mode()` 看首字符 `!`（composer 自动换 mono 字体与向下箭头图标）；`pi::command_for` 把 `!xxx` 变成 `Command::Bash`，并抽成纯函数便于测试。
- **守卫**：`a_bang_runs_a_shell_command_instead_of_prompting`、`a_bare_bang_is_not_a_command`。

### 35. 选中 `/`、`@` 之后变成纯文本，参考是**原子 pill**
- **现象**：从菜单里选一个文件后，输入框里是朴素文本 `@Cargo.lock`；参考实现显示的是一个圆角 chip，Backspace 一次删掉整块，光标进不去。
- **根因**：我只改写了 `TextEdit.text`，没有写入 `Mark::Pill`。参考的 mentions 用 `TextEdit::replace_with_pill(at..caret, id, label)`（`features/mentions/src/lib.rs:571`）。
- **修法**：`menu::accept_text` 用 `replace_with_pill` 插入原子：
  - 路径 → id `path:<path>`、label 为路径文本；**不再**额外加 `PathAttachment` 卡片（参考里只有 `+` 附件才出卡片），pill 在发送时展开成 `@<path>`；
  - 命令 → id `command:<name>`、label `/name`，同样在发送时展开。
  `state.pill_values`（id → wire 文本）承担展开；`pi::expand_pills` 按 pill 区间替换文本，`attach::path_mentions` 跳过已被 pill 覆盖的路径（否则会重复发送）。
- **守卫**：`accepting_a_mention_inserts_an_atomic_pill`、`accepting_a_command_makes_it_a_pill_of_the_whole_line`、`a_mention_pill_expands_to_its_path_on_the_wire`（断言正文恰好是 `@src/main.rs`，只出现一次）。

### 36. 关掉 `/` 菜单后，再输入 `/` 呼不出来
- **现象**：Esc 关掉命令列表，清空输入框，再打 `/` —— 列表再也不出现。
- **根因**：#33 的修法把"关闭"记成了**当时的文本**，判断用"文本是否仍然相等"。于是"删掉再打回同样的字符"命中了同一个键，菜单被永久关闭。
- **修法**：记号从"某个文本"改成**布尔 + 上一次看到的文本**：`settle_dismissal` 每帧比较"当前文本 ≠ 上次看到"，不等就清掉关闭标志。判据从「相等」变成「未变化」，任何编辑（包括回到同样的字符）都会重新打开。
- **守卫**：`closing_and_retyping_the_same_command_reopens_the_menu`（就是这个 bug 的复现）、`escape_dismisses_a_text_menu_until_the_draft_changes`。

### 37. 菜单里长命令名把描述挤到下一行、行间重叠
- **现象**：`/skill:omarchy-make-plugin` 这类长名让描述文字画在了**上一行**的位置，行的基线互相压住（用户截图里 `/skill:pi-subagents` 的 label 被上一条的描述盖住）。
- **根因**：label 只写了 `.shrink()`，没写 `.truncate()`/`.min_w(0)`。行高是固定的 `h(32)`，被挤压的 label 于是**换行**撑出盒子，把同一 `center_y()` 行里的描述顶到错误位置。
- **修法**：label 与描述都改成"单行截断"——`.truncate()` + `.shrink()` + `.min_w(0.0)`，描述继续 `.grow(1)` 吃掉剩余宽度。参考实现的 `compact_option_row` 行高 32 也依赖调用方单行绘制。
- **守卫**：`a_long_command_name_keeps_its_row_one_line`（断言每个 `menu-N` 元素高度仍是 32，而不是被换行撑高）。

### 38. 描述里带换行 → 行内多行排版，压住邻居（#37 没修完的那一半）
- **现象**：修好长名换行后，`/skill:pi-subagents` 一行的描述仍然画到上一行上。
- **根因**：**数据本身带换行**。pi 的 `get_commands` 里这条描述是
  `"Delegate work to Pi subagents after the operator asks for it: one child,\nparallel or scripted workflows, …\n"`。
  `.truncate()` 只做**单行截断**，`\n` 依然会被排版成多行，于是元素比 32pt 的行高更高，溢出压到邻居。
- **修法**：`menu::one_line()` 在构造 `Item` 时把任意空白串压成一个空格并去首尾空白；label 与 note 都过一遍。行高因此由内容保证，而不是靠布局兜住。
- **守卫**：`a_description_with_line_breaks_is_flattened`（用 pi 的真实字符串）、`a_long_command_name_keeps_its_row_one_line`（断言 `menu-N` 高度仍是 32）。
- **教训**：上一轮我只盯着"布局参数"，没验证**真实数据**。修布局要用真实数据回归——这也是为什么把这条 pi 的原文直接抄进了测试与静帧场景。

### 39. 时间线页脚永远是空的 —— 两个 hook 没实现
- **现象**：一轮回答结束后，参考实现有一条 `12.4k tokens · $0.03` 的页脚，我们什么都没有。
- **根因**：两层。
  ① `Assistant.tokens` / `cost` 从未写入——`usage` 就在 `message_end.message.usage` 与 `message_update.usage` 里，没人读。
  ② 即使写了，`session_view` 也只在 `TimelineHost::message_footer_version() != 0` 时才调用 `message_footer()` 绘制（默认 0 的含义是"没有插件注册页脚"），所以空页脚看起来像功能缺失，实际是钩子没人实现。
- **修法**：`apply` 里把 usage 解析成 `Tokens` 并用 `Assistant::set_tokens()`、`cost`；宿主导出 `message_footer()`（`1,580 tokens · $0.0093`，12/16 faint）与 `message_footer_version()`（用 `transcript.structural_rev()`，这样一轮结束时才重建，流式时不重建）。
- **守卫**：`a_finished_step_carries_its_tokens_and_cost`、`the_header_shows_context_and_cost_from_session_stats`。

### 40. `get_session_stats` 从没被请求，context 数字是死代码
- **现象**：`identity.context_percent` 存了但 header 不显示——因为它永远是 `None`。
- **根因**：`stats` 的响应分支写好了，请求却没发出去。
- **修法**：`AgentStart` 与 `AgentSettled` 时各请求一次（`request_stats`），header 画细条 + 百分比 + 花费；≥80% 转 warning 色。
- **守卫**：同上。

### 41. `Model::variants` 的类型没有导出，effort chip 没法走参考的路
- **现象**：想把 pi 的 thinking level 发布成模型 variants，让 `pickers::view::triggers` 自动长出 effort chip。
- **根因**：`Model::with_variants` 是 `pub`，但它要的 `ModelVariants` 在**私有模块** `model::catalog` 里、没有 re-export（`Model.variants` 字段虽然是 pub，也构造不出非空值）。于是"塞 variants 进 catalog"这条路在 crate 外不可达。
- **修法**：不改上游，自己画同一个控件——`menu::Open::Levels` + `host::level_chip`：chip 紧挨模型 chip，点开出 pi 的 `get_available_thinking_levels` 列表，选中发 `set_thinking_level`，`thinking_level_changed` 收敛；当前项在行尾标 `current`。
- **守卫**：`the_level_menu_lists_pi_levels_and_marks_the_current_one`；静帧 `--scene levels`。
- **备注**：如果以后给 `opencode-kit` 提 issue 导出 `ModelVariants`，可以退回"发布 variants"的做法，控件与交互不变。

### 42. 模型拒答时界面一片空白 —— 错误没进 transcript
- **现象**：发「你好」后用户气泡出现，助手侧什么都没有——看起来像客户端坏了。
- **根因**：pi 在 provider 失败时发的是
  `{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429: {\"code\":\"insufficient_quota\",…}"}`。
  `content` 是空数组，所以投影出来 0 行；而 `errorMessage` 我根本没读。时间线的 `RowContent::Error` 只认 `Assistant::error()`（`AssistantCold.error`），于是整轮渲染成空白。
- **修法**：`apply::step_error()` 把 `stopReason == "error"` / `errorMessage` 映射到 `Assistant::set_error()`，时间线自带的错误卡就出现了（红色 ⊘ + 文案）。
- **守卫**：`a_refused_step_carries_its_error_instead_of_rendering_nothing`；静帧 `--scene turn-error`。
- **注意**：这类"**空内容 + 有原因**"的响应还有几个变体（aborted、retry、`execution.failed`），它们的行类型（Interrupted / 重试 / 失败横幅）还没接，见 README 的 Next。

### 43. 中断与重试同样是"空内容 + 有原因"，行类型不同
- **现象**：用户按停止后那一轮什么都不显示；模型 529 自动重试时也没有任何提示。
- **根因**：三种情况 `content` 都是空数组，只是原因不同，而时间线画法不同：
  - 拒绝（`stopReason: "error"`）→ 红色 ⊘ 错误卡，读 `Assistant::error()`；
  - 停止（`stopReason: "aborted"`）→ `Interrupted` 行，读 `Assistant::failure()` 的 **kind**，且 `session_view::timeline::interrupted()` 只认 kind 里含 `abort`/`interrupt`；
  - 重试（`auto_retry_start/end`）→ `Working  Attempt N · retrying · <原因>`，读 `Assistant::retry()`。
- **修法**：`apply::step_outcome()` 一次分出 (refusal, interruption)，`set_error` / `set_failure(StepError{kind:"aborted"})` 分别写入；`AutoRetryStart` → `set_retry(Some(Retry{attempt, at: now+delayMs, message}))`，`AutoRetryEnd` → 清 retry，失败则把 `finalError` 落成错误卡。`with_last_assistant` 负责把重试挂到最新那一轮（重试事件可能不在 `message_start` 之间）。
- **守卫**：`a_stopped_step_is_an_interruption_not_an_error`、`a_scheduled_retry_shows_on_the_step_and_clears_when_it_succeeds`、`a_retry_that_gives_up_becomes_the_error`；静帧 `--scene turn-stopped` / `turn-retry` / `turn-error`。

### 44. 压缩不是"通知"，是 transcript 里的一种消息
- **现象**：会话被压缩后时间线没有任何痕迹，用户不知道上下文被替换了。
- **根因**：`compaction_start/end` 被我当成无关事件忽略了。参考实现把它做成 `Message::Compaction`，由投影画成一条 `Compacted` 分隔线（以及运行中的那一行）。
- **修法**：`compaction_start` push `Message::Compaction{status: Running, manual: reason=="manual"}` 并记下 id；`compaction_end` 用同一个 id 定位并把 `status`/`summary`/`tokens`（结果里的 usage）/`error` 写回去。**用 id 而不是下标**——压缩期间别的消息可能插进来。
- **守卫**：`a_compaction_becomes_a_message_that_settles_with_its_summary`、`a_failed_compaction_keeps_its_reason`；静帧 `--scene compaction`。

### 45. 用按钮就能回答的请求，不该用模态抢走整个窗口
- **现象**：pi 的 `confirm`/`select` 弹成模态卡片，遮住对话，还要点两次。
- **根因**：我只实现了"对话框"一种形态。参考实现把**能用按钮回答**的请求画在 composer 的位置（`session-permission-dock`、question dock），只有需要打字的（`input`/`editor`）才用卡片。
- **修法**：`ComposerHost::composer_face()` 返回 dock 的版面，composer 自己在原处渲染它（`request_dock`）；`dialog::docked()` 判定哪些请求走 dock，`dialog::layer()` 对这些返回 `None`（不出模态）；Escape 在 `keys` 里先答 dock 再走 `pi::escape`。
- **守卫**：`a_confirm_request_takes_the_composer_s_place_instead_of_a_modal`、`an_input_request_still_opens_a_modal`；静帧 `--scene dock-confirm` / `dock-select`。
- **连带**：两个旧测试（断言 `role="dialog"`/`role="option"`）随之更新——**行为变了，断言也要跟着变**，否则测试会奖励错误的行为。

### 46. dock 的选项画成并排按钮，而且方向键漏到时间线上
- **现象**：CI 里 `select` 的三个选项并排挤在 dock 里（长选项直接溢出），同时时间线的行突然出现一圈圈蓝色描边（"全选高亮"）。
- **根因**：
  ① 我把选项当成按钮平铺，而参考的 question dock 是**竖排列表**（`compact_option_row` 的行：32 高、px 8、圆角 6、hover 填充、`role="option"`）；
  ② dock 打开时**没人接管 ↑↓/Enter/Esc**，按键落到时间线，Rune 的焦点导航把焦点带进工具组的 `focus_group`，于是组内每一行都画了焦点环（`p.v2.border_focus`）。
- **修法**：`dialog::face` 的 select 分支改成 `col` 列表（每行 `role="option"` + `label` + 右侧序号 + `.help()` 完整文本），超过 240pt 自行滚动；`keys::dock_keys()` 在 dock 存在时独占 ↑↓（移动高亮）、Enter（作答/允许）、Esc（取消），并把手记的 `menu_index` 在请求到达时归零。
- **守卫**：`a_select_dialog_lists_every_option_as_an_option_row`（断言 `role="option"` 列表）；静帧 `--scene dock-select`。
- **教训**：**某个浮层打开时，按键必须由它独占**，否则既有语义错误（Enter 没作答），也有视觉副作用（焦点跑到别处）。这跟 #33/#36 是同一类问题：谁拥有键盘，要显式写下来。

### 47. 关掉客户端后，`pi` 子进程赖着不走
- **现象**：`pkill pi-client` 之后 `pi --mode rpc` 还在（SIGTERM 也不退，最后只能 `kill -9`）。
- **根因**：pi 的文档说"关 stdin 即有序关闭，但要**等 pending work 完成**"。如果此刻有扩展正卡在 `ctx.ui.select(...)` 等回答，那就是 pending work —— 客户端死了、回答永远不会来，pi 就一直等。**窗口被 SIGTERM 杀掉时 Drop 也不会跑**，连 `kill` 的机会都没有。
- **修法**：`App::on_close(pi::shutdown)`：先把挂着的请求答成 `cancelled`、清空待发的 cancel 队列，再关 stdin。SIGTERM/kill 仍绕不过（那是进程层面），所以文档里写清楚：**用窗口关闭，不要 `pkill`**；已经卡住的子进程要 `kill -9`。
- **守卫**：人工（关窗口后 `pgrep -af "mode rpc"` 应为空）。
- **教训**：把"进程退出"当成一个状态机看：**先结束所有等待中的协议交互，再关管道**。反过来做，对端会等一个永远不会到的回答。

### 48. 模型给的"选项 + 补充输入"怎么落地（协议没有这个形态）
- **现象**：让模型用 `ask_user` 问"选项 A/B/C 加描述、并且让我补充"，工具调用直接失败，模型只好把选项写成正文。
- **根因**两层：
  ① 我给的 `ask_user` schema 只声明了 `question`/`options`，模型多加的 `note`/`allow_other` 无法表达（pi 会按 schema 校验参数）。
  ② pi 的 RPC UI 只有 `select`（纯选项，**没有 custom 标志**）与 `input`（纯文本），"挑一个或自己写"在协议里没有对应消息。
- **修法**（客户端侧，全部在 dock 内完成，不增加往返）：
  - `split_option("A — 方案 A：…")` → 左标签、右灰描述，行内两段，而不是一条被截断的长串；
  - `is_other()` 识别 `Other… / Other... / Custom… / 其他 / 自定义`（含 `— 描述` 变体）；
  - 选中它 → `start_typing()`，**同一个 dock** 变成输入框（`[Back] [Continue]`），`Back` 回到列表、`Continue` 把输入文本作为 `select` 的 value 返回；
  - fixture 的 `ask_user` schema 补上 `note`（问题下的提示）与 `allow_other`（自动追加 `Other…` 行），模型终于能表达这个意图。
- **守卫**：`an_option_splits_into_a_label_and_its_description`、`the_other_row_is_recognised_in_every_shape_a_model_writes`、`taking_other_switches_the_dock_to_a_field`、`back_returns_to_the_list_without_answering`；静帧 `--scene dock-options` / `dock-typing`。
- **备注**：这是**约定**不是协议——等 pi 的 `select` 加上 `custom: true`（或新增 `multiSelect`），客户端读标志即可，`Other…` 约定保留为兼容路径。

### 49. 单选 / 多选 / 选项+输入 / 纯输入，四种形态怎么在只有 select/input 的协议上表达
- **现象**：模型想"给我 A/B/C 选，还要我补充说明"，工具调用直接失败，它只好把选项写成正文。
- **根因**：pi 的 RPC UI 只有 `select`（单选、无 custom）、`input`（单行）、`editor`（多行）、`confirm`；**没有多选，也没有"选一个或自己写"**。硬塞进 `select` 的 options 表达不了多选，`title` 里塞 JSON 又会破坏标题显示。
- **修法**：定义一条**客户端约定** `pi:ui:v1`，用 `editor`（唯一载荷自由的形态）承载 JSON：
  ```json
  {"kind":"single|multi|text","question":"…","note":"…",
   "options":["A — 描述", {"label":"B","description":"…"}],
   "allow_input":true,"input_label":"补充说明"}
  ```
  回答同样走 `editor` 的 value（JSON）：`{"kind":"multi","selected":["A","C"],"text":"…"}`。
  两个字段（`kind` × `allow_input`）就覆盖你要的五种形态：

  | 形态 | kind | allow_input |
  |---|---|---|
  | 单选 | `single` | false |
  | 多选 | `multi` | false |
  | 单选 + 输入 | `single` | true |
  | 多选 + 输入 | `multi` | true |
  | 不选 + 输入 | `text` | — |

  客户端：`RichAsk::parse` 认标题，dock 画成列表（多选方框 `☐/☑`、单选圆点 `○/●`、右侧灰描述）+ 可选字段 + `[Cancel] [Continue]`；`↑↓` 移动、`Space` 勾选、`Enter` 提交、`Esc` 取消。普通 `editor` 仍走模态。
- **守卫**：`a_rich_question_is_unpacked_from_an_editor`、`single_replaces_the_choice_and_multi_toggles_it`、`the_answer_carries_the_ticks_and_the_field_as_json`、`a_rich_multi_question_docks_with_rows_and_a_field`；静帧 `--scene ask-single|ask-multi|ask-single-input|ask-multi-input|ask-text`。
- **为什么用 `editor` 而不是 `custom()`**：`ctx.ui.custom()` 在 RPC 模式返回 `undefined`（TUI 专用），而 `editor` 是协议里唯一"载荷随便放"的方法。等 pi 上游加上 `multiSelect`/`custom` 标志，这条约定可以退成兼容路径。

### 50. 选项与描述之间空一大截 —— spacer 放错了位置
- **现象**：`○ A ................ 第一个选项，适用于方案 A`，中间一片空白。
- **根因**：行内顺序是 `标签 → grow(1) 弹簧 → 描述 → 序号`。弹簧在描述**前面**，把描述推到行的右端，中间自然出现空洞。
- **修法**：顺序改成 `标签 → 描述 → grow(1) 弹簧 → 序号`：描述紧跟标签（行内 gap 8 分隔），富余宽度留在最后。列表（`select`）与富问题（`pi:ui:v1`）两处都改。
- **守卫**：`a_description_sits_beside_its_label_not_at_the_far_edge`——给描述元素一个 key，断言它的 x 落在外层行的**左半部**。这类"位置"问题只能这么测，断言文本存在是测不出来的。
- **教训**：`grow` 的作用是"吃掉剩余空间"，所以它必须放在**你想让后面的东西靠右**的位置。放在中间，等于把中间撑开。

### 51. 选项是一整句话时看不到完整信息
- **现象**：模型把选项写成一整句话（"先审查现状 — 只阅读和梳理当前项目，重点检查目录结构…"），列表里被截成 `先审查...`，用户根本不知道自己在选什么。
- **根因**：三处都按"短标签"设计：行高固定 32、`truncate()`、标签与描述左右并排。任何一个遇到句子都会裁掉内容；并排时两者还会互相挤压成细条。
- **修法**（对齐参考的 question dock：长内容不裁，容器滚动）：
  - 行高 `h(32)` → `min_h(32)` + `py(4)`，行随文本长高；
  - 标签与描述从"左右并排"改成"**上下叠放**"：`col` 里先 `row(序号/圆点 + 标签)`，再描述（`.pl(20)` 缩进对齐到标签文字起点）；
  - 标记（单选圆点）挂在**标签那一行**的 row 里，两行的行不会让圆点浮在中间；
  - 问题标题也 `wrap()`；列表保持 `max_h` + 滚动，塞不下就滚。
- **守卫**：`a_sentence_option_wraps_instead_of_being_clipped`（断言行高 > 40，即真的换行了）、`a_description_sits_beside_its_label_not_at_the_far_edge`（描述在行的左半部）；静帧 `--scene ask-long`。
- **教训**：列表里"看得见全部"优先于"行高整齐"。参考实现的权限 dock 对资源、输入都用 `wrap()`，只有需要扫读的**候选名**才截断——判断标准是"这一行是让你**扫**还是让你**读**"。

### 52. dock 里输入的文字，怎么保证模型能看到
- **问题**：dock 的补充说明框写的东西，最终会不会进 AI 的上下文？
- **链路**（四段，缺一段就丢）：
  1. 输入框 → `dialog.answer`（`on_edit_opt` 路由，缺了它**打字根本进不了 state**——这是之前修过的真 bug）；
  2. `Continue` → `take_answer(Answer::Submit)` → `RichAsk::answer()` 组 JSON `{"kind","selected","text"}`；
  3. `UiResponse::Value(json)` → 写到 pi 的 stdin `extension_ui_response`；
  4. 扩展把 JSON 的 `text` 写进**工具结果的 `content`** → 工具结果进对话 → 模型下一轮读到。
- **关键点**：第 4 段是**扩展的责任**，客户端管不了。约定只保证"字符串原样送达扩展"；扩展若只回 `selected` 而丢掉 `text`，模型就看不到。fixture 的做法是把两者都写进 `content`（`The user chose: …; said: test test 1`）。
- **顺带补的约束**：`Continue` 在"既没勾选也没输入"时置灰（`ready()`），避免发出空回答让模型去猜。
- **守卫**：`the_typed_text_reaches_the_extension_through_the_wire_reply`（字段内容原样出现在 wire reply 的 JSON 里）、`the_answer_carries_the_ticks_and_the_field_as_json`。

### 53. 粘图后对话里只有 `[image]`
- **现象**：发图后用户气泡显示字面量 `[image]`，图片本身不出现。
- **根因**：两层都错。① `content_text` 把图片块映射成占位字符串 `"[image]"`；② 时间线画用户图片**不读消息正文**，它读 `opencode_kit::model::user_files(message_id)` —— 一个按消息 id 索引的附件店，`session_view` 直接从 `Attachment.bytes` 解码（`images/mod.rs::image_sized` 内联路径）。
- **修法**：
  - `apply::user_images()` 把 pi 的 `{type:"image", data(base64), mimeType}` 解成 `Attachment { mime, name, bytes, media: None }`；
  - 用户消息落地时 `model::set_user_files(&id, images)`，**id 必须是 `Message::User` 用的同一个**（这是唯一的关联键）；
  - `content_text` 不再产出 `[image]`（图片不是文字）；纯图片的 prompt 也要能成立（`text.is_empty() && images.is_empty()` 才丢弃）；
  - `history()` 走同一套，历史消息里的图也会显示。
- **守卫**：`a_pasted_image_reaches_the_timeline_attachment_store`、`an_image_only_prompt_is_still_a_message`；静帧 `--scene image-message`（32×32 的占位 PNG 真的画在气泡上方）。
- **备注**：`user_files` 是进程级 store，随消息 id 增长；我们的行数预算（`MAX_MESSAGES`）同时把它的键压住。

### 54. dock 的排版：描述比标签还粗、字段标签重复、行贴着
- **现象**：选项的描述与标签同字号同字重，读起来是一坨；字段上"补充说明"出现两次（标签 + placeholder）；两行选项之间只有 2pt。
- **根因**：描述借用了 `LABEL`（13/16·**530**·faint）——那是**标签**的字面；行间距按"单行 32pt"设的 2pt；字段同时渲染了外层标签与 placeholder。
- **修法**：描述改用 `OPTION_NOTE`（**12/18·440**·muted，比标签小一档、是 prose 不是 label）；行间距 2→4；字段有外层标签时 `placeholder = None`。
- **守卫**：视觉（`--scene ask-long` / `ask-multi-input`）。这类"层级不对"没法断言数值，但要记住原则：**同一行里，描述必须比它描述的标签弱一档**（字号或字重，二者其一）。

### 55. dock 里的提示与输入框，该跟谁对齐
- **问题**：选项行有"标记列"（方框/圆点 14 + 8 间距），选项文字因此比 dock 的左内边距再缩进 30pt；而补充说明的标签与输入框贴在 dock 内边距上，两者差了 30pt，看起来"错位"。
- **判断**：**按文字列对齐，不按盒子对齐**。眼睛沿文字的左边缘扫；一行里既然有标记列，那个标记不是文字，所以"盒子对齐"（都为 12）解决不了观感问题。
- **做法**：定一个常量 `ROW_TEXT_INSET = px(8) + mark(14) + gap(8) = 30`，把**所有位于行外的散文**（问题下的 note、字段的标签、字段本身）都 `.pl(ROW_TEXT_INSET)`；问题标题作为一级标题留在 dock 的内边距上（唯一不缩进的一行，形成层级）。
- **参考实现的对应**：它的 `custom`（Other 字段）是选项卡片列的**兄弟节点**，共享同一卡片度量；我们这里是"裸行 + 标记列"，所以对齐点落在文字列而不是卡片边。
- **守卫**：视觉（`--scene ask-multi-input` / `ask-long`）。原则写下来比数值更重要：**同一层级里，所有文字共享一个左边缘；标题比它管的内容高一级。**

### 56. "输入框丢了"——其实请求里没有 allow_input
- **现象**：某些问题弹出后只有选项，没有补充说明框；用户以为客户端坏了。
- **核实方式**：翻会话文件里那次 `ask_user` 的 arguments —— 模型传了 `kind/note/options/question`，**没有 `allow_input`**。客户端按 payload 渲染，本来就没有字段。
- **责任归属**：**默认值属于"提问方"（工具契约），不属于渲染方**。客户端的原则是"请求说什么就画什么"；如果它擅自给每个问题加一个输入框，扩展拿到的 `text` 会莫名其妙（有的扩展会忽略，有的会当成答案的一部分）。
- **修法**：fixture 的 `ask_user` 把 `allow_input` 默认设为 **true**（`params.allow_input !== false`），要隐藏必须显式传 `false`；`kind: "text"` 无论如何都渲染字段。
- **守卫**：`an_ordinary_editor_is_not_the_convention`、`a_rich_question_is_unpacked_from_an_editor`（payload 字段 → `RichAsk` 的映射），以及静帧 `ask-multi-input` / `ask-single`（有/无字段两种形态）。
- **教训**：UI 缺一块时，先看**请求本身**（会话日志里的工具参数），再怀疑渲染。这一次渲染是对的。

### 57. dock 的三处对齐：标题不跟选项同列、按钮贴左、序号出现两次
- **现象**：① 标题比选项文字靠左 30pt；② `[Cancel][Continue]` 贴在左下；③ 普通 `select` 里每行 `1 main … 1`，序号出现两次。
- **根因**：① 标题留在 dock 内边距，而选项有"标记列"，文字被缩进；② 底栏用 `child(cancel).child(primary)`，没有 `spacer`，自然靠左（参考的底栏是 `spacer + cancel + primary`）；③ 我把序号搬进"标签行"当列标记时，忘了删掉行尾那个旧的。
- **修法**：
  - 标题 `.pl(ROW_TEXT_INSET)`；**普通 select 还要再加列表自身的 `px(6)`**，否则差 6pt（这类"多源内边距"的错位最难看出来）；
  - 底栏统一 `row().child(el().grow(1.0)).child(cancel).child(primary…)`；
  - 序号只留一处（标签行内，`.w(14.0)` 固定宽，保证所有标签同列）。
- **守卫**：视觉（`--scene dock-select` / `ask-multi-input` / `dock-confirm`）。教训：**"同列"要算上中间容器的内边距**；只按最外层 padding 对齐一定会差那几 pt。

### 58. 标题浮在选项文字列上，而它该压在标记列上；以及 `text()` 上的 `.pl` 不生效
- **现象**：标题比"圆圈/序号"那一列靠右 30pt，看起来像缩进错了。
- **判断**：标题命名的是**整个列表**，一个列表的左边缘是它的**标记列**（圆圈、方框、序号），不是标记后面的文字。所以标题压标记列，标题下的散文（note、选项文字、字段标签、字段）再进一列。
- **踩到的坑**：给 `text()` 写 `.pl(8.0)` **不会移动它的盒子**——文字节点的 padding 不参与布局。必须包一层 `row().pl(..)` 再放文字。这个错会静默通过：视觉上"差不多"，只有断言坐标才抓得住。
- **修法**：定死两个常量 `ROW_MARK_INSET = 8`（标记列）与 `ROW_TEXT_INSET = 30`（文字列 = 8 + 标记 14 + 间距 8）；标题用前者包 `row()`，其余散文用后者；序号给一个 14pt 固定宽的行，数字贴左边。
- **守卫**：`a_dock_title_starts_over_the_marks_not_over_their_text`——给标题和每个标记都挂 key，断言 **`presented()` 的 x 相差 < 1pt**（两种 dock 都测）。这是这类"差几 pt"问题唯一能自动化的测法。

### 59. question 的描述被放进了选项的文字列
- **现象**：标题在标记列（8），note 却在文字列（30），看起来是"标题的说明"跑到列表里去了。
- **判断**：**note 属于标题，不属于列表**。它修饰的是"问题"，所以跟标题同列；列表的文字列只放选项自己的文字与字段。
- **最终三列关系**：
  | 列 | 缩进 | 放什么 |
  |---|---|---|
  | 标记列 | `ROW_MARK_INSET` 8 | 标题、标题的 note、圆圈/方框/序号 |
  | 文字列 | `ROW_TEXT_INSET` 30 | 选项标签、选项描述、字段标签、字段 |
  | 右边缘 | — | 底栏按钮（`grow` 弹簧在前） |
- **守卫**：`a_question_note_sits_in_the_title_s_column`（title.x 与 note.x 差 < 1pt），以及 `a_dock_title_starts_over_the_marks_not_over_their_text`。

### 60. pi 没有内置"每个工具都要批准"——权限是扩展，且 `!` 绕开它
- **事实**（`docs/security.md`）：pi 默认不逐次批准工具调用；**权限门是扩展**用 `on("tool_call")` + `ctx.ui.select/confirm` 实现的。`--approve/--no-approve` 只管**项目信任**（是否加载工作区里的扩展/设置），不是工具批准。
- **验证过的触发路径**（不花 token，直接对着真 pi 的 RPC 跑）：
  ```
  printf '%s\n' '{"id":"1","type":"prompt","message":"/dock-confirm"}' | pi --mode rpc -e test/fixtures/dock-demo.ts
  → {"method":"confirm","title":"Allow running `cargo test`?", ...}
  ```
  这就是权限申请在 RPC 上的**全部**形态：一条 `extension_ui_request`，阻塞扩展直到同 `id` 回复。
  `/dock-select` 给出 gate 常用的 `select` 形态（`["Yes","No"]`）。
- **真 gate 要模型**：`tool_call` 只对**模型的**工具调用触发；`!` shell 命令走 `user_bash` 事件，**不经过** `tool_call`，所以 fixture 里的 `rm -rf`/`sudo` 门拦不住 `!` 输入。
- **别踩**：`pi` 不认 `--dir`（那是**客户端**的参数），RPC 会话的工作目录就是进程的 cwd。

### 61. `pkill -x pi` 会杀掉宿主自己（调试客户端时的自杀式清理）
- **现象**：清理旧会话时跑 `pgrep -x pi | while read p; do kill "$p"; done`，终端立刻 `Command aborted`，**当前对话的 pi 会话一起消失**——父进程正是进程名为 `pi` 的那个。
- **根因**：客户端起的子进程也叫 `pi`，而承载开发对话的 pi 也**叫这个名字**。按名字匹配等于把宿主也算进去。
- **修法**：只碰客户端自己的**进程组**。启动时 `setsid`，之后 `kill -TERM -<client_pid>`；或只杀子进程 `pkill -P <client_pid>`。**永远不要** `pkill -x pi`、`pkill -f "pi --mode rpc"`（后者还会匹配到你自己这条命令行，同样自杀）。
- **检查是否误伤**：`ps -o args= -p <pid>` 先看清是 `pi --resume`（宿主的）还是 `pi --mode rpc`（客户端的子进程）。

### 62. 全局快捷键要 `on_key_capture`，而且它不是 `AppSpec` 的字段
- **现象**：把 ⌘K 写进 `spec.on_key`，输入框有焦点时按下去毫无反应。
- **根因**：两层。① Rune 的键盘路由是 **capture → 焦点控件 → `on_key`**，而 composer 几乎总是持有焦点；② Rune 的 `AppSpec` **没有** `on_key_capture` 字段，它挂在 `App` 上（`App::new(spec).on_key_capture(f)`），照着 spec 猜会直接编译失败。
- **修法**：`App::new(spec).init(..).on_key_capture(palette::on_key_capture)`；hook 里对 ⌘K 返回 `true` 吃掉，其余返回 `false` 原样下发。判定用 `ev.is_command('k')`（Cmd，非 macOS 上是 Ctrl），别自己拼 `mods.ctrl`。
- **别忘**：pi 的请求（`state.dialog`）在场时不接管——请求是任务，palette 是绕路。

### 63. `Fit::Fixed` 让 6 行的 palette 占了 600pt 空白
- **现象**：⌘K 打开后卡片固定在 600 高，下面一大片空。
- **根因**：`sized_modal(.., DialogSize::Large, Fit::Fixed, ..)` 取的是 `size.height()` 的**上限**，不是内容高度；`Large` 的上限是 `min(win_h-96, 600)`。
- **修法**：palette 用 `Fit::Content`（`Large` 宽度保留，高度随内容），列表自己 `.max_h(360)` 且**不要** `grow(1)`——内容自适应 + 子元素 `grow` 是循环约束，Rune 会按上限兜底。
- **守卫**：`the_palette_hugs_its_rows_and_shares_its_input_box_column` 断言卡片高度 < 480（8 行）、宽度 > 600。

### 64. 宽松的子序列匹配会让每条长描述命中每个查询
- **现象**：查 `chat` 时 "Attach folder…" 也留在结果里。
- **根因**：逐字子序列匹配在长描述上是**几乎总成立**的——"attach folder directory path" 里按顺序能凑出 c-h-a-t，一个词取一个字母。
- **修法**：给匹配跨度设上限 `span > query.len() * 3 + 8` 就判为不匹配；再加上前缀命中加分、词首加分、连续命中加分。
- **守卫**：`hidden_keywords_answer_words_that_are_not_on_screen`（`chat` 只应命中 New session 的隐藏关键词）。

### 65. ⌘K 在某些系统上根本收不到：给同一功能留一条指针路径
- **现象**：用户报"⌘K 无法验证，和系统快捷键重复了"。
- **判断**：不是实现错，是**按键被系统吃掉**。一个窗口收不到的快捷键不是快捷键。
- **修法**：① ⇧⌘P 也绑定（`ev.is_command('p') && ev.mods.shift`），⌘K 保留作别名；② **更要紧的是给一条不依赖键盘的入口**——`+` 菜单里加 "Command palette…"（note 写 `⇧⌘P`），`palette::open` 直接调用。凡是"只有快捷键能到"的界面，都补一个可点入口。
- **守卫**：`cmd_k_toggles_but_never_over_a_pi_request`（⌘K、⇧⌘P、裸 ⌘P 三者行为分开断言）、`the_add_menu_opens_from_the_button_and_lists_both_actions`（含新行）。

### 66. pi 的 `set_session_name`/`export_html` 只作用于**当前**会话
- **事实**（`docs/rpc-commands.md`）：两条命令都没有 session 参数，改的是 pi 已打开的那个。
- **后果（第一版做错了）**：我把这两行**按"是否当前会话"隐藏**，结果 40 行里 39 行只有一个 Open——用户直接指出"应该常驻"。
- **正确做法**："是否打开"决定的是**怎么做**，不是**能不能做**：见 #68。
- **坑**：菜单会在开改名卡时先关掉，卡里若回头问"我是哪一行"就问不到了。**id 必须在 `Rename` 里带着**。守卫：`renaming_updates_the_row_without_waiting_for_a_rescan`（第一次跑就抓到侧栏标题没更新）。
- **未做**：删除。pi 没有 RPC 删除会话，直接删 `~/.jsonl` 是 pi 可能还开着的文件的破坏性操作——要做得单独带确认与回收站。

### 67. 右键菜单不是弹窗：用 `opencode_ui::popup`，别手搓卡片
- **现象**：第一版把会话行右键做成了**屏幕居中的 modal 卡片**（有标题、有 scrim、要按 Esc）。用户一眼看出不对："不应该是弹窗，应该是右键菜单样式"。
- **判断**：右键的语义是**在指针处、就地、非模态**——不遮背景、不抢全窗焦点、点别处即关。这些不是样式细节，是**交互契约**。
- **关键发现**：参考实现里**已经有整套菜单系统** `opencode_ui::popup`（`menu-v2`）：`Menu`/`Item`（`note`/`checked`/`danger`/`shortcut`/`submenu`）、`open_drawn` + `PopupAnchor::Point(x, y)`、`key`、`view`、`poll`、`PopupHost`（4 个方法）。手搓的东西全都在里面，而且行高/边界翻转/子菜单朝向都是参考的数值。
- **落地**：`impl PopupHost for State`（`popup`/`popup_mut` 给 `Popup<State>`，`knobs`/`clock` 本来就有）；右键 `on_secondary_press(|s, press, tx| …)` 拿 **`PointerPress { x, y }`（已是窗口点）**；`popup::view` 叠进 view、`popup::key` 进 keys、`popup::poll` 进每帧。
- **别再犯**：`Tx::popup_menu` 只在 macOS/Windows 有效，Linux 上必须 `open_drawn`（这与 pitfalls #11 同源）。
- **守卫**：`the_menu_opens_at_the_pointer_with_one_row_each`——开在 `[120, 240]`、`popup.is_open()` 为真、Esc 吃掉并关闭。

### 68. 功能常驻：能力差异不能变成"这一行没有这一项"
- **现象**：右键菜单里 Rename/Export 只在当前会话那行出现，用户："为什么必须打开会话才有，应该常驻"。
- **判断**：菜单里**缺一项**会让整块功能看起来不存在（40 行里 39 行都缺）。缺的应该是"这一步要走多远"，不是入口本身。
- **修法**（按 pi 的真实能力分三种）：
  | 会话状态 | Rename | Export |
  |---|---|---|
  | pi 已加载（当前） | `set_session_name`（RPC，pi 内存与文件同步） | `export_html`（RPC） |
  | 未加载 | **追加一条 `session_info` 条目**（`docs/session-format.md` 的格式，最后一条生效；`parentId` 取文件末尾条目的 id） | 先 `switch_session`，`get_state` 报告落位后再导出（`pending_export`） |
- **两个必要的配套**：
  1. `sessions::read_head` 必须**读名字**（最后一条 `session_info`）并优先于首条用户消息，否则改名后侧栏还是旧标题——pi 自己的 picker 也是这个规则。
  2. 尾部只读 64 KiB 找 `parentId`：长会话的第一千字节对最后一个条目一无所知。
- **时间戳/ID**：pi 写 RFC3339 与 8 位十六进制 id；没有时间库就自己算（`civil_from_days`），别写 `0` 或空串——格式一旦不对，pi 加载时整条丢弃，名字"改了又没改"。
- **守卫**：`every_row_offers_the_same_actions_closed_or_open`、`renaming_a_closed_session_appends_one_entry_and_needs_no_switch`（追加后 `read_head` 读出名字）、`exporting_a_closed_session_waits_for_it_to_be_loaded`。

### 69. 导出要问"存哪"，导入没有 RPC——但文件格式就是接口
- **导出路径**：`export_html` 带 `outputPath`，所以先弹**另存对话框**（`Tx::save_file`，`file_name` 用会话名 slug + `.html`，`filters = [("HTML", ["html"])]`），选完再发命令。会话名当文件名：`slug()` 只留字母数字，其余压成一个 `-`，中文保留。
- **未加载的会话导出**要两步：先选路径 → 记 `PendingExport { session, output }` → `switch_session` → `get_state` 报出落位后才导出。**顺序不能反**：路径不确定之前不能切会话。
- **导入**：`/import` 是 **TUI 内建**命令，`get_commands` 不含内建、RPC 也没有 import。但会话就是**有文档格式的文件**，`switch_session` 收路径——所以客户端导入 = ①校验首行 `type=="session"` 且有 `id`；②按 pi 的命名 `<header timestamp 扁平成 - >_<id>.jsonl` 复制进目录（同 id 已存在就不再复制）；③重扫列表；④`switch_session`。
  - **已实测**：把一份 `.jsonl` 复制进 sessions 目录后对真 pi 发 `switch_session`，返回 `success:true`（它只会警告找不到原来的模型）。
  - **与 pi 的一处故意偏离**：pi 的 `/import` 保留会话原本的 `cwd`；客户端一次只显示一个工作区，按其 `cwd` 归档等于"导入完什么也没发生"。所以文件落在**当前工作区**目录，header 里的 `cwd` 原样不动（那是会话自己的记录，不是我们该改的），并在 cwd 不一致时给一行提示。
- **守卫**：`importing_copies_the_file_and_keeps_its_id`（命名、id、二次导入不复制）、`an_imported_session_lands_in_the_workspace_the_client_reads`（重扫能看到，标题取首条用户消息）、`a_file_that_is_not_a_session_is_refused`、`the_export_file_name_is_the_session_name_as_a_slug`。

### 70. 复用参考的 toast 之前，先给它 `window` 和 `composer` 两个 key
- **现象**：接上 `opencode_ui::toast` 后样式对了，但卡片**压在输入框上**，`ComposerClearance::Session` 像是没生效。
- **根因**：`toast_bottom()` 用 `rune::memo::layout_with("window", …)` 和 `("composer", …)` 读上一帧布局，**读不到就直接 `return base`**（48pt）——静默退回，不报错。我的根节点叫 `root`，参考的根叫 `window`（`apps/desktop/src/shell/view/mod.rs:564`），于是永久走 base。
- **修法**：根改成 `col().key("window").role("window")`，里面再套一层 `key("root").padding(8)` 给 shell；三个浮层（dialog/palette/session_menu）量尺寸改用 `cx.layout_size("window")`（它们现在才是真正的窗口尺寸，之前被 8pt inset 缩过）。
- **守卫**：`a_notice_sits_above_the_composer_rather_than_over_it`——断言 toast 的底边 ≤ `composer-dock` 的顶边。注意**要跑第二帧**：第一帧还没有上一帧的布局 memo。
- **顺带**：参考 toast 自带按钮机制（`ToastButton`/`ToastAction`），"导出的文件一键打开"不用自己造——`Notice::Open(path)` 走 `tx.open_path`，`Notice::Reveal(path)` 走 `tx.reveal_path`（`crates/rune/src/open_path.rs`，不是文件对话框）。

### 71. 窄窗不是"缩一下"，是"换一个布局"——并且要告诉被复用的视图
- **现象**：窗口拉窄后，240pt 侧栏吃掉 40% 宽度，会话列被挤成一条；而且时间线的左右内边距还是宽窗的。
- **关键发现**：参考的宿主每帧调 `session_view::style::set_narrow(narrow)`（`shell/view/mod.rs:188`），被复用的视图据此切内边距/抽屉/表格形态。**我没调用过**，所以时间线永远按宽窗画。
- **修法**：
  - `narrow = window_w < 720`（`cx.layout_size("window")`）；
  - 每帧 `session_view::style::set_narrow(narrow)`，**在构建视图之前**；
  - 窄窗：侧栏不再进流（`children((!narrow).then(...))`），改为**抽屉**：全窗 `sidebar-drawer`（内含 scrim 负责"点外面关闭"）+ 240pt 的 `sidebar-sheet`；
  - 表头在窄窗只留两个事实（哪个会话、上下文用量），`Sessions ▸` 按钮作为入口；模型名/连接词让位——圆点已经在说连接了；
  - Escape 顺序：**先关抽屉**，再关通知，最后才是中断这一轮。
- **坑**：抽屉的 `on_press` 不能挂在整块上——那会把点击列表行也当成"点外面"。scrim 单独一层，行归行。
- **坑 2**：表头里 `text(...).truncate()` 不加 `grow/shrink/min_w` 会被挤成一个字（截图里就是 `p`）。窄窗的标题必须 `.grow(1.0).shrink().min_w(0.0)`。
- **守卫**：`a_narrow_window_gives_the_list_a_drawer_and_the_conversation_the_width`（600pt 时 panel 宽 > 560、抽屉 sheet 240、列表在抽屉里）、`a_wide_window_keeps_the_list_in_flow_and_no_drawer`。静帧：`--scene drawer --size 560x760`。

### 72. "没有任何变化"——先量窗口，再看断点
- **现象**：做完窄窗改造后用户说"为什么没有任何变化"。
- **实测**：`hyprctl clients -j` → 窗口 **1261×1390 px**，scale 1.4 → **900×720 pt**。断点是 **720 pt**，所以根本没进窄窗分支。**这一轮的所有改动都在断点后面，宽窗下本来就一模一样。**
- **教训**：
  1. **改动落在断点后面时，宽窗必须也有可见改进**，否则用户无法判断你是不是白干。这轮补了侧栏"Filter sessions…"。
  2. 布局分支要**能自证**：加一行日志 `pi-client: window 900×720 pt, narrow=false`，只在分类变化时打一次（`thread_local! + Cell`），下次"没变化"十秒就能定位。
  3. 平铺窗口管理器下 `hyprctl dispatch resizeactive` 不生效（本机 Hyprland 走 Lua dispatch），验收窄窗布局只能靠 `--snap --size 560x760` 静帧——**静态验收也要能跑**，不能只依赖现场拖动。

### 73. 首启不该"默默认领 cwd"；欢迎页要能被静帧验收
- **现象**：用户要"没有项目时给一个欢迎页"。而原来的 `start()` 每次启动都把进程 cwd 记成项目，于是**永远有项目**，欢迎页不可能出现。
- **修法**：`setup` 分三支——`--dir` > 上次项目（目录仍在）> **都没有 → 不起 pi 子进程**，窗口就是欢迎页（Add project… / 最近项目列表）。选了目录才 `switch_project` → 起进程。
- **静帧验收的坑**：`--scene` 在 `setup` **之前**执行，`setup` 会把 `projects` 从配置里读回来并覆盖场景清空的结果，所以"欢迎页场景"永远显示成 shell。正确做法：**用空配置目录跑一次无场景静帧**
  ```sh
  XDG_CONFIG_HOME=/tmp/empty-cfg ./target/debug/pi-client --snap /tmp/welcome.png
  ```
  这也是 `XDG_CONFIG_HOME` 值得在客户端里支持的原因（配置目录可注入 = 可测试）。
- **测试的连带影响**：默认 `State` 没有项目 → 大量"shell 布局"测试会看到欢迎页而失败。helpers 里让 `runtime()` / `runtime_at()` 默认带上一个项目，只有 `runtime_home()` 例外——**默认值要落在"绝大多数测试关心的地方"**。
- **守卫**：`with_no_project_the_window_is_the_welcome_page`、`the_welcome_page_lists_the_projects_to_reopen`、`the_sidebar_offers_a_new_and_an_import_without_a_menu`。

### 74. "删除"要分成两件事，而且必须说清哪一个不可逆
- **背景**：会话列表来自目录扫描（`~/.pi/agent/sessions/--<cwd>--`），所以"从列表移除"如果只改内存，下次扫描就回来了——必须有**持久化的隐藏集合**。
- **两种删除，两套语义**：
  | 动作 | 落盘 | 可逆 |
  |---|---|---|
  | `Remove from list` | `~/.config/pi-client/hidden-sessions.json` 里记一条 | **可逆**（Undo 按钮，`Notice::Unhide`） |
  | `Delete for good…` | `std::fs::remove_file` 删 `.jsonl` | 不可逆 |
- **文案就是契约**：前者写 `the file stays`，后者写 `deletes the .jsonl` + 卡片里 *"This cannot be undone."*；按钮字分别是 `Remove` / `Delete`（Danger 红）。
- **不许删当前会话**：pi 正开着那个文件往里追加，删了要么失败要么让 pi 写进已删除的 inode。所以当前行的菜单里**根本没有** Delete 这一项（不是禁用，是不出现）。
- **卡片要统一**：原来的 `project_removal` 卡片泛化成 `state.confirm: Confirm { title, subject, detail, note, ok, danger, action }`，三种动作（忘项目/隐藏会话/删会话）共用一张卡——**一个确认组件，三种决定**，比三张各写一遍更不容易走样。
- **守卫**：`removing_a_session_from_the_list_asks_and_keeps_the_file`、`deleting_a_session_for_good_says_it_cannot_be_undone`、以及 `session_menu` 里"当前会话没有 Delete 项"的行集断言。

### 75. 列表滚动要能"看得出能滚"
- 会话列表本来就是 Rune 的滚动视口（滚轮/触控板可用），但 `Bar::Native`（`scrollbar.css`）**只在指针悬停时**露出 4pt 药丸，静帧和远看都是"没有滚动条"。
- 换成 `opencode_ui::scroller` + `.always_visible()` + `.stable_gutter()`：gutter 常驻，行宽不因内容多少而变；overflows 时条常显。
- 静帧里看不到条是正常的（悬停语义）；验收看 `--tree` 里 `sessions-scroll-scroll-area` 在不在，以及最后一行是否被裁切。

### 76. 健康状态不该用文字说；只有失败才值得开口
- **要求**：右上角不显示模型名；连接成功是**绿点**、不写字；**失败才显示文字**并支持**手动重启**。
- **做法**：
  - 表头删掉模型名（composer 的模型 chip 已经有，重复一次只是噪声）；
  - `dot` 三色：失败 `p.danger` / 运行中 `p.accent` / 正常 `p.success`；
  - 文案只在 `trouble` 时出现：`starting` / `reconnecting…` / `disconnected` / `stopped` / `not running`；
  - 死亡的两种（`disconnected`/`stopped`/`None`）额外给一个 `Restart` 按钮 → `pi::restart`：
    `shutdown` → 清状态 → 用**保存的 waker** 重新 `start`（没有 waker，新子进程的 reader 线程唤不醒窗口）。
- **不可用场景**：`--scene` 在 `setup` 之前跑，而 `setup` 会起 pi，所以"死亡表头"的静帧不可能成立（两个场景字形数一模一样就是证据）。这类状态只能靠**测试**断言（`State` 没有 supervisor 就是死态），别指望静帧。
- **守卫**：`the_header_names_no_model_and_a_healthy_dot_says_it_alone`、`a_dead_agent_says_so_and_offers_a_restart`。

### 77. 复制这种"没有可见结果"的动作，必须有回报
- **现象**：右键 `Copy path` 之后界面毫无变化，用户不知道是复制成功了还是点空了。
- **修法**：`tx.copy()` 之外再 `note_said("Path copied", <the path>)`——通知里把**复制了什么**也写出来，这样连"复制对了吗"都不用再问。
- **规则**：凡是"用户看不见结果"的动作（复制、导出、隐藏、重命名）都要有一条回执。

### 78. 静帧不该起 pi：`--scene` 在 `setup` 之前跑，`setup` 会把它抹掉
- **现象**：写了个"拖动预览"场景，静帧里却是本机真实的 15 个会话。
- **根因**（`rune/src/app/run.rs::try_into_parts`）：scene 函数在 `init` **之后、`setup` 之前**执行，而 `setup` 里 `pi::start` 会 `scan` 本机会话目录并覆盖 `state.sessions` / `projects`。所以**凡是依赖 setup 所碰状态的场景都不成立**。
- **修法**：`main` 先看自己的 argv 里有没有 `--snap/--tree/--scene/--script/--video/--first-pixels`，置 `TOOLING: AtomicBool`；`setup` 在 tooling 下**既不起 pi、也不扫目录**，只把 cwd/project 填上。场景于是原样保留。
- **顺带好处**：每次 `--snap` 不再拉起一个真的 pi 子进程——静帧快、稳定、且只反映这一台机器上的 UI，不反映它的会话目录。
- **规则**：**静帧的输入必须由场景自己决定**，不能掺环境状态，否则截图不可复现。

### 79. 拖拽排序：顺序要自己记，因为列表是目录扫描
- **事实**：会话没有"顺序"这个存储——它们是 `~/.pi/agent/sessions/--<cwd>--/*.jsonl`，扫描按 mtime 排。
- **做法**：把顺序单独存 `~/.config/pi-client/session-order.json`（path 数组）；`refresh_sessions` 先按隐藏集合过滤，再用 `apply_order` 排序——**已记录的在前面按记录顺序，没记录过的跟在后面保持"最新在前"**。
- **手势**：`El::on_drag` 的 `Drag { phase, dy }`（`dy` 是**窗口点**）。行高 28 + gap 2 = 30pt 的**步距**把 `dy` 换成行数：`to = from + round(dy / 30)`，钳在 `0..len-1`；`Phase::Up` 且 `!drag.cancelled()` 才落盘。
- **反馈**：被拖的行 `opacity 0.45`，落点画一条 2pt 的 accent 细线（`session-drop-line`）——**先看见落哪，再松手**。
- **守卫**：`a_manual_order_outlives_the_scan`、`a_session_the_order_has_never_seen_lands_after_the_ones_it_has`、`moving_a_row_onto_itself_changes_nothing`、`a_drag_previews_where_the_row_would_land`（细线在目标行上方 2pt）。

### 80. 表头不留占位标题
- 表头原来在会话没名字时显示 `pi`——窗口本身就是 pi，这个字什么也没说。现在**只显示真实会话名**（`identity.session_name`），没有就一个绿点加用量。
- 守卫：`the_header_shows_no_placeholder_title`（无名时整屏没有一行恰好是 `pi`；有名时照常显示）。

### 81. 收起侧栏的按钮不能跟着侧栏一起消失
- **要求**：收起侧栏后 icon 仍要在，再点能打开。
- **做法**：把"有侧栏"和"没侧栏"当成同一个二态——`aside = !narrow && !state.sidebar_collapsed`。只要 `!aside`（窄窗或已收起），表头就出现 `Sessions ▸`，抽屉复用窄窗那套（scrim + sheet）；点 `Sessions ▸` 的 drawer 打开后，点条会话顺手把它关掉——**抽屉留在原地会盖住刚打开的会话**。
- **顺带**：`!aside` 时表头同时带上项目 chip（不只是窄窗），否则收起后"这是哪个项目"就无从看起了。
- **守卫**：`the_aside_collapses_to_a_header_button_and_comes_back_as_a_drawer`（收起后 sidebar 不在、toggle 在、抽屉待命；点开后 drawer 在）。

### 82. 计数和入口：小东西也有布局
- **会话数**从"一列灰色数字"改成**徽标**（`px 6 · py 2 · radius 6 · fill(p.layer2)`），并和 `«` 收起按钮同排右对齐——顺序断言 `chip.x < count.x < collapse.x`，三者同一行。
- **进入首页**：项目菜单第一项 `Home`（note "no project open"），⇧⌘P 也有；动作是 `pi::go_home`：**不忘记任何项目**，只是 `shutdown` 子进程 + `projects.active = None` + 清空会话列 → 欢迎页；运行中拒绝（"Esc the running turn first"）。
- **注意**：`go_home` 会把 `active = null` 写进 `projects.json`，所以"上次项目"不会在下次启动把它拉回来——这正是"我离开首页"的意思。

### 83. 收起侧栏：一个图标，两处出现；侧栏是一张四角带边框的卡
- **用户指出的三处**：① 收起逻辑不对（我用了 `Sessions ▸` 文字，位置和形态每次都变）；② 侧栏**底部没有圆角和边框**；③ 要参考 Claude 的折叠与 opencode-rune 的样式。
- **参考的做法**（`apps/desktop/src/shell/view/sidebar/peek_chrome.rs::toggle_button`）：一个 28pt 方形按钮，图标是 Rune 自带的 `LAYOUT_LEFT`（未开）/ `LAYOUT_LEFT_FULL`（已开，左栏填色），`radius 6`、`hover(p.hover)`。**同一个控件**在侧栏展开时位于侧栏头右侧，收起后位于会话列头的首位——点它关，也是点它开。
- **拿到了图标**：`rune-theme-opencode = { git = ".../rune", rev = d1bc809… }`（与 rune 同 rev，本来就在 lockfile 里，经 `opencode-ui` 引入），`rune::icon(&ICONS::LAYOUT_LEFT_FULL, 16.0).color(p.icon_muted)`。
- **侧栏是卡片**：`radius(PANEL_RADIUS) · fill(p.bg_base) · border(1.0, p.border) · clip_soft(PANEL_RADIUS)`。之前它裸在 `bg_deep` 上，所以底部是直角、也没有描边——**卡片要有四条边**，`h_full` 不会替你圆底角。
- **陷阱**：用 `s.index(起点)` / `s.index(终点)` 做整段替换时，若终点在起点**之前**，`s[:start] + new + s[end:]` 会把中间整段复制一遍——编译期才发现重复定义。改大段前先确认两个锚点的先后。
- **守卫**：`the_aside_collapses_to_a_header_button_and_comes_back_as_a_drawer`（收起后 `sidebar-toggle` 仍在、`sidebar` 不在；再开是抽屉）、`the_session_count_is_a_badge_beside_the_collapse_button`。

### 84. 两张卡片并排要有间距——`gap` 不会从 `padding` 继承
- **现象**：给侧栏加了圆角和描边后，两张卡片**贴在一起**，看上去像一张卡中间画了条缝。
- **根因**：shell 的 `row()` 没有 `gap`；窗口的 8pt `SHELL_INSET` 只把整排卡片和窗边隔开，**不管卡片之间**。
- **修法**：`row().key("shell").gap(SHELL_INSET)`——把窗边那道 8pt 复用成卡间距，于是"卡 / 8pt / 卡 / 8pt / 窗边"处处一致。
- **守卫**：`the_aside_and_the_session_column_are_separated_by_a_gap`（断言 `panel.x - (sidebar.x + sidebar.w) == 8 ± 0.5`）。这类"间距/对齐"用**坐标差**断言，别截图肉眼看。

### 85. 滚动条槽位会吃掉右边距——列表左右不对称
- **现象**：会话行左边距 8pt、右边距 16pt，看着"两边不一样"。
- **实测**（dump 布局）：`sidebar` 240，padding 8 → 内容 16..240；`sessions-scroll-scroll-area` 16..240，但**行** 16..232 —— 少的 8pt 正是 `stable_gutter()` 预留的滚动条槽。
- **修法**：`Bar::ScrollView`（**overlay** 拇指，浮在内容上、不占宽度）+ 去掉 `stable_gutter()`。行于是稳定 8/8。
- **取舍**：`Bar::Native` 的槽位只在溢出时出现，但一出现右边就多 8pt；要"永远对称"就选 overlay。
- **守卫**：`a_session_row_keeps_equal_margins_inside_the_aside`（`row.x - aside.x == aside.right - row.right`，±0.5）。

### 86. 会话行照参考的 recent-tab-row 来
- 参考 `shell/view/sidebar/rows.rs::recent_tab_row`：28pt 单行、`px(8)`、`radius 6`、**16pt 前置徽标**、`UI_MED` 标题 + 尾部渐隐（`truncate_fade`）、当前项用更实的底色与 `p.text`。
- 我的落地：18pt 圆角徽标（`layer2` 底 + 标题首字，`UI_SMALL`）、当前会话标题 `UI_MED` + `p.text`，其余 `UI` + `p.muted`，`truncate_fade()`，时间仍在尾部 `LABEL/faint`。
- **徽标取首字**要跳过空白并大小写归一；空标题给 `·`，不要留 0 宽的方块。
- **守卫**：`a_session_row_carries_a_badge_and_a_medium_title`（行高 ≥28、首字在、标题在）。

### 87. 侧栏自己的动作要做成"导航行"，不是带边框的按钮
- **体感问题**：`[+ New session] [Import…]` 是两个带描边的按钮，`Filter sessions…` 是带框输入框——压在会话列表上方，**看起来像表单**，和下面同一种"行"的语言割裂。
- **参考的语法**（`menu-v2` 行 / Claude 的侧栏）：一行 = **16pt 前置图标 + 标签**，30pt 高、`px(8)`、`radius 6`，平时透明、悬停才铺 `p.hover`，**没有边框**；搜索是同一行里的输入框（`MAGNIFYING_GLASS` + 占位文字）。
- **落地**：`nav_row(p, key, glyph)` 生成骨架，调用方接 `.child(text(..))` 和 `.on_press(..)`；三个入口（Filter / New session / Import session…）竖排同宽同左缘：
  ```
  🔍 Filter sessions…
  ✎  New session
  ↓  Import session…
  ```
- **图标**：`rune_theme_opencode::icons::{MAGNIFYING_GLASS, NEW_SESSION, ARROW_DOWN_TO_LINE}`，16pt、`p.icon_muted`。
- **守卫**：`the_sidebar_offers_a_new_and_an_import_without_a_menu` 改成断言**纵向堆叠**：`filter.y < new.y < import.y`、左缘相同、宽度相同（原来是同一行左右排）。

### 88. "新建会话点了没反应"：`new_session` 要和查询**串行**，不能并发
- **现象**：点侧栏 `New session` 毫无变化。
- **根因**（用真 pi 的管道复现，顺序一目了然）：
  ```
  发出: {"id":"n1","type":"new_session"} {"id":"s1","type":"get_state"} {"id":"m1","type":"get_messages"}
  回来: s1(旧会话 id) → m1(旧消息) → n1(success)
  ```
  pi **先把查询答了，最后才建新会话**。所以我在发 `new_session` 后立刻发 `get_state/get_messages`，读回来的还是**旧会话**，客户端把旧 transcript 又装了一遍——看起来什么都没发生。
  正确顺序：单独发 `new_session` → 等它的 `response` → 再发 `GetState`/`GetMessages`（实测 `get_messages` 此时为 `[]`，`sessionId` 已换新）。
- **顺带修的两处**：
  1. 不在点击时 `reset_session`，而是**等 `new` 响应回来**再清——否则运行中的那一轮会被抹掉，而扩展还能 `session_before_switch` 取消这次切换；
  2. `apply_response` 增加 `Some("new")` 分支：`reset_session` + `history_pending = true` + 发两个查询。
- **守卫**：`a_new_session_answer_clears_the_old_transcript_and_asks_again`（apply 层）、`tapping_new_session_is_a_press_with_a_consequence`（`rt.click("new-session")` 必须给出反馈——没有子进程时是 toast `open a project first`，**行不能是死按钮**）。

### 89. 新会话/发了消息，侧栏不出现新行：列表是扫描出来的，要有人请它重扫
- **现象**：新建会话、发第一条消息之后，左侧列表还是原来的那些行。
- **根因**：侧栏只有一个来源——扫 `~/.pi/agent/sessions/--<cwd>--/`。它只在启动、切项目、导入、隐藏时被调用过；**会话文件是 pi 在收到第一条用户消息时写的**，客户端不重扫就永远看不到。
- **修法**：加一个 `sessions_dirty` 标志，两处置位、每帧一次消费：
  1. `get_state` 的 `session_file` **变了**（新会话/切换）→ dirty；
  2. `message_end` 的 `role == "user"`（第一条消息给会话命名、落盘）→ dirty；
  3. `pi::poll` 开头：`if state.sessions_dirty { state.sessions_dirty = false; refresh_sessions(state); }`——**只在多有事时扫**，不要按定时器轮询。
- **标题从哪来**：`sessions::read_head` 取首条用户消息（若有 `session_info.name` 则优先）——所以"第一句就是标题"是建立在这条消息已经写进文件之上的，消息结束后重扫才不会拿到空标题。
- **守卫**：`a_prompt_marks_the_sidebar_for_a_rescan`（apply 层置位）、`a_new_session_file_lands_in_the_sidebar_after_a_rescan`（`refresh_sessions_in` 对临时 sessions 根扫出 1 行、标题=首句、id 正确）。

### 90. 排序：默认按更新时间倒序；"正序"对名字是 A→Z，对时间是旧→新
- **要求**：默认更新时间倒序（最新在上）；加排序按钮，支持 名称 / 创建时间 / 更新时间 × 正序 / 倒序。
- **数据**：`Session` 原来只有 `updated`（mtime）。补 `created`：**优先 header 的 `timestamp`**，其次文件名前缀 `2026-01-01T10-00-00-000Z`，最后才退到 mtime——自己写了 RFC3339 → epoch 的解析（`days_from_civil` 是 `civil_from_days` 的逆运算）。
- **模型**：`Sort { key: SortKey{Updated|Created|Name|Custom}, ascending: bool }`，默认 `{Updated, false}`。存 `~/.config/pi-client/session-sort.json`。
- **语义**：`ascending` 对时间是"旧→新"；对**名称**是 A→Z（这符合直觉，别把两个轴的"正序"强行统一成一种方向）。同值时回退到更新时间倒序，避免抖动。
- **名称排序是自然的**：`session 2` 要在 `session 10` 前面。**只按字符串比较会得到 `10 < 2`**（第一次就跑挂）。要切分成 Num/Text 段分别比较：数字段按数值、文本段小写比较、数字段排在同位置文本段前。
- **与拖拽的关系**：拖动写 `session-order.json` 并把 key 置为 `Custom`；**再选任何真实 key 就清空那份手动顺序**——拖出来的顺序不该压过用户后来选的排序。
- **UI**：侧栏头 `[count] [⇅ ↓] [▣]`，按钮上直接写着当前键的箭头（倒序 `↓` / 正序 `↑`，Custom 只显示图标），点开 popup 菜单勾选 key 与方向。
- **又一次切片事故**：`s.index(终点)` 落在 `s.index(起点)` 之前，`s[:start] + new + s[end:]` 复制了整段，编译报 `apply_sort defined multiple times`。**改大段先断言 `start < end`**（这次是第二次踩，教训照抄 #83）。
- **守卫**：`sorting_by_name_is_natural_and_honours_the_direction`、`the_sort_round_trips_through_its_file`、`a_session_carries_its_creation_time_from_the_header`、`a_file_name_stamp_is_read_when_the_header_has_none`、`the_sidebar_shows_how_the_list_is_ordered`（按钮存在 + 默认 `↓` + Name/asc 显示 `↑`）。

### 91. 排序图标自己画（图标集里没有 sort-desc）；AI 工作时圆点要呼吸
- **计数去掉**：侧栏头不再显示会话数徽标——列表本身就在下面，数字是重复信息。头行变成 `[项目 chip] [排序按钮] [折叠按钮]`。
- **排序图标**：`rune_theme_opencode::icons` 里**没有** `sort`/`sort-desc`（172 个图标里只有 `CHEVRON_GRABBER_VERTICAL`、`ARROW_UP` 等）。用户要的是"三横杠递减"，于是用 3 个 `el()` 直接画：`14 / 9.5 / 5` 宽、1.5 高、`radius 0.75`、`gap 2.5`，颜色 `p.icon_muted`，旁边再放一个 `↑/↓` 表示方向。**图标缺失时自己拼，比换个语义相近的凑合要诚实**。
- **呼吸**：表头 `dot` 的透明度 = `breath(clock)`，**1.2s 正弦**在 0.35–1.0 之间（0.3s 最亮、0.9s 最暗），只在 `live && healthy` 时生效；其余状态固定 1.0。
  - **帧从哪来**：`session_view::poll` 的 Working 动画本来会持续唤醒，但**别依赖别人**——`pi::poll` 在 `state.streaming` 时 `tx.wake_at(seconds + 1/30)`，30fps 自己保证时钟在走。
  - **可测**：把相位抽成 `view::breath(clock) -> f32` 纯函数，断言 0.3→1.0、0.9→0.35、0→0.675 以及 120 个采样点都在 [0.35, 1.0]。UI 的"动效"也要能单测，否则只能靠眼睛。
- **守卫**：`the_sidebar_header_carries_no_session_count`（徽标不在，chip < sort < toggle）、`a_working_turn_breathes_the_status_dot`、`the_sidebar_shows_how_the_list_is_ordered`。

### 92. 首页：一屏说清"这是什么、怎么开始、最近在哪"；打开项目自带会话
- **版式**（`welcome()`）：560pt 卡、`padding 28`、`radius 16`、发丝边 + ring 阴影；上半是 **π 标记（accent，26pt/600）+ pi / A native client for pi** 与一句说明；中间**主按钮 `Open project…`**（参考的 `ButtonVariant::Contrast`）+ `Ctrl+O` 键帽；下面是 `RECENT` 小标题与 44pt 行（`FOLDER` 图标 · 名字 + 路径两行 · `CHEVRON_RIGHT`），空列表给 "No recent projects yet."。
- **打开项目自带会话**：`pi::start()` 原来直接 `sessions::scan(cwd)`——**绕过了隐藏集合与排序**。改成 `refresh_sessions(state)`（= scan → 过滤 hidden → 按 `session_sort` 排 → 写 `state.sessions`）。所以"打开项目后自动导入会话"是一条路径出来的：`switch_project`/`add_project` → `start` → `refresh_sessions`。
- **静帧怎么截首页**：`--scene` 走 tooling 分支，该分支默认**拿进程 cwd 当项目**（否则所有 shell 场景都会变成首页）。加 `FORCE_HOME: AtomicBool`：`main` 看到 `--scene home` 就置位，setup 不再兜底 cwd —— `--scene home --snap x.png`（配 `XDG_CONFIG_HOME` 注入最近项目）。
- **守卫**：`with_no_project_the_window_is_the_welcome_page`（"Open project"、Ctrl+O、"No recent projects yet"、按钮存在）、`the_welcome_page_lists_the_projects_to_reopen`（RECENT 标题、行高 44、同行同宽）。

### 93. "关闭项目"和"Home"是同一件事，按有没有项目换个说法
- **要求**：项目菜单加"关闭项目"，关闭后进入首页。
- **其实已有 `Home` 做同样的事**（`pi::go_home`：shutdown 子进程、清 cwd/sessions、`projects.active = None`、写 config）。所以不新增第二个动作，而是**给同一个动作按状态命名**：项目开着时叫 `Close project`（note `stop pi and go home`），没开项目时叫 `Home`（note `no project open`）。两个名字并排会让人以为它们不一样。
- **不忘记任何东西**：`projects.list` 不清空（重开是一下点击，不是重新挑路径）；运行中拒绝（"Esc the running turn first"）。
- **可测性**：把菜单行抽成 `project_ui::rows(&State) -> Vec<Row>`（纯数据），`menu()` 只是给它套上 `Item`。`Menu` 的内部列表是私有的，直接断言菜单项只能靠布局；抽一层纯数据后，`Close project` / `Remove from list…`（danger）/ 无项目时没有 Remove 都能直接断言。
- **`go_home_in(state, config_dir)`**：把配置目录作为参数传进来，测试用临时目录，**绝不碰真实 `$HOME/.config`**（`go_home` 仍写真实目录）。
- **静帧**：`--scene project-menu`（场景里 `open_menu(&mut Tx::default())`，锚到 `projects-chip`）。
- **守卫**：`an_open_project_offers_close_project_and_nothing_offers_it_without_one`、`closing_the_project_lands_on_the_home_page`（active/cwd/sessions 清空、list 保留、视图变 welcome）、`closing_is_refused_while_a_turn_streams`。

### 94. 关闭项目要确认；同一张卡说清"什么留下"
- **要求**：关闭项目需要提示。
- **做法**：`project_ui::ask_close(state)` 弹已有的 `confirm` 卡（`ConfirmAction::CloseProject`），菜单的 `Close project` 和 ⇧⌘P 的 `Close project` 都走它；没有项目时（菜单那行叫 `Home`）没有什么可关，直接回首页。
- **文案**：标题 `Close project?`，subject 项目名，detail 路径，note 写清**什么会留下**——"pi stops and the window returns to the home page. The project and its sessions stay in the list."（和 Remove/Delete 的 note 同一个句式：先说什么发生，再说什么不发生）。`ok = "Close project"`，`danger = false`（不是破坏性操作）。
- **回答**：`confirm()` 里 `CloseProject => pi::go_home(state)`——真正关的时候才 shutdown 子进程、清 cwd/sessions、写 `active = null`。
- **守卫**：`closing_a_project_asks_first_and_says_the_list_keeps_it`（问之前 active 仍在；标题/按钮字/note 含 "stay in the list"；卡片两个按钮都在）、`closing_the_project_lands_on_the_home_page`、`closing_is_refused_while_a_turn_streams`。

### 95. 扩展的 fire-and-forget 消息不是"忽略即可"——它们丢了用户就看不到扩展说的话
- **现状**：`apply_ui` 开头 `if !request.method.is_dialog() { return false; }`，把 `notify`/`setStatus`/`setWidget`/`setTitle`/`set_editor_text` 全部丢掉。协议解析其实早就齐了（`pi-protocol::ui::UiBody`）。
- **落地**（`docs/rpc-extension-ui.md` 的字段名：`notifyType`/`statusKey`/`statusText`/`widgetKey`/`widgetLines`/`widgetPlacement`）：
  | 方法 | 落点 |
  |---|---|
  | `notify` | info/warning → `note_said("pi", msg)`；**error → `note_fault(msg)`**（同时进 faults 记录） |
  | `setStatus` | `state.statuses: BTreeMap<key, text>`，缺 text 即清除该 key；表头右侧一条 `UI_SMALL` 灰字 chips（` · ` 连接，`truncate`，`max_w 220`） |
  | `setWidget` | `state.widgets: BTreeMap<key, Widget{lines, placement}>`；`aboveEditor` 在 composer 上方、`belowEditor` 在下方；**composer 同列宽 `dock_w`**、`CODE` 等宽字体、不换行——widget 不能把会话列撑宽 |
  | `setTitle` | `state.window_title`，表头优先于会话名 |
  | `set_editor_text` | 直接写 `state.composer`（`pasteToEditor` 在 RPC 下也走这里），同时清 `pill_values` |
- **两个布局上的坑**：
  1. **空 widget 不能挂一个 0×0 的子元素**——它会占掉 dock 的 gap，把 composer 顶上去 8pt，结果 **toast 的 clearance 判定（读上一帧 composer 位置）对不上**，出现 8pt 重叠（测试立刻抓到）。改成 `.children(Option<El>)`，没有内容就不加子节点。
  2. `fire_and_forget_requests_do_not_block` 这条老测试断言 `!apply(...)`，现在这些消息**会改变状态**，语义要改成"不阻塞（不开 dialog、不欠 `cancelled` 回复），但要显示"。
- **守卫**：`an_extension_notification_becomes_a_notice`、`status_and_widget_entries_set_and_clear_by_key`、`a_title_and_an_editor_text_land_where_the_user_can_see_them`、`extension_status_widgets_and_title_have_places_to_land`（上面/下面的 widget 分别在 composer 的上下、文案都在）、`fire_and_forget_requests_show_without_blocking`。
- **实测**：`test/fixtures/dock-demo.ts` 加了 `/ui-status`、`/ui-widget`、`/ui-widget-below`、`/ui-notify`、`/ui-title`、`/ui-clear`，对真 pi 跑出 `setWidget`/`setStatus` 请求，字段与解析一致。
- **仍未做**：`entry_appended`（扩展自定义条目，`Transcript` 里没有它的行类型）、`execution.failed` 横幅。

### 96. 设置中心：照参考的两栏（rail + 卡片行），只放真有的设置
- **结构**（参考 `features/settings/src/shell.rs` + `rows.rs`）：左 240pt rail（`← Back` + 页面行：图标 + 标签，选中行 `p.hover` + `UI_MED`），右侧页面列 `max_w 728`、`padding 28`；每个 section = 标题 + `layer-1` 卡片（`radius 8 · px 20 · ring_in(border_muted)`），行与行之间 `rule(0.5, p.border)`；行 = 左列（标题 `UI_MED` + 描述 `UI` muted `wrap`）+ 右侧 `row().justify_end()` 的控件。可选行 56pt，`py 12`，`gap 16`。
- **控件**：开关用 `rune_kit::Switch::new(on).web().on_toggle(...)`；多选用 `chip`（选中 `p.hover` + `border`）；动作复用 `widgets::button(.., Ghost)`。
- **只放真有的设置**：项目列表（Open/Close project）、会话排序（key + 方向）、隐藏会话（计数 + Restore all）、启动项（Open the last project）、外观（主题）、快捷键（只读表）。**没有接线的旋钮不放进设置页**——那比空页更糟。
- **两个布局坑**：
  1. 页面列若写 `grow().max_w(728)`，会在 `scroller.hidden(viewport, content)` 里被压到内容宽度（截图里卡片只有 314pt，描述挤成一条竖排）。改成 `w_full().max_w(728)` + 外层 `col().w_full().items_center()`。
  2. 行里的控件要**单独包一层** `row().key("control").justify_end()`（参考如此），否则它和左侧文字列抢宽度，出现文字压在按钮上。
- **主题**：`Prefs { theme: System|Dark|Light }` → `dark = theme.dark(cx.system_dark())`，palette 随之变；存 `settings.json`（原子写）。`open_last_project=false` 时 `setup` 忽略"上次项目"，直接开首页。
- **入口**：侧栏底部 `⚙ Settings` 行；`Esc` 先关设置（若有 `confirm` 卡则让卡片先答）。
- **静帧**：`--scene settings / settings-appearance / settings-shortcuts`。
- **守卫**：`preferences_round_trip_through_the_file`、`a_theme_says_whether_the_palette_is_dark`、`the_settings_screen_replaces_the_shell_and_has_its_three_pages`、`each_settings_page_shows_its_own_controls`、`escape_leaves_the_settings_screen`、`the_sidebar_foot_opens_the_settings_screen`。

### 97. 设置是"面板级"页面：泳道要留着；主题那一行别被后续重写吃掉
- **用户反馈**：① 设置缺少泳道；② light 无效。
- **泳道**：参考的 Settings 是**面板内**页面（`settings_region` 进的是 panel，不是整窗；`shell/view/mod.rs:522`）。原来我把设置铺满整窗，会话列表就消失了。改成：shell 照旧，只有 `panel_body` 换成 `settings::view(..)`；`sidebar`（泳道）与底部 `⚙ Settings` 保留。
- **页面导航**：rail 需要 1180pt 以上的余量，会话列只有 ~636pt。参考在 800pt 以下就把 rail 换成"Back + 页面菜单"（`shell.rs`），我照这个：`← Back` + 右侧 `⚙ General ⌄` 菜单（`opencode_ui::popup`，勾选当前页）。
- **light 无效的真相**：`view()` 里那行 `let dark = state.prefs.theme.dark(cx.system_dark())` **在某次整段替换里被写回了 `cx.system_dark()`**——功能写了、没接上（palette 单元测试全绿也发现不了）。验证方式固化下来：
  ```sh
  XDG_CONFIG_HOME=/tmp/cfg-light ./target/debug/pi-client --snap x.png --scene demo   # settings.json 里 theme: light
  ```
  顺带把 `setup` 的 prefs 加载打了临时日志确认链路（`pi-client: prefs Prefs { theme: Light, .. }`）。
- **照搬了参考里"真能落地"的那部分页面**：General（会话排序/方向/隐藏会话/启动项）、Appearance（主题）、**Projects**（列表 + Open/Reveal + 添加 + 关闭）、**Notifications**（Show notices 开关 + 时长 3/5/8/12s，接到 `Prefs.notice_seconds`）、Shortcuts（只读）、About（客户端版本、配置目录、sessions 目录 + Reveal）。参考里依赖其宿主的东西（终端放置、托盘、renderer、字体槽、worktree）**没有假装有**。
- **通知开关的语义**：`notices=false` 时 **不弹卡但仍记录 faults** —— 记录是客户端的记忆，卡片是它的声音。
- **守卫**：`preferences_round_trip_through_the_file`（含 notices/notice_seconds）、`notices_can_be_turned_off_and_their_duration_follows_the_preference`、`the_settings_screen_replaces_the_shell_and_has_its_three_pages`（已改为断言**泳道仍在**、`composer-dock` 不在、页面菜单在）、`each_settings_page_shows_its_own_controls`（补 Projects/Notifications/About）。

### 98. 多语言用"英文原文作键"，未翻译就回落，绝不把键名发给用户
- **参考的做法**：`opencode-i18n` + keyed catalogs（`t!("settings.general.row.theme.title")`）。pi 客户端自己的字符串不多，于是用**英文原文当键**：`t("Settings")` → `设置`，查不到就返回英文原文。好处是**覆盖可以一页一页长**，永远不会把 `settings.general.row.theme.title` 这种键泄漏给用户。
- **落地**：`i18n.rs`：`Language::{English, SimplifiedChinese}`、线程局部的 `ACTIVE`（`view()` 每帧 `i18n::apply(&state.prefs)` 设置一次，避免把语言参数穿过每个 view 函数）、`t()`/`tf()`、`CATALOG: &[(&str,&str)]`。
- **pi 自己的话不翻译**：命令描述、模型名、工具输出都是 agent 的；客户端转述就是在造假。
- **偏好**：`Prefs.language`（存 `settings.json`），General 页 `Interface → Language` 一行两个 chip（English / 简体中文）。
- **验收**：静帧不能靠场景设 prefs——`setup` 会用配置覆盖场景（老坑）。用配置文件注入：
  ```sh
  XDG_CONFIG_HOME=/tmp/cfg-zh ./target/debug/pi-client --snap x.png --scene settings   # language: zh-CN, theme: light
  ```
- **守卫**：`every_catalog_entry_is_reachable_and_chinese_is_not_english`（英文=原文、中文生效、未翻译回落）、`a_language_round_trips_by_id`。

### 99. 扩展页：只报 pi 已经告诉过我们的事
- **数据来源**：技能与扩展来自 `get_commands`（`source` 是 `skill` / `extension`，扩展还带 `sourceInfo.path`）；**MCP 服务没有任何 pi 列表**——它只在某个工具真的跑过之后才可见，所以从 transcript 的 `mcp__<server>__<tool>` 调用里读出来，页面上写明"某个服务的工具跑过一次后才会出现在这里"。
- **没做开关**：参考的开关写的是它自己的 `opencode.json`；pi 的 MCP/扩展启停要改 pi 的 settings 或装包，属于下一步（写入必须可验证，不能假装能切）。
- **静帧**：`--scene settings-extensions`（场景里造一条 skill 命令与一条带 `sourceInfo.path` 的扩展命令）。
- 守卫：`each_settings_page_shows_its_own_controls` 里的 Projects/Notifications/About 断言；扩展页暂靠静帧（数据来自 state，逻辑是纯读）。

### 100. 终端位置先做成"可持久化的偏好"，面板另算
- **要求**：终端 + 终端位置（侧边/底部），参考 opencode-rune。
- **本轮做了**：`Prefs.terminal: TerminalPlacement{Side,Bottom}` + General 页 `Interface → Terminal placement` 两个 chip，落盘。
- **没做（明确）**：真正的终端面板。参考是用 `crates/terminal`（VT 解析 + PTY）嵌在面板里，那是独立的一块（PTY 子进程、按键转发、resize、渲染行）；半成品不如没有，所以先只把位置记下来。
- 同样的诚实边界：参考 Appearance 里的**界面/代码/终端字体**与**缩放**、**减弱动态效果**需要 Rune 的字体注册与缩放 API——本仓库能用的 Rune 版本没有公开的 setter，写上去就是假开关，故未做。

### 101. 多语言的遗漏几乎都在"拼给 chip 的字符串"和"popup 的标签"上
- **现象**：设置页已经很中文了，但排序 chip 还是 `Updated / Created / Name`，方向 chip 是 `Ascending / Descending`，页面菜单还是 `General / Appearance / …`。
- **根因**：`t()` 只在**明确写出**的地方生效。这两类地方传的是"构造出来的字符串"：
  1. `chip(p, key, label, …)` / `action(p, key, label, …)` 的 label 来自 `SortKey::label()` 之类的 `&'static str`，没包 `t()`；
  2. popup 的 `Item::new(id, label)`——**id 必须保持英文**（它是 pick 的回值），只有 label 该翻译。于是要找 `T(item.label())`。
- **做法**：id 用 `page.label()`（英文，稳定），label 用 `crate::i18n::t(page.label())`；`pick` 回值时同时接受英文 id 与翻译后的 label（两者都可能是回值，取决于菜单实现）。
- **验收靠截图**：`XDG_CONFIG_HOME=/tmp/cfg-zh … --scene settings` 一眼就能看出哪里还是英文——**每加一个页面/一行都要照这张图再看一遍**。
- **守卫**：`every_catalog_entry_is_reachable_and_chinese_is_not_english`；视觉验收用上面的命令。

### 102. 背景：主题色 / 纯色 / 动态；颜色用参考的 ColorPicker，动态只在需要时跑帧
- **偏好**：`Prefs.background: Theme | Solid | Animated` + `Prefs.background_hex`（`#rrggbb`，读的时候**校验**，非法就回落默认，绝不让坏值进渲染）。
- **渲染**：根节点用 `.gradient(top, bottom)`：
  - `Theme` → 调色板的 `bg_deep` 两次（等于纯色）；
  - `Solid` → 自选色两次；
  - `Animated` → 上面固定为基色，下面在 8s 正弦上向白色提 `0..10%`——**慢到读作"光"，而不是动画**。
- **帧从哪来**：`pi::poll` 里只有 `Animated` 时 `tx.wake_at(seconds + 1/20)`；其它两种一帧都不多跑（省电，也避免"静止却持续重绘"）。
- **取色**：`rune_kit::ColorPicker`（参考的控件）内联在行里，240×150，带 6 个常用底色 swatch；`on_change` 直接写 `prefs.background_hex` 并落盘。`Hsv::from_hex` 失败时用 `unwrap_or_default()`，不用 `expect`（clippy `expect_used = warn`）。
- **色值 API 坑**：`rune::Color` 没有 `rgb8/rgba`，是 `srgb_u8/srgba_u8`；提亮要自己算并用 `srgba_u8` 组装。
- **守卫**：`the_ground_is_the_theme_or_the_chosen_colour_or_that_colour_breathing`（Solid 两停相同、Animated 只有下停随 clock 变）、`a_background_colour_is_read_from_hex_and_rejected_when_it_is_not_one`、`the_appearance_page_picks_a_background_and_shows_the_colour_only_when_it_matters`（Theme 时不出现取色器）。

### 103. 面板透明度与毛玻璃：Rune 自己的 backdrop blur，别指望合成器
- **做法**：`Prefs.panel_alpha`（0.35–1，0.35 是文字还能读的下限）与 `Prefs.panel_blur`（0–40pt）。`settings::panel_look(prefs, surface) -> (fill, blur)` 是纯函数：返回 `surface.alpha(a)`，且 `blur <= 0.5` 时返回 **0**——**没有可见变化的模糊会白付一次全屏拷贝**。
- **渲染**：`panel-frame` 与 `sidebar` 用 `panel_look` 的返回值，`blur > 0` 时 `.backdrop_blur(blur)`（`rune::El::backdrop_blur`：模糊**应用自己**已经画在它背后的内容，各平台一致，系统的"减弱透明度"打开时会自动跳过）。
- **控件**：`rune_kit::Slider::new(key, value).range(..).step(..).width(220).value_text(..).on_change(..)`，右侧 `value_text` 直接显示百分比/数值。
- **注意**：滑块的**数值文字不是普通 glyph**（`texts()` 断言读不到），测试应断言 slider 元素本身（宽度、纵向顺序），别断言 "100%"。
- **守卫**：`the_panels_take_an_alpha_and_a_blur_and_ignore_a_blur_that_cannot_show`（默认 alpha=1/blur=0；极端值被钳到 0.35 / 40）、`the_appearance_page_adjusts_panel_opacity_and_glass`（两个 slider 存在且纵向排列）。

### 104.（已更正）背景图 / 动图 / 视频：Rune 的公开 API 够用，是我上一轮读漏了
- **更正**：`rune::image::ImageCache` 有公开的 `file(path, size_pt, scale) -> Image`（`file_scaled`、`load(bytes)`、`svg` 等同族），解码在后台线程，`Image::pixels()` 直接给元素用，**动图（GIF/WebP）由 Rune 自己推进**（`is_animated()` / `frame_count()`）。视频是 `rune::Player::file(path)` + `El::video(&player, SurfaceFit)`，而 `media`/`gif`/`webp` 都在 **rune 的默认 features 里**（本仓库用 `default-features = true`，不需要额外开）。
- 我上一轮说"没有从路径加载的入口、视频要开 feature"是**错的**：读的是 `rune-image` 内部的 cache 模块，没看到 `ImageCache::file` 这个公开面。教训：**判断"API 不存在"之前，先 grep 调用方**（opencode-rune 的 `session-view/src/images/*` 里就有 `.pixels_fit(image.pixels(), ..)`）。
- **落地**（`background.rs`）：`kind_of(path)` 按扩展名分 Image/Video/Unknown；`load(state, path)` → 图片走 `state.view.media.image_cache().file(path, 1600, 1.0)`，视频走 `Player::file` + `set_looping/set_muted/set_waker(pi_waker)` + `play()`；`element()` 画成全窗 `absolute(0,0)` 层，压在 shell 之下、面板 alpha/blur 之上。
- **偏好**：`Prefs.background_media: Option<String>`，启动时若文件还在就加载，不在了就把偏好清掉（不静默留一个坏路径）。
- **守卫**：`a_file_is_classified_by_its_extension`、`a_background_image_loads_and_is_drawn_under_the_shell`（写入一张 1×1 PNG → `load` → `presented("background-media")` 与 `window` 等宽；不可用的扩展名不改动现有背景）。

### 105. 半透明面板里不能再画不透明的主题表面——否则玻璃上全是"补丁"
- **现象**：面板透明度调低后，会话行仍然是**不透明的深色块**（截图里一行行把玻璃挖出了洞），选中行同样。
- **根因**：行填充用的是 `p.bg_base`（不透明主题表面）；面板本身透明了，行却各自盖了一层实色。
- **修法**：
  - 行平时 **`Color::TRANSPARENT`**（面板已经给了表面），选中/悬停用 `settings::surface(prefs, p.row_active/p.hover)` = 同色但乘面板 alpha；
  - 设置页的 `settings-list` 卡片同理：`view()` 把 alpha 放进线程局部 `CARD_ALPHA`，`list()` 用它给 `p.layer1` 加 alpha——**否则每个 builder 都要多传一个 `Prefs`**。
- **规则**：**面板内部的"表面"要跟着面板的透明度走**；只有真正浮在面板之上的东西（对话框、通知、菜单）才保持不透明。
- **守卫**：静帧 `--scene demo`（行不再是实块）、`--scene settings`（卡片透出底色）；`the_ground_is_the_theme_or…` 覆盖 ground，`the_panels_take_an_alpha…` 覆盖表面。

### 106. 背景从三态变四态，并且可自由配置
- `Background::{Theme, Solid, Gradient, Animated}`：
  - `Solid` 一种颜色；
  - `Gradient` 两种颜色（上/下两停，`El::gradient(top, bottom)` —— Rune 的这条 API 是竖直双停，所以"角度"没有做，也不假装有）；
  - `Animated` 同样的两停，**两停反相呼吸**（不是单向上浮），周期 `background_seconds`（3–30s，滑块可调）。
- **新偏好**：`background_to_hex`、`background_seconds`；两个颜色分别用两个 `ColorPicker`（`background-picker` / `background-to-picker`），键名区分以便测试与定位。
- **钳位**：读偏好时 `background_seconds` 被夹到 3–30；`ground()` 里再夹一次（防御来自旧文件的值）。
- **守卫**：`the_ground_is_the_theme_or_the_chosen_colour_or_that_colour_breathing`（Gradient 两停不同且不随时间动；Animated 两停都动且反相）。

### 107. 会话面板里那块黑：被复用的时间线自己又铺了一层 `bg_base`
- **现象**：面板调透明后，**会话列**中间仍是一块黑色矩形，而它下面的输入框区域是透的——同一列两种表面。
- **根因**（`session-view/src/jump.rs:616`）：`timeline-fade-{id}` 用 `fill(p.bg_base)` 铺满整个时间线舞台。我们的面板已经铺了一层半透明表面，时间线又铺了**第二层不透明**的，于是这一块比相邻区域更实。
- **修法**：给 `session_view` 一个**专用调色板**（`Pal` 是 `Copy`，可以克隆后改字段）：
  ```rust
  pub fn session_palette(p, prefs) -> Pal {
      let mut out = *p;
      out.bg_base = Color::TRANSPARENT;   // 舞台不再铺第二层
      out.bg_deep = Color::TRANSPARENT;
      out.layer1 = cover(p.layer1);       // 卡片跟着面板 alpha
      out.layer2 = cover(p.layer2);
      out
  }
  ```
  面板自己那一层成为整列**唯一**的表面（时间线 + 输入框区域），于是"下面那块"与上面统一。
- **同时**：会话列的表面现在可单独配置——`Prefs.session_surface: Theme | Solid` + `session_hex`（Appearance → 会话面板，`Theme colour` / `Solid colour` + 取色器），与窗口底色独立。
- **规则**：**被复用的组件若自带背景填充，要么给它一个透明的调色板，要么让它成为唯一的表面**；两层半透明叠加会变成"更深的黑"，两层不透明叠加则露馅。
- **守卫**：`the_session_column_has_its_own_surface_and_one_fill`（主题/纯色、`bg_base == TRANSPARENT`、`layer1.a == panel_alpha`）、`the_appearance_page_sets_the_session_column_s_surface`（主题时无取色器，纯色时出现）。

### 108. 把"舞台"清成 `Color::TRANSPARENT`，结果得到一条黑条
- **现象**：会话面板统一后，输入框上方仍有一条**纯黑横条**。
- **根因**：`jump.rs` 的 `timeline-bottom-fade` 用 `p.bg_base` 造渐变：
  `bg.alpha(0.84) / alpha(0.50) / alpha(0.16)`。我把调色板的 `bg_base` 设成了 `Color::TRANSPARENT`——那是**黑色且 alpha 0**，`.alpha(0.84)` 得到的是**黑色的 84%**，于是渐变下半段成了一条黑带。
- **三次尝试，才对**（同一个 `bg_base` 要同时满足两个用途：舞台铺满整列、底部渐变按 `bg.alpha(x)` 派生停点）：
  1. `Color::TRANSPARENT`（黑 + alpha 0）→ 渐变下半段是**纯黑**；
  2. `surface.alpha(0.0)`（正确色相 + alpha 0）→ 渐变仍然是**把这一列压暗**，因为表面色本身比"表面叠在背景上"的结果更暗；
  3. **`composite.alpha(0.0)`**，其中 `composite = 表面(alpha) over 窗口底色` —— 渐变淡入的是"这一列本来长什么样"，于是**两个用途都看不见**。
  ```rust
  let composite = color_over(session_base(prefs, p.bg_base).alpha(alpha), ground);
  out.bg_base = composite.alpha(0.0);   // 舞台不可见；渐变淡到"已经是这个颜色"
  ```
  `color_over(src, dst) = dst.mix(src, src.a)`——`Color::mix` 是线性光插值，正好就是直通 alpha 的 `over`。
- **通用规则**：**"透明"不等于"什么都没有"**，而且**一个颜色若被别人拿去派生亮度/alpha，它要代表"最终可见的结果"，不是"参与混合的原料"**。判断标准：把该颜色的 alpha 设成任意 x，画面都不该出现一块与周围不同的色块。
- **守卫**：`the_session_column_has_its_own_surface_and_one_fill`：`bg_base.a == 0`、`bg_base.rgb == 复合色`（且**不等于**裸背景色），`layer1.a` 介于 0.5 与 1 之间。静帧再用像素采样确认过：同一条竖线上没有跳变。

### 109. 那条线是 `timeline-bottom-fade`，在玻璃面板上**永远**淡不进去
- **查明**：`--tree` 里输入框上方只有两个元素——`jump-lane`（透明）与 `timeline-bottom-fade`（y=584, h=20, w=616）。那条线就是它。
- **为什么修不掉**：它的停点是 `bg.alpha(0.84) … bg.alpha(0.0)`，`bg` 是调色板的 `bg_base`。它要淡入的是"这一列的表面色"。**玻璃面板没有单一的表面色**——背后是渐变/动图/视频，还被 blur 过，逐像素逐帧都在变，任何快照色都会在某个 y 上显形（上一轮用 `ground_bottom` 合成只压低了差异，没有消除）。
- **真正的修法**：**把它关掉**。它的高度是个 knob：`session_view::knobs::COMPOSER_FADE`（默认 20）。但 `Knobs::get` 在 **`panel` feature 关闭时永远返回默认值**——所以先给 `rune-knobs` 打开 `features = ["panel"]`，再在偏好变化/启动时设置：
  ```rust
  let reach = if prefs.panel_alpha >= 0.999 { 20.0 } else { 0.0 };
  state.knobs.set(&session_view::knobs::COMPOSER_FADE, reach);
  ```
  面板不透明时保留这条淡出（那时它正是用来遮住时间线被输入框切断的边）；玻璃时关掉。
- **验证方式**：`--tree` 里 `timeline-bottom-fade` 在玻璃配置下**计数为 0**，不透明配置下**计数为 2**（同一元素被树里两处引用）。
- **守卫**：`the_composer_fade_is_off_while_the_panels_are_glass`（alpha 1 → 20；alpha 0.6 → 0）。
- **教训**：**"调色板改颜色"只能修"颜色错了"，修不了"这个元素在玻璃上根本不该存在"**。判断标准：如果这个元素的作用是"与某个不透明表面融为一体"，而我们的表面是半透明的，那就该让它的几何或开关归零，而不是继续调颜色。

### 110. 渐变方向与"预设光效"：先看 Rune 有什么原语，再决定敢承诺到哪
- **方向**：`El::linear_gradient(angle, stops)` 是 CSS 约定（`0` = 上到下? 见下），`El::gradient(top, bottom)` 只是它的特例。偏好存**角度**（0–360，滑块步长 5），渲染用 `linear_gradient(angle.to_radians(), …)`。**坑**：`gradient()` 文档写的是 `PI` 为 top-to-bottom，而 `linear_gradient` 的 `0.0` 是 bottom-to-top、`PI/2` 左到右——两者基准不同，换算时不要凭直觉。
- **预设光效**（`Background::{Pulse, Aurora, Spotlight, Starfield}`）都只用普通元素实现，不写 shader：
  - **Aurora**：3 个大圆角块，`radial_gradient` + `blur(70)`，位置各自 `sin/cos` 漂移；**每个块必须有独立相位**（`+ n * 2.1`），否则 `t=0` 时三块完全重叠成一块。
  - **Spotlight**：2 个更大的径向光斑，周期更长（18/24s）。
  - **Starfield**：36 远星 + 16 近星，`x = ((t·v/w) + phase).fract()·w`，分两层不同速度/大小/透明度。
  - **Pulse**：不额外画层，只让两停渐变的亮度随 `background_seconds` 起伏。
- **代价与边界**：这些是"近似"，不是 shader 级效果。**没做的四个**——粒子连线（星座）、飘落粒子（雪/雨/尘）、波浪、流体噪声、赛博网格——需要 `El::shape`/自定义 WGSL 与上千个图元，属于另一轮；不假装已有。
- **帧**：只有会动的模式才 `tx.wake_at`（20 fps），固定模式一帧不多跑（`animates(mode)`）。
- **守卫**：`each_effect_preset_paints_its_own_layers_and_only_those_move`（Aurora 3、Spotlight 2、Starfield 52、其余 0；`animates` 只对四种动效为真）。

### 111. 输入框是"贴在玻璃上的贴纸"：它也得用同一份调色板
- **现象**：面板透明、时间线统一后，输入框卡片仍是一块**不透明深色**，像贴上去的。
- **根因**：`session_view::composer::composer(state, p)` 用的是**原始调色板**，它的字段/工具栏底色取自 `layer1/layer2/bg_base`——不透明。时间线我换成了 `session_palette`，输入框却忘了换。
- **修法**：把**同一份** `session_palette` 也交给 composer（`request_dock` 同样）：
  ```rust
  session_view::composer::request_dock(state, &session_pal)
      .unwrap_or_else(|| session_view::composer::composer(state, &session_pal))
  ```
- **规则**：**一个面板里所有被复用的子视图要用同一份（半透明）调色板**。只改自己画的元素、漏掉借用组件的入口，就会剩下这种"贴纸"。
- **验收**：静帧里输入框应透出背后的蓝色渐变（`/tmp/sc96-composer.png`），而不是一块纯色。

### 112. 时钟驱动的界面会"冻住到鼠标移动"：`poll` 必须同时**要帧**和**报改动**
- **现象**：动效背景（Aurora/星空/呼吸）停在原地，一晃鼠标才动一下。
- **官方语义**（读源码而非猜）：
  - `runtime/frame/step.rs`：`run_frame_poll(...)` 之后 **`if changed { ran = true; why |= CommitWhy::POLL; }`** ——**只有 `poll` 返回 `true`，这一帧才会重建视图**。
  - `el/tx.rs::wake_after` 文档："`wake_after(Duration::ZERO)` from the poll asks for the next frame: a poll that steps its own animation from the frame clock keeps a shown window or overlay drawing at the display's rate this way, until it stops asking."
- **根因**：`state.clock` 是**普通字段**（不是 `Tracked`），视图读它不会建立依赖；我的 `poll` 只 `tx.wake_at(...)`（要了下一帧）却把 `changed` 留给了其它子系统（视口里没东西在动时是 `false`）。于是：帧来了、视图没重建 → 画面不动；鼠标一动，指针事件弄脏了视图 → 恰好重建一次。
- **修法**（两半都要）：
  ```rust
  let clock_driven = state.streaming || settings::animates(state.prefs.background);
  if clock_driven { tx.wake_after(std::time::Duration::ZERO); }
  let mut changed = session_view::poll(state, seconds, tx);
  changed |= clock_driven;      // ← 少了这一行就冻住
  ```
- **端到端验证**（不碰鼠标）：同一窗口间隔 2 秒截两张图比较
  ```
  magick compare -metric AE live-a.png live-b.png null:  → 8605 (0.0049)
  ```
  0 就是冻住；几千个像素在变，说明真的在动。
- **守卫**：`a_moving_background_dirts_the_view_and_asks_for_the_next_frame`（Aurora 时 `poll` 必须回 `true`；Solid 时必须回 `false`，别为了动效让静止界面也满帧跑）。

### 113. 亮背景把玻璃面板的对比度吃掉了：压暗的是**底色**，不是面板
- **现象**："有点太亮了"——动效背景是亮蓝/亮紫时，半透明的输入框与面板整片发亮，文字像浮在光上。
- **判断**：问题不在面板 alpha，而在**背后太亮**。给面板加不透明度会让整块变成实心板（就不是玻璃了）；正确的做法是在**底色和 shell 之间**加一层压暗。
- **落地**：
  - `Prefs.background_dim`（0–70%，默认 45%），渲染为基底之上的 `el().key("background-dim")` 全窗黑色 `alpha(dim)`；
  - Appearance 新增 **背景压暗** 滑块（`background-dim`）；
  - 同时把动效自身调淡：极光 `lighten` 0.35→0.15、alpha 0.85→0.5、聚光 0.45→0.28（第一版确实偏亮）。
- **输入框要跟随，不要加实度**（第一版我给它 `alpha + 0.35`，被用户否掉）：它应当和面板**完全同一套玻璃**——同一份 `session_palette`，再加同一个 `backdrop_blur(panel_blur)`（在 `composer()` 返回的元素上补上模糊）。"控件要更实"是对的通用直觉，但在这里破坏了"整列一块玻璃"的一致性；解决亮度要靠 #113 的**背景压暗**，而不是让某一块变实。
- **守卫**：`the_background_can_be_dimmed_under_the_shell`（0 时不生成该层；0.45 时铺满窗口）。

### 114. i18n 又漏了：这次是"字面量直接传给行/按钮"
- **现象**：设置页里 `项目` / `按键` / `关于` 三页仍有英文：`Open` `Reveal` `Open project…` `Close project` `Settings and lists` `Interrupt` `Command palette` `Close overlay`……
- **根因**：`t()` 只作用于写了 `t()` 的地方，而这三页是按"能跑就行"的写法演进出来的：`action(p, key, "Reveal", …)`、`setting(p, key, "Open", …)`、快捷键表整行 `(title, keys, desc)` 直接落字符串。
- **修法**：**所有用户可见的字面量都过 `t()`，包括按钮 label、行标题、行描述、行尾状态字**；`Item::new(id, label)` 的 `id` 保持英文，只译 label。
- **用测试兜底**（比肉眼靠谱）：把每一页在中文下渲染出来，断言**没有任何一行恰好等于已知英文标签**（项目名/路径含英文字母属正常，所以按"整行相等"判断，不做子串匹配）。
  ```rust
  for page in Page::ALL { state.prefs.language = SimplifiedChinese; … assert!(!shown.lines().any(|l| l.trim() == word)) }
  ```
  新加一行忘了翻译，这条会立刻指出是哪一页哪个词。
- **守卫**：`no_settings_page_leaves_an_english_label_behind_in_chinese`。

### 115. 输入框成了"一块亮紫色的板"：层色不该把底色烤进去
- **现象**：动效背景是蓝紫时，输入框是一块**高饱和的蓝紫板**，与四周安静的玻璃明显不同（截图 `/tmp/pi-clipboard-b1eb2dcf…png`）。
- **根因**：`session_palette` 里 `cover(colour) = color_over(session_base(colour).alpha(alpha), ground)` —— 把**底色合成进层色**了。`layer1/layer2` 因此变成了"表面+背景"的宽色相，再以 0.75 左右的不透明度盖在面板上 → 一块比周围更饱和的贴片。（`color_over` 只有 `bg_base/bg_deep` 那个"给底部淡出用"的复合色需要。）
- **修法**：**层色 = 主题表面色 × 面板 alpha**，不与底色合成：
  ```rust
  let cover = |colour| session_base(prefs, colour).alpha(alpha);   // 不 color_over
  ```
  只有 `bg_base/bg_deep` 保留复合色（且 alpha 0）。
- **通用规则**：**"给淡出用的复合色"只应出现在被用来派生透明度的那个色槽上**；其它表面色一律保持主题原色 + alpha，否则玻璃会被背后的画面"染色"。
- **守卫**：`the_session_column_has_its_own_surface_and_one_fill` 改成断言 `layer1.a == panel_alpha`、`layer1.rgb == 表面色 rgb`、且 `layer1.rgb != 复合色`（不因背景变色）。

### 116. 星空"看不见"：`backdrop_blur` 把玻璃背后的细节平均掉了，不是星点画少了
- **排查**：`--tree` 里 100 颗 `star-*` 都在正确的坐标、fill 有 alpha；但采样星点中心像素 = 背景色。
  把 `panel_blur` 设成 **0** 再截图 → 星星清晰可见。**元凶是面板的 `backdrop_blur`，不是星星。**
- **量化**：`panel_blur = 10pt` 时，连 30pt 的径向光晕都被抹平；说明这条模糊路径的等效核远大于 sigma（大概率先降采样）。**细粒度背景细节 + 毛玻璃 = 看不见**，这是物理，不是 bug。
- **做过的改动**：星点从 2pt 硬圆点改成 **16/30pt 的径向光晕**（`radial_gradient` 0→0.3→1 三停）+ 每颗独立 `sin` 闪烁 + 两层速度 8/24；暗化层改到**效果层下面**（否则星星被黑色洗掉 45%）。
- **用户侧结论**：想要星空可见，**面板毛玻璃要小（≈0–4pt）**；想要强毛玻璃，就用大色块的预设（Aurora / Spotlight）而不是星点。
- **教训**：**"我怎么调参数都看不见"时，先做一次"把可疑因素归零"的对照实验**（这里：把 blur 设 0），比继续加亮度快得多。

### 117. 星空"太假"的三个来源，以及可用的正确画法
- **假的来源**（不是艺术分歧，是可指出的三点）：
  1. **一个尺寸、一种颜色、一个速度** → 均匀撒点没有纵深；
  2. **所有星同步闪烁** → 像呼吸灯不像夜空；
  3. **没有光带** → 天幕是平的，星点像噪点。
- **这次的做法**（`settings.rs::effect_layers` → `Starfield`）：
  - **三层景深**（24 近 / 8 中 / 3 远），速度不同且带一点**斜向漂移**（`y` 随漂移微调，像天穹缓慢转动）；
  - **尺寸按幂律**：`size = lo + (hi-lo)·h³`，大星极少、小星极多（`h` 是黄金比哈希，保证漫散但可复现）；
  - **三种色温**：白 / 蓝白 / 淡琥珀（`p.text` 向 (150,190,255) 与 (255,214,160) 各混 50–55%）；
  - **每颗独立周期**（1.2–4.8s）与相位；**亮星闪得弱**（steady 0.75）、暗星闪得强（0.45），符合人眼对亮星的观感；
  - 背景加一条低对比**银河光带**（横向 `linear_gradient`，峰值 alpha 0.035）。
- **Rune 侧还有更正规的路**：`El::shape(Shape)` 可以在**一个元素里**画任意多条圆/路径（不产生 N 个布局节点），适合上千颗星；本轮为省时间沿用"每星一个元素"（121 个），因为量级还扛得住。**上百颗以上就该换 Shape**。
- **仍受 #116 约束**：`backdrop_blur` 会把玻璃背后的细小点抹掉——星空要清晰，毛玻璃就得小（0–4pt）。
- **验证**：`--scene demo` + `background: starfield` + `panel_blur: 0` 静帧（`/tmp/sc109-star.png`）能看到三档大小、三色、斜向分布与银河带。

### 118. 星空照文章实现：`orbit` 与 `zoom` 两套数学 + HSB 配色
- **来源**：掘金《动态星空粒子效果》的 Starfield.js（`https://juejin.cn/post/7580623265791885350`）。它只有两种核心效果：
  - **orbit（圆周）**：`x = sin(t·speed)·R + orbitX`，`y = cos(t·speed)·R + orbitY`，每颗星自己的 `R/speed/相位`，闪烁 `alpha = 0.5 + 0.5·sin(t·speed·2)`；
  - **zoom（穿越）**：`scale = z/maxZ`，`screen = centre + p·scale`，`size = r·(0.5 + scale²·10)`，`alpha = min(scale·1.2, 1)`，`z` 随 `zoomSpeed` 增长并回绕到 `maxZ`。
- **配色**：文章用 HSB 主题（8 个色相：0 红 / 30 橙 / 60 黄 / 120 绿 / 180 青 / 217 蓝 / 270 紫 / 330 粉）。新增 `star_hue/star_sat/star_light` 三项，`hsl_to_color()` 手写 HSL→RGB（`rune::Color` 只有整数打包构造 `srgb_u32` / `srgb_u8`，没有浮点 f32 构造）。
- **落地**：`Background::Starfield` = orbit，新增 `Background::Warp` = zoom；星子用 `Color::WHITE.mix(theme, 0.35)` 让白色带一点主题色；Warp 里出界的星直接 `continue`（不给布局）。
- **取舍**：文章在 canvas 上跑 800–1500 颗；这里是元素节点，**取 240（orbit）/ 200（zoom）**。要上千颗就该换 `El::shape` 单元素多圆。
- **设置**：Appearance 里星空/穿越显示 **色相 / 饱和度 / 亮度** 三个滑块，穿越另有 **穿越速度**（0.3–8×）。
- **验证**：`--scene demo` + `background: starfield` → `/tmp/sc110-orbit.png`（240 颗、有大小分层）；`background: warp` → `/tmp/sc110-warp.png`（中心向外透视放大）。

### 119. 安全/审批实现里的几个坑
- **裸字符串里的 `"#`**：在 Rust `r#"..."#` 中写 JSON 颜色 `"#7aa2f7"` 会提前终止原始字符串，必须用 `r##"..."##`。
- **`on_press` 回调丢 `Tx`**：Rune 的按钮同时支持 `Fn(&mut State)` 与 `Fn(&mut State, &mut Tx)`；权限弹窗的允许动作需要 `Tx`（`open.path`/剪贴板/prompt.send），写成单参数后用 `Tx::default()` 会静默丢掉副作用，必须用双参数签名。
- **`bwrap --tmpfs` 目标必须存在且是目录**：对不存在的 `~/.aws` 等路径直接 `--tmpfs` 会报 `Can't create file ...: Read-only file system`；生成参数前要用 `path.is_dir()` 判断。`--ro-bind / /` 之后再 `--bind` 工作区与 `~/.pi` 覆盖即可，但工作区要放在屏蔽凭据目录之前绑定，或接受“工作区就是家目录”时的例外。
- **`bwrap` 里只读根 + 不同 cwd**：沙箱进程继承宿主 cwd，若 cwd 不在 `--bind` 的可写路径里，写入会得到只读文件系统；绑定 `cwd` 本身而不要依赖 `/tmp`。
- **`-e` 加载的内置扩展不写 `~/.pi/agent`**：显式 `-e` 在 `-ne/--no-extensions` 下仍会加载，因此 guard 模式用 `permissions.json` 的 `mode` 字段动态开关（`off` 时直接返回），改模式无需重启 pi；不要往用户 `~/.pi/agent/extensions` 静默写文件。
- **扩展源码不要 `console.log`**：RPC 模式 stdout 是 JSONL 协议流，扩展的日志只能走 `log`/stderr 或 `ctx.ui.notify`，否则会污染协议。

### 120. 跨平台沙箱与审批的坑
- **沙箱里必须能读到 guard 扩展和权限文件**：不能把 `~/.config/pi-rune` 整个用 tmpfs/deny 遮掉（`-e .../pi-rune-guard/index.js` 与 `PI_RUNE_GUARD_CONFIG` 都在里面）；Linux 只遮 `.config/pi-rune/plugins-data`，macOS 只对 `plugins-data`/凭据目录 deny，Windows 仅对 `extensions` 目录与 `permissions.json` 授权。权限文件保持只读，避免模型工具在沙箱内改写 allow 规则绕过审批；因此沙箱内 `Always allow` 只保留会话级（写盘失败被扩展捕获）。
- **macOS Seatbelt 是 last-match-wins**：`(allow default)(deny file-write*)(allow file-write* (subpath ...))` 的顺序不能反，后面的宽 allow 会覆盖前面的 deny；敏感目录的 deny 必须在 allow 之后。`/tmp`、`/var`、`/etc` 在 macOS 上解析为 `/private/...`，写入路径和 allow 规则都要 `canonicalize`；`/dev/null`、`/dev/tty`、`/dev/fd` 要显式允许写，否则普通命令都会失败。SBPL 没有 `setenv`，环境变量由客户端注入；`sandbox-exec` 已被 Apple 标记弃用但 macOS 12+ 仍自带。
- **Windows AppContainer 的约束**：`SECURITY_CAPABILITIES`、`SID_AND_ATTRIBUTES`、能力 SID 必须存活到 `CreateProcessW` 返回；`PROC_THREAD_ATTRIBUTE_LIST` 需要机器字对齐（用 `Vec<usize>` 而不是 `Vec<u8>`）；`STARTUPINFOEXW.cb` 设为 `sizeof(STARTUPINFOEXW)`；helper 的标准输入输出先 `DuplicateHandle(..., bInheritHandle=1)` 再 `STARTF_USESTDHANDLES`，否则 RPC 管道不通。用 Job Object + `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 防止 helper 被杀后留下孤儿 pi；`TEMP/TMP/TMPDIR` 指向授予 M 权限的私有目录；网络需要 `internetClient`/`privateNetworkClientServer` 能力 SID，且 AppContainer 默认阻断 loopback（本地模型服务需额外 loopback 豁免）。
- **workspace/`icacls` 的副作用**：AppContainer 通过 `icacls /grant *SID:(OI)(CI)M /T` 授予工作区访问，退出时 `/remove:g` 清理；崩溃可能残留 ACE（同一 SID 重复授权会被合并或需清理），且大目录 `/T` 递归较慢。AppContainer 只能读显式授权的路径，用户目录里不在 PATH 系统目录中的工具可能需要额外只读授权。
- **`forbid(unsafe_code)` 与 Win32 FFI**：workspace 禁 unsafe，所以 Windows FFI 隔离在独立 crate `crates/pi-sandbox-win`（不继承 workspace lints），桌面端只调用其安全接口；helper 复用同一 `pi-client.exe` 的隐藏参数 `--pi-sandbox-helper`，避免多打一个二进制。交叉检查 `cargo check -p pi-sandbox-win --target x86_64-pc-windows-gnu` 可以不需要 mingw 链接器；完整 desktop Windows check 仍需要 mingw 或 Windows CI。
- **guard 扩展跨平台**：路径判断用 `path.relative` 而不是拼 `/`；Windows 敏感路径用 `basename` 与 `\` 正则；命令危险模式要覆盖 PowerShell（`Remove-Item -Recurse`、`iex`、`Start-Process -Verb RunAs`、`reg delete`、`format`、`icacls /grant` 等），并且所有正则加 `/i`。

### 121. 低占比 treemap 的 free tile 遮挡与 L 形块
- **现象**：上下文用量只有 ~1% 时，`usage.rs` 的 Map 里出现一个被裁成 L 形的小块。
- **原因**：我们在参考实现 `opencode-rune/plugins/context/tab_charts.js` 的 used-bucket treemap 上额外塞了一个「剩余空间」tile；同时把 `known_w = (canvas_w - free_w).max(40.0)` 强夹到 40pt，但 `free_w` 仍按真实比例计算，导致 free tile 从 41pt 开始、超出画布被裁；更根本的是已用块被压进 40pt 宽的窄条，而每个 tile 无条件套 `padding(7)` + 文本标签，小格内容撑破自身矩形，被后画的 free tile 盖住一角就成了 L 形。
- **修复**：对齐参考实现——Map 只画已用上下文 buckets（`<1.8%` 折叠成 Other，且 Other 占比 `<0.8%` 直接省略），不再把剩余空间塞进 Map（剩余空间留在顶部 rail 与图例）；外面包 3pt tray；tile 边缘取整并内缩 1pt；每个 tile `clip_rounded`，只有 `tw>=46 && th>=22` 才画标签、`tw>=56 && th>=42` 才画百分比/数值，小格只保留色块与 help tooltip。
- **验证**：`--scene usage-low`（6.9k / 1M）静帧；新增 headless 测试检查 `tm-free` 不存在、所有 `tm-tile-*` 都落在 `usage-treemap` 内且互不重叠。

### 122. 多会话后台运行时的换入换出
- **不能复用 `ProjectSnapshot` 做会话并发**：旧 `parked` 只按项目停泊，且 `pi::poll` 只为 active supervisor 排空记录，后台会话的 transcript/状态不会更新；一个 pi 进程也只能持有一个 session。
- **实现方式**：`SessionState`（会话字段，含 Supervisor）与 `WorkspaceState`（cwd/files/git/tasks/terminals）分离；后台 `SessionRuntime` 存在 `State::runtimes`，轮询时把它的 `SessionState` 换入 active `State` 同步跑 `poll_agent`/`apply` 再换回。换入期间不要让 `apply` 去改 `active_session` key：`sync_active_session_key` 只应在 active poll 之后调用，否则会把 active Draft 错迁移成后台会话文件。后台 Draft 迁移 key 后需要在轮询结束重建 `runtimes` map。
- **恢复历史会话用 `--session <path>` 启动**：新 spawn 的 pi 如果同时发送 `switch_session` 与 `get_state`/`get_messages`，state/messages 会与切换竞争，读到新进程的空会话，历史会话打开后无法正常回复且多一次往返卡顿；`spawn_child(resume)` 直接把 `--session <path>` 传给 pi 启动参数，再查询 state/messages（models/commands/levels 同时发）。
- **懒启动**：新建会话只建 `SessionKey::Draft`，不 spawn；`pi::submit` 在 `supervisor.is_none()` 时先 spawn 再发 prompt，`state` 响应回来才把 Draft 迁移到真实 session file。
- **动态状态/通知**：后台完成由 `was_streaming → !streaming` 判定并置 unread；等待输入由 `dialog` 出现判定；toast/桌面通知/音效在恢复 active 后触发。动画需要 `pi::poll` 在后台 streaming/dialog 时 `wake_after(33ms)` 并返回 changed，否则 spinner 不转。
- **注意**：后台 `apply` 也会调用 `state.sessions_dirty=true`，下一帧 `refresh_all_sessions` 会重扫所有项目；若项目/会话很多可加按项目 dirty 与 mtime 缓存。删除会话时必须同时检查 `state.runtimes`，不能只判断 active。

### 123. 会话 Todo 的持久化与实时同步
- **不要只放工具结果 details 或客户端插件 storage**：前者会随老消息被 compaction 丢弃，后者不是 per-session/分支感知且模型无法更新。
- **权威存储是 custom entry**：`pi.appendEntry("pi-rune-todos", state)` 每次变更写完整快照；`get_entries` 返回所有分支（包含 abandoned），客户端必须从 `leafId` 沿 `parentId` 回溯当前分支再取最新 custom entry，旧会话 fallback 读 `todowrite` toolResult.details。
- **压缩后模型也要知道进度**：custom entry 只进 session 文件不进 LLM context；`before_agent_start` 每次把当前 todo 表注入系统提示词，并在 `session_compact` 后补一条 checkpoint entry，客户端在 `compaction_end` 不清理 `SessionState.todos`。
- **面板编辑通道**：pi RPC 没有自定义 RPC 命令，客户端发 `/pi-rune-todo {json}`（扩展 `registerCommand` 拦截，disposition `handled`，不触发 LLM），`apply.rs` 从 `/` 菜单过滤掉该隐藏命令；懒启动草稿没有子进程时把操作压成一条 `replace` 快照，首次提交时 flush。
- **实时事件**：`entry_appended` 事件在 `apply_event` 里解析 `entry.type == custom && customType == pi-rune-todos`，后台运行时同样走 `apply` 更新对应 runtime 的 `todos`。

### 124. Release 资产命名与 Arch 二进制包
- **cargo-packager 命名分裂**：`Packager.toml` 的 `name` 只用于多应用过滤，deb/AppImage/pacman/NSIS/MSI 的实际文件名取自主二进制名 `pi-client`，而 DMG/`.app` 与自写 RPM/pacOS 脚本使用 `product-name = pi-rune`；发布前必须在 rename 步骤把 `pi-client*` 前缀统一改成 `pi-rune*`，并同步改写生成的 PKGBUILD 里的 `source=()` 文件名。
- **cargo-packager 的 pacman 不是二进制包**：它只生成 `*.tar.gz` + `PKGBUILD` 源码配方，不能直接 `pacman -U`；用 `scripts/build-pacman.sh` 生成标准 `.pkg.tar.zst`（`.PKGINFO`、`.MTREE`、`/usr/bin/pi-client`、desktop 与 icon；依赖含 `bubblewrap`），CI 的 Linux job 需要 `bsdtar`/`zstd`/`fakeroot`。用 `pacman -Qip` / `pacman -Qlp` 验证元数据和文件列表。

### 125. 内置 guard 权限弹窗的多语言
- **症状**：中文界面下，内置 `pi-rune-guard` 弹出的权限 dock 仍是英文标题、说明和四个选项。
- **原因**：guard 是运行在 pi 子进程里的 JS 扩展（`pi -e`），通过 `ctx.ui.select` 返回字符串；它读不到 Rust 端的 `i18n` 线程局部状态，而 `permissions.json` 只同步了 `mode`/`allow`。同时宿主自己的插件授权卡虽然标题与按钮已走 `t()`，但 capability/summary 仍是英文拼接串，dock 的 `Allow`/`Continue`/`Dismiss` 也缺少中文条目。
- **修复**：把客户端 `Prefs.language` 写入 `permissions.json`（`guard::sync_mode(mode, language)`），并在 spawn 时额外传 `PI_RUNE_LANG`；设置里切换语言时立即重写配置，guard 每次 `tool_call`/`user_bash` 重新读取语言。guard 内建 en / zh-CN 文案表，选项按当前语言生成并按同一语言回传值；`saveAlways` 必须保留 `language` 字段，否则用户点一次「总是允许」会把语言重置成英文。宿主侧补齐 `Allow`/`Continue`/`Dismiss` 条目，并把插件审批卡的 capability/summary 翻译成可读文案（保留 URL/HTTP 方法/路径等载荷）。
- **验证**：Rust 单测覆盖 guard 配置序列化保留 allow + language，以及插件授权卡中文/英文文案；`node --check` + Node 脚本模拟 `ctx.ui.select` 验证中文、英文两种 prompt 的标题/选项及 `Always allow` 写回保留语言。

### 126. 长会话 `get_entries` 超过 64 MiB 帧上限
- **症状**：打开一个历史很长/工具输出很大的会话，诊断里出现 `bad record: frame exceeded 67108864 bytes`，Todo 与历史加载失败；该会话 JSONL 已达 87 MB（494 条 read 工具结果贡献 69 MB，但最新 compaction 之后活跃上下文只有约 1 MB）。
- **原因**：客户端启动时为了恢复 Todo 发送 `GetEntries { since: None }`；`get_entries` 一次返回整棵树上的**全部 entries**（含每条消息的完整工具输出与废弃分支），响应是一个超过 64 MiB 的单帧 JSON，被 `pi-protocol` 的 `MAX_FRAME_BYTES` 拒绝。`session_tree` 的 refresh 也重复发了 `get_entries`。`get_messages` 只返回当前上下文，不是这次超限的来源。
- **修复**：启动与分支刷新不再请求全量 `get_entries`；`todos::from_session_file` 直接流式读取会话 JSONL，只保留所有 entry 的 `id`/`parentId`（从行首 512 字节提取，避开巨大的 message 载荷）以及 `pi-rune-todos` 自定义 entry / `todowrite` 工具结果的 details，再从最后一条 entry 沿父链回溯到活跃分支取最新 Todo。`apply` 在 `get_state` 发现 `sessionFile` 变化时重读；`reset_session` 清空上一会话 Todo。新增守卫测试覆盖废弃分支、超大工具结果行与 todowrite fallback。
- **注意**：`get_tree` 在打开会话树时仍会由 pi 返回完整树；超大会话若打开树视图仍可能触发同一帧上限，后续可改为本地流式构建树。

### 127. 权限请求弹窗参考 opencode-rune permission dock
- **旧样式的问题**：guard 通过 `ctx.ui.select` 把整个 `标题 + 工具/工作区 + 完整命令` 塞进 `title`（换行拼接），客户端按普通 select 标题画出，长命令撑高面板、选项被挤走；随后自定义卡片出现过彩色 chip、双标题、左侧 Cancel、自定义代码框和居中 modal，与默认 UI 不一致。
- **对齐参考实现**：按 `opencode-rune/crates/session-view/src/dock/permission.rs` 的 dock 结构重做 `permission_face`：composer 卡内 `px(16) pt(14)`、header 20pt 警告图标 + `13/530/20` 标题「需要权限」、正文 `pl(28)` gap 4、footer `padding(8)` 右对齐按钮。按钮顺序 `拒绝 / 总是允许 / 本次会话允许 / 允许一次`，默认焦点仍是拒绝，支持方向键/Enter/Esc；移除重复 Cancel 与自定义彩色 chip。仍使用 `dialog::docked` 的 composer 面板，不走居中 modal。
- **结构化协议**：guard 在 title 第二行写入 `pi-rune:permission:v1`，第三行放 JSON；命令/输入上限提高到 16 KiB，旧格式自动回退普通 select。
- **代码块与文件引用**：shell→`bash`、tool input pretty JSON→`json`、否则 `text`，用 `rune_kit::syntax::Highlighter` + `pal.syntax` 着色，`pal.code_bg`/`pal.border`/6pt 圆角/`CODE`、顶部语言标签 + Copy、max-h 160 滚动折行。文件权限路径使用结构一致的 `pal.code_bg` 面板 + `pal.v2.text_code_path` 前景；命令/JSON 中的绝对/相对路径和 `:line:col` 经 tokenizer 识别后只叠加 `pal.v2.text_code_path` 前景（不再铺 `bg_code_path` 实底，避免看起来像文本选中块），忽略 URL/flag。
- **验证**：`--scene permission`、`--scene permission-file` 900x720 与 560x720，session 布局测试（代码块高度、按钮不溢出、文件引用/flags）、dialog 解析与高亮单测、keys 导航测试。

### 128. 直接 `!` 命令的结果没有显示在时间线
- **现象**：权限弹窗点「允许一次」后弹窗关闭，`!` 命令实际执行成功，但会话界面完全没变化，像没有响应。
- **原因**：客户端把 `!` 命令作为 RPC `bash` 发送；pi 不会发布 `message_end`，只发 `bash_execution_update`（`id` 匹配命令 id，`delta` 是输出片段）、最终 `response(command: "bash")`（`BashResult`），并在 `get_messages` 里以 `role: "bashExecution"` 存消息。`apply` 之前既不处理 `bash` 响应/`bash_execution_update`，`history`/`apply_message_end` 也忽略 `bashExecution`，所以命令的成功/失败/输出都没有任何行。
- **修复**：发送 `Command::Bash` 拿到命令 id 后立即插入 `Message::Note` + `Part::tool("shell", Running)`（metadata 带 `opencode-kit.shellMessage: true`、`status`、`output` 等，按 opencode-kit 的 shell message 约定）；`bash_execution_update` 累加 `delta` 到 metadata.output 并 `touch_text`；`bash` 响应更新最终 output/exit/status/`failed` 并 `touch_rows`；`history` 把 `bashExecution` 转成同样的 Note。默认 Compact 时间线会把 shell 调用折叠成「Ran N command」；权限批准后立刻看到对应的 shell 行，点开即可查看命令与输出/失败状态（会话渲染保持 opencode-rune 的原始 Compact 样式，不改 `timeline_detail`）。注意 opencode-rune 的 shell console 本身命令文本是纯等宽色，不做语法高亮；Markdown 代码块与 permission 代码块才有高亮。
- **验证**：新增 apply/history 单测与 session 渲染测试（`Ran N command` 行出现），权限批准一次后会看到对应命令结果行。

### 129. 停止任务时 UI 死锁与子进程树残留
- **症状**：运行 Gradle/Java 等长期任务后点「停止任务」，权限确认框消失但整个客户端立即卡死（主线程 futex_wait，后台线程 wait4），窗口无法关闭。
- **原因**：`tasks_ui::run` 的 waiter 先 `wait_handle.lock().take()` 再调用 `Child::wait()`；Rust 的临时 `MutexGuard` 在 `if let` 块内一直存活，于是 waiter 持锁等子进程退出；同时 `stop()` 在 UI 线程尝试 `cell.lock()` 去 kill 子进程，双方互相等待形成死锁。另外只 kill `sh` 会留下 Gradle/Java 孙进程。
- **修复**：waiter 改为每 50ms 在短锁内 `try_wait()`，不持锁等待；`stop()` 取出 Child 后立即释放锁，把 kill/wait 放到后台线程；新增 `kill_tree` 收集并终止后代进程（Unix 用 `ps -eo pid=,ppid=` + `kill -TERM/-KILL`，Windows 用 `taskkill /T /F`（`kill_tree` 必须按 `#[cfg(windows)]` 拆分，否则非 Windows 的 `descendants_of` 在 Windows 编译时报 E0425）），等 `done` 在后台落定。新增停止长任务不阻塞 UI 的回归测试。
- **注意**：老的 `/usr/bin/pi-client` 0.0.4 仍带这个死锁；升级到包含修复的版本，或手动结束旧进程。任务运行中关闭窗口也应走同一停止路径，避免留下子进程。

### 130. Run 面板多任务时「正在运行」条溢出
- **症状**：同时运行多个任务时，右栏「正在运行的任务 (N)」列表项挤在一起、长 label/末行输出溢出，甚至覆盖下面的任务列表；窗口变窄时更明显。
- **原因**：`active_runs_strip` 外层只设了 `max_h(150)`，内层 `tasks-active-list` 自身没有高度约束；Rune 的 flex 子项会按自然高度撑开，`scroll` 没有 `max_h` 就不会产生视口，直接越界绘制。每行又把状态、label、末行输出、停止按钮塞进一行，窄面板下文字被按钮/边缘硬裁切。
- **修复**：行改成两行紧凑布局——左侧状态标签，中间上行 label、下行 muted 末行输出（分别 `truncate_fade` + tooltip 完整内容），右侧固定 22pt 停止/关闭按钮；行高固定 38pt。列表高度按整行数计算（最多 6 行完整显示，之后内部滚动），外层 `max_h = 24 + list_h + 2` 并 `clip_rounded(6)`，不再出现半行裁切或盖住下方任务列表。新增 5 个并发任务的 headless 几何测试与 `--scene tasks-running` 静帧。
- **验证**：`tasks-active-runs` 高度 <= 232pt、底部不越过 `tasks-scroll` 顶部、每个 `active-run-*` 行及按钮都落在 strip 内。

### 131. 测试点击设置控件会把真实用户配置写成默认英文
- **现象**：在设置里切到简体中文，过一会儿/下次打开又变回英文；设置文件看起来像被重置。
- **原因**：`tests/session.rs` 的 headless 测试点击设置控件（如通知音效）会触发 `save_prefs`，写入的是全局 `projects::config_dir()`；测试进程没有隔离配置目录，`State::default()` 的 English 默认值直接覆盖了开发机真实的 `~/.config/pi-rune/settings.json`。`settings::save` 还使用固定 `settings.json.tmp`，多实例并发保存可能互相覆盖临时文件。
- **修复**：`projects::config_dir()` 增加线程局部测试覆盖 `set_config_dir_override`；`tests/session.rs` 每个测试线程初始化独立临时配置目录；`settings::save` 改为带 panic-safe 进程号的临时文件（`settings.json.<pid>.tmp`）再原子 rename。新增测试断言测试配置目录不指向真实配置。
- **验证**：跑完整 `cargo test` 前后真实 `~/.config/pi-rune/settings.json` 的 mtime 不变；切换语言测试确认 `settings.json` 写入 `zh-CN`。

### 132. Git 中文文件名乱码、点击报 No such file，以及 Changes/Files 树形·列表切换
- **乱码/报错**：`git status --porcelain` / `diff --numstat` / commit 文件列表默认受 `core.quotepath=true` 影响，非 ASCII 路径输出成 `docs/dev/25-\344\272\272...md` 八进制转义；客户端把显示文字当真实路径打开，于是 `file_viewer` 报 `...md: No such file or directory (os error 2)`。修复：所有 git 调用加 `-c core.quotepath=false`（`git_panel::git` / `git_ops::run_git`），并加 `decode_git_path` 解码仍被 C 风格引号转义的路径，`parse_status`、`parse_numstat`、`parse_commit_files` 统一解码。
- **视图切换**：`GitPanel` 增加 `changes_tree` + `changes_collapsed`（Changes 按冲突/已暂存/未暂存分组后构建可折叠目录树）与 `files_list`（Files 树/平铺路径切换）；branch 栏右侧提供图标按钮（`git-changes-view-mode` / `git-files-view-mode`，带 Tree/List view tooltip），默认保持原来的 Changes 列表 / Files 树。
- **验证**：单测覆盖 git 八进制中文路径解码、numstat、目录树折叠；UI 测试覆盖 Changes 树/列表切换、中文路径显示、Files 树/平铺切换。

### 133. Run 面板「正在运行」条支持折叠与样式整理
- 多任务运行时任务条占用右栏过多空间，且行内贴边、停止按钮缺少 hover 反馈；在 `TasksState` 增加 `runs_collapsed`，标题行改成可点击的 `tasks-active-toggle`（▾/▸ + 计数 + tooltip 折叠/展开），折叠后只保留表头；展开时列表高度仍按整行数（最多 6 行）计算并在内部滚动。
- 行样式统一：hover 行底色、任务名 `UI_MED`、状态右侧固定 22pt 停止/关闭按钮并加 danger/hover 反馈。表头折叠按钮改为带边框/底色的 chevron + 「收起/展开」文字；展开时增加操作条：`全部停止`、`全部重启`（均经 Confirm 卡片确认，重启会终止旧进程树、移除旧运行项并重新启动对应任务定义）以及「清空」已完成项；每个运行中的任务行右侧也有单独的 `↻` 重启任务按钮（`restart(state, run_id)`：杀旧进程树、移除旧运行项、按定义重新启动）。新增 bulk stop/restart 测试、几何/折叠测试与 `--scene tasks-running` 静帧检查。

### 134. 客户端关闭时自动结束运行中的任务
- `pi::shutdown`（窗口关闭回调）只停了 pi supervisor，没有处理 Run 面板启动的任务子进程，关闭窗口会留下 Gradle/Java/Node 孤儿进程。
- 新增 `tasks_ui::shutdown(state)`：取出所有未结束任务的 Child，并行线程执行 `kill_tree(pid)` + `kill` + `wait` 后 join，同时标记 done/ok；`pi::shutdown` 在退出 pi 前调用它，确保客户端关闭即终止全部任务进程树。新增关闭时结束 sleep 任务的回归测试。

### 135. 未跟踪目录 `demo/` 打开报 `Is a directory`
- **症状**：Changes 里未添加的目录（git status 输出 `?? demo/`）点开后在诊断里出现 `demo/: Is a directory (os error 21)`；点 diff 弹窗里的「Open file」也会触发。
- **原因**：`open_diff` / `open_source` 把 Git 的目录条目当普通文件交给 `file_viewer::open`，`fs::read` 对目录返回 EISDIR。目录本身不应加入 git，也不需要生成 diff。
- **修复**：`open_diff` / `open_source` 先判断路径是否以 `/` 结尾或 `cwd.join(path).is_dir()`；若是目录则切到 Files 标签、清空过滤并展开该目录的各级父目录（`reveal_directory`），不再尝试读文件/记录 fault。新增目录打开回归测试。

### 136. Markdown 图片不显示（只显示裂图标或 alt 文本）
- **症状**：文件查看器预览含图片的 Markdown（如 README 的 `![...](docs/screenshots/main.png)`）只显示浏览器裂图图标和 alt 文本，图片永远不解码。
- **原因**：Rune 的 `ImageCache` 只持有 `Weak` 引用；`Markdown::images` 回调每次渲染调用 `cache.file(...)` 返回临时 `Image`，图片未解码完成时 Markdown 立即丢弃该句柄，解码任务被取消，下一帧又重新发起，永远停留在 `is_ready() == false`。另外远程 `http(s)://`/`data:` URL 没有加载器，必须跳过；相对路径需相对 Markdown 文件所在目录解析并处理 `%20`、`#anchor`、`?query`。
- **修复**：`file_viewer::markdown_image_path` 解析本地相对图片并跳过远程来源；`State.markdown_images`（`Arc<Mutex<HashMap<PathBuf, Image>>>`，上限 64 条）持有强 `Image` 句柄直到解码完成；`file_viewer::body` 的 Markdown 预览改用 `markdown_body` 接入 `.images(...)`。另外 `setup()` 之前从未调用 `state.setup_view(waker)`，导致 `MediaStore::image_cache` 用空 waker 创建、图片解码完成也不触发重绘——现已在 setup 最开始连接 `state.setup_view(waker.clone())`（先于 background 加载和任何 `image_cache()` 请求），解码完成后由 waker 重绘预览。
- **验证**：`file_viewer::tests` 覆盖路径解析/跳过远程与“丢弃回调返回值后图片仍被 State 持有并成功解码”；`--scene file-view` 多帧渲染（`--frames 10 --realtime`）可看到截图加载完成；新增 `file_view` 场景用于静帧检查（注意单帧 `--snap` 在异步解码完成前仍显示占位）。

### 137. 文件弹窗边框丢失左/下/右三边
- **症状**：文件查看器 modal 只看到顶部和标题栏两侧的细边框，正文区域左侧、右侧、底部边框消失。
- **原因**：`file-view-card` 先 `.border(1.0, p.border)` 再 `.clip_rounded(12.0)`，而 Rune 的 border 默认不占布局空间；Markdown/code body 是不透明的全尺寸子元素，绘制在父级 border 之上，把左/右/下三条边盖住，只有透明的标题栏区域露出边框。
- **修复**：给 `file-view-card` 与同样结构的 `task-log-modal-card` 加 `.border_layout()`，让边框占据布局宽度、子元素内缩 1px，不再覆盖边框。新增 `file_view_modal_keeps_its_border_visible_around_the_body` 几何测试断言 body 四边均在 card 内缩 ≥1pt。

### 138. Changes 树形视图里 `demo/` 等未跟踪目录只剩一个 `?`
- **症状**：在 Changes 切到树形展示后，git status 输出的未跟踪目录 `?? demo/` 不显示名字，列表底部只剩一行空白的 `?` 行；文件列表/点开逻辑都找不到 `demo`。
- **原因**：`build_change_rows` 用 `change.path.rsplit('/').next()` 取叶子名，路径以 `/` 结尾时得到空字符串；同时 `"demo/"` 被当作文件叶子插进了根节点，名称自然为空。
- **修复**：目录条目取 `trim_end_matches('/')` 后的叶子名，并在显示名中保留末尾的 `/`（如 `demo/`）；父级目录仍正常分组（如 `packages/demo/` 显示为 `packages` 下的 `demo/`）。点击这类行仍走 `open_diff` → `reveal_directory` 切到 Files 树。新增树行单测与 session UI 断言（根目录与嵌套未跟踪目录都可见，且不产生空名称行）。

### 139. 并行工具调用时第二个权限弹窗被丢弃并报错
- **症状**：诊断面板的 client faults 出现 `dismissed a second dialog: 允许调用工具 subagent_launch？...`，并带上完整的 `pi-rune:permission:v1` JSON；并行触发的第二个权限请求（如多个 subagent_launch）被自动取消，对应工具失败。
- **原因**：`apply_ui` 同时只允许一个 `state.dialog`，第二个 extension UI 请求直接 `defer_cancel` 并记一条 fault，导致 pi 侧扩展拿到 cancelled。
- **修复**：`State` 与 `SessionState`/`SessionRuntime` 增加 `pending_dialogs: VecDeque<Dialog>`；第二个及后续请求入队（上限 8，超出才取消），当前弹窗回答后 `dialog::take_answer` 自动弹出下一个并继续等待；`shutdown` 循环取消当前与队列中的全部请求，项目切换/会话重置/重启清空队列，`defer_cancel_quietly` 同时取消队列。这样并行权限会依次弹出，不再出现 `dismissed a second dialog` 报错。
- **验证**：单测覆盖第二个弹窗入队且不产生 fault、回答第一个后自动显示第二个、会话销毁时当前与队列全部取消。

### 140. Todo 右侧面板布局美化
- **问题**：面板标题「待办 0/4」与 tab 重复；进度条过细且 0% 时几乎不可见；输入框/筛选与任务行挤在一起；任务行把正文、状态、编辑、删除全部放同一行，窄面板下正文被挤成多行（中文两行、状态列宽不一）；编辑图标 `✎` 在字体回退下显示成异常符号。
- **修复**：头部改为「已完成 done/total + 清除已完成」摘要；增加更清晰的 4pt 进度条；输入行统一 32pt 高并加边框；筛选改成带计数的分段控件（全部/未完成/已完成）；任务改为 8pt 圆角卡片，正文占满整行，状态胶囊（带圆点）+ 编辑/删除图标移到第二行右侧，编辑/删除改用 opencode 图标（PENCIL_LINE/CLOSE），完成态用 CHECK 图标，进行中行带 accent 底色/边框；空状态用 CHECKLIST 图标居中提示。
- **验证**：保留全部既有 `todo-*` key 与交互单测；`--scene todo` 900x720 静帧检查中文窄面板下正文不再被状态列挤压。

### 141. pi-subagents 子代理样式/逻辑对齐 opencode-rune
- **现象**：pi-subagents 运行时，输入框上方出现一个原始灰框，内容是 `PI_SUBAGENT_ASYNC_JSON:{"kind":"pi-subagents.async-status-snapshot",...}`；没有 opencode-rune 那样的子代理胶囊和运行列表，时间线 launch 行也没有 agent/task，后台完成通知完全没显示。
- **原因**：
  - `PI_SUBAGENT_ASYNC_JSON:` 是 pi-subagents 给 RPC host 的 `subagent-async` widget 协议（`docs/observability.md` 明确 host 不应原样渲染），我们之前把它当普通 `setWidget` 文本卡片显示。
  - `subagent` 工具调用的 pi 参数是 `{workflow, args:{tasks:[...]}}` / `{agent,task,...}`，toolResult 的 `details` 带 `asyncId/runId/mode`；而 opencode-kit 的 subagent event row 读的是 input `description`/`agent` 和 metadata `sessionID`/`status`，两边完全没映射。
  - 后台完成通知是 `role:"custom"` 的消息（`subagent-notify` / `subagent-incremental-child-notify`），之前的 history/apply 忽略所有 custom 消息，opencode-kit 的 `NoticeKind::Finished` 报告行也就没有出现。
- **修复（复用 opencode-rune UI）**：
  - 新增 `subagents.rs`：解析 `PI_SUBAGENT_ASYNC_JSON:` 快照（runs/children/state/activity/model/thinking），`subagent-inspect` 只吞掉不渲染；不再把 raw widget 存进 `state.widgets`。
  - 复用 `session_view` 的 subagent event row / `TimelineHost::{subagent_run, subagents_awaited, is_session_live}`：`adapt_input` 给 pi 的 subagent 调用补 `description`/`agent`，`result_metadata` 把 `details.asyncId` 映射为 `sessionID` 且置 `status:"running"`（仅异步 `asyncId` 才算后台运行，foreground workflow 的 `runId` 不能误判）；快照映射到 `subagent_card::Run`，`subagents_awaited` 让 Working 显示「正在等待子智能体」。
  - 胶囊和运行面板直接复用 opencode-rune 的视觉 token/组件：`session_view::composer::composer_fill`、`activity_ring_sized`、`CAPSULE_FILL/RADIUS/RING`、`p.raised` 阴影、`session_view::popover::badge`、`subagent_card::run_time`、`scroller` + `MenuScroll`；胶囊计数用 `opencode_i18n::plural!("session.activity.subagents", n)`。面板在 root 用 `.above("subagent-chip", 8.0)` 锚定，`anchored_backdrop` 点击外部关闭，Esc 关闭（`keys.rs` 在 interrupt 之前处理）。
  - `history` 和实时 `message_end` 都把 `role:"custom"` 映射为 `NoticeKind::Finished`（`subagent-notify` 必显示，incremental child 仅 display=true 显示），其他 display=true 的扩展消息变为文本 Notice；`subagent-notify` details 按 runs 生成报告行。
  - `SubagentsState` 进入 `State` / `SessionState` 的 capture/restore；切会话、切项目、重置会清理；subagent 运行期间 `pi::poll` 保持时钟唤醒以刷新 spinner/耗时。
- **验证**：`subagents::tests`（快照解析、malformed/foreign widget、工具 input/metadata 映射、custom→Notice、run_for_call）、`apply::tests`（raw widget 不显示/清理、history/live 通知）、session UI 测试（无 raw JSON、2 subagents 胶囊、点击出列表、面板在胶囊上方、Esc 关闭、完成报告行、清除 widget 胶囊消失）；`--scene subagent` / `--scene subagent-panel` 静帧检查。

### 142. 文件内容搜索 / 正则替换与指定文件类型
- **功能**：文件内 `Ctrl+F` / `Ctrl+H` 浮层（普通/正则、`Aa`、`Ab`、匹配高亮、上一个/下一个、替换当前、全部替换）和右侧面板 **搜索** 标签（项目内容搜索、文件类型过滤、按文件分组结果、点击打开并定位、项目替换当前/单文件/全部替换）。
- **方案要点**：
  - 新增 `text_search.rs` 统一字面量/正则匹配与替换：普通模式 `regex::escape`，正则模式支持 `$1`/`${name}` 捕获组展开、零宽匹配安全推进；`multi_line(true)`。
  - 新增 `file_find.rs`：每个 `FileView` 自带查找状态；复用 `opencode_ui::find_bar` 的按钮/图标样式，浮层 `pin` 在编辑器右上角，通过 CodeEditor `text_highlights` 绘制全部/当前匹配；导航设置 `set_selection` 并短暂聚焦编辑器以触发 reveal，再用 `refocus` 把焦点还给查找框。
  - 新增 `project_search.rs`：`ignore::WalkBuilder` 后台线程扫描（尊重 `.gitignore`、跳过隐藏/二进制/超过 2MiB 文件），输入 150ms debounce、generation + AtomicBool 取消，结果经 mpsc + waker 唤醒 UI；文件类型过滤支持 `rs`、`.rs`、`*.rs`、`*.test.ts`、`Dockerfile` 等写法。
  - 替换：文件内替换只改编辑器 buffer（仍由 `Ctrl+S` 保存）；项目替换从已执行的查询快照匹配，读取当前磁盘文本、临时文件 + rename 原子写入并保留权限，同步更新已打开且干净的 FileView，刷新 Git 面板；已打开且 dirty 的文件跳过并在汇总提示。
  - 确认：`ConfirmAction::{ProjectReplaceAll, ProjectReplaceFile, FileReplaceAll}` 走现有确认卡，新增 `confirm-remember`（Space 或点击切换）勾选「本次会话不再提示」，`State.skip_replace_all_confirm` 在同一次 app 会话内跳过后续全部替换确认；Esc 取消会重置勾选。
  - 右侧面板新增 `Tab::Search`：为在 240pt 面板中与四个已有标签及历史图标并排，Search 标签以放大镜图标显示（带 `Search` 无障碍名/tooltip），并缩小各标签左右内边距。
  - 快捷键纳入 `shortcuts::ACTIONS`：`file_find` ctrl+f、`file_replace` ctrl+h、`project_search` ctrl+shift+f、`project_replace` ctrl+shift+h；全局 F3 / Shift+F3 跳转匹配，Ctrl+Alt+Enter 触发全部替换。
- **依赖**：新增 `regex = "1"`（正则与捕获组替换）与 `ignore = "0.4"`（跨平台 gitignore 遍历）。
- **验证**：`text_search`/`project_search`/`file_find` 单测 + `apply`/session UI 测试（查找栏、匹配计数/高亮、导航选择、替换确认与不再提示、项目类型过滤、点击结果打开并选中、dirty 跳过、原子写盘）；`--scene file-find|file-replace|project-search|project-replace|project-replace-confirm` 静帧检查。

### 143. 搜索面板卡死与搜索标签文案
- **搜索程序卡死**：
  - **原因 1（结果 DOM 爆炸）**：项目搜索面板把最多 2000 条匹配一次性全部挂进 Rune 布局；每条又缓存整行源码（压缩后的 JS 一行可达数百 KB），匹配行还带 `span` 高亮与 `truncate_fade`，一次布局要排上千个超长文本，UI 线程直接“应用程序未响应”。
  - **原因 2（逐行 O(n×m) 与重复长串）**：`to_line_match` 对每条匹配都从文件头数出所在行，再向后 `find('\n')` 截取整行，并把整行复制进结果；大文件/压缩单行文件上匹配数 × 文件大小导致扫描内存暴涨。
  - **原因 3（扫描期间每帧全量重绘）**：`pi::poll` 把 `project_search.is_busy()` 计入 `clock_driven`，扫描期间用 `tx.wake_after(0)` 每帧重绘仍在增长的完整结果树；worker 又每找到一个文件就 wake 一次。
  - **修复**：`line_matches` 预计算行起点用二分定位，snippet 只保留匹配周围约 200 字节（UTF-8 安全 + 省略号，匹配范围同步截断），并存储匹配内容 hash 而非整段文本；面板默认只挂载 `DEFAULT_VISIBLE_MATCHES = 120` 条匹配行，剩余行放到底部固定的「显示更多匹配 (N)」按钮按批展开；移除 `project_search` 的 `clock_driven` 连续帧，输入防抖只按需定时唤醒，worker 每 16 个文件或 50ms 才 wake 一次；合法完成时由 worker wake 触发重绘。
  - **验证**：单测覆盖 1.6MB 单行压缩 JS 中 80 个匹配的 snippet 上限（≤230B）与 UTF-8 边界；session UI 测试覆盖默认 120 行上限、Show more 展开剩余行；重新运行完整测试与 clippy。
- **搜索标签文字**：右侧面板 Search 标签由放大镜图标改回文字「搜索 / Search」；同时将标签左右内边距收紧到 2pt、间距 0，五个标签在 240pt 窄面板下仍不压到历史按钮（保留原 `todo_tab_and_history_fit_in_the_right_panel_header` 断言）。

### 144. 右侧标签布局优化与 fetch MCP 连接失败
- **标签布局**：之前为让五个文字标签塞进 240pt 面板，固定用了 2pt 内边距、0 间距，在正常面板宽度下也显得挤在一起（`变更文件 搜索...`）。改为按面板宽度响应式：`panel_w < 280pt` 时用紧凑 `gap 1 / px 1.5` 保证 240pt 下仍不压到历史按钮；正常/宽面板用 `gap 2 / px 6` 的常规胶囊间距。Search 保持文字「搜索 / Search」。新增宽面板几何测试断言标签间距 ≥1.5pt 且搜索标签宽度 ≥36pt。
- **fetch MCP 报错**：toast `MCP servers need attention: fetch: failed: MCP connection closed` 是 pi 自身的 `ctx.ui.notify(..., "warning")`，根因是 `~/.pi/agent/mcp.json` 的 `fetch` 使用 `uvx mcp-server-fetch`，uvx 每次先访问 pypi 校验元数据；本机网络异常（pypi TLS EOF）时即使缓存已有 `mcp-server-fetch` 仍启动失败。将用户配置的 `fetch.args` 改为 `["--offline", "mcp-server-fetch"]`，`uvx --offline mcp-server-fetch --help` 已验证可从本地缓存正常启动；重启客户端/pi 子进程后不再报 MCP connection closed（网页抓取本身仍受网络恢复影响）。

### 145. 右侧标签栏位置偏上
- **现象**：标签栏胶囊/文字比右侧历史按钮高约 5pt，贴近面板顶边。
- **原因**：`git-tabs-scroll` 高度 34pt 放在 40pt 居中 header 中，但 `scroll_xy()` 的子项从视口顶部对齐（y=11），而 24pt 的标签行中心在 y=23，历史按钮中心在 y=28。
- **修复**：把 `git-tabs-scroll` 视口高度改为 24pt（由 40pt header 的 `center_y()` 居中到 y=16..40），标签行与历史按钮中心对齐；`todo_tab_and_history_fit_in_the_right_panel_header` 增加垂直中心差 ≤1pt 的断言。

### 146. 权限弹窗按工具类型结构化渲染
- **问题**：`PermissionKind::Tool` 一律把 `input` pretty-print 成原始 JSON；`todowrite` 把整份 todos JSON 铺满弹窗、`subagent_launch` 把整段 task prompt 直接展示；代码块用普通 `.scroll()` 无可见滚动条，首行还被裁切。
- **修复**：
  - `permission_face` 的正文改为按工具分派：`todowrite` → 待办摘要卡片（标题「更新待办 · N」、进行中/待处理/已完成计数、状态点/勾选图标、内容、优先级、状态标签、限高 180 滚动）；`subagent` / `subagent_launch` → 工作流标题 + agent 徽标 + label 行（完整 prompt 仅放 tooltip），限高 180 滚动；其他工具 → 顶层参数 key/value 摘要（数组/对象显示 N 项/N 个字段，字符串折叠换行并截断），最多 8 行后显示 `+N 个字段`。
  - 摘要下方统一提供 `▸ 查看原始 JSON` 折叠开关 + 复制按钮；展开后才调用 `permission_code_block` 显示带语法高亮的完整原始 JSON（`State.permission_raw_open`，每次新弹窗/切换队列重置）。`subagent` 和通用权限不再默认展示原始 JSON。
  - 原始代码块改用 `session_view::scroller`（`Bar::ScrollView` + `always_visible`）并补顶部 padding，修复首行裁切与滚动条不可见；shell 权限沿用该代码块。
  - 头部在存在排队权限时显示 `1 / N` 队列计数。
- **验证**：新增 `--scene permission-todo|permission-subagent|permission-json` 静帧；session 测试覆盖 todowrite 摘要/计数/原始 JSON 折叠展开、subagent 长 prompt 折叠、通用参数摘要与展开，以及既有 shell/file/队列/键盘测试；完整 407 个测试与 clippy 通过。

### 147. 权限弹窗内容与图标左对齐、Todo 面板扁平化统一风格
- **权限弹窗**：`permission-body` 原先 `.pl(28.0)` 为对齐标题而缩进，导致正文整体比左侧警告图标右移一列；现移除缩进，`permission-body` 与 header 图标左缘都落在卡片 `px(16)` 的同一条左对齐线上（标题仍在图标右侧）。
- **Todo 面板**：此前每个待办使用 8pt 圆角卡片 + 亮色 border + 方形 checkbox + 填充状态胶囊，在右侧扁平列表中显得过重且与整体风格不协调。改为与权限弹窗待办列表一致的扁平行：去掉每行边框和卡片底色，默认透明、hover 轻底色、仅「进行中」行有低透明度 accent 底；状态标记改为勾选图标（已完成）/ accent 圆点（进行中）/ 细环（待处理），状态改为无填充小圆点+文字，优先级（高/中/低）以 muted/warning 文本显示；正文与元信息分两行，编辑/删除图标保持轻量，列表间距 1pt。
- **验证**：`--scene todo` 与 `--scene permission-todo` 静帧复查；既有 Todo 交互、权限键盘/布局测试全部通过，完整 407 测试与 clippy 通过。

### 148. 权限弹窗/Todo 中孤立的「高」含义不明
- 截图里的「高」不是权限等级或风险等级，而是 `todowrite` 输入里每条 todo 自带的 `priority: "high"` 字段（同组还有 medium/low），此前被同时显示在权限待办摘要和右侧 Todo 面板中，缺少标签时容易被误解为权限强度。
- 已从权限弹窗的待办摘要行和右侧 Todo 面板行移除 priority 文本展示，只保留状态与内容；原始 `priority` 仍保存在 JSONL/工具参数中，可在「查看原始 JSON」里看到，不影响扩展写入与持久化。

### 149. 用户消息里多出 `[Image: original ... Multiply coordinates ...]` 文本
- **现象**：带图片的用户消息在图片缩略图下方还出现每个图片一行 `[Image: original 2324x526, displayed at 2000x453. Multiply coordinates by 1.16 to map to original image.]`。
- **原因**：这是 pi 在缩放图片后**主动写进用户消息 text block** 的坐标换算提示（给模型看图定位坐标用），图片本体则在同一个 content 数组的 image block 里；pi-rune 同时渲染了 image block 缩略图并把 text block 原样显示，于是看起来像多出两条 image 消息。另历史重建里 `user_images_and_text` 与 `user_images` 各解码一次 image block，重新打开会话时附件还会重复。
- **修复**：`pi_adapter::user_images_and_text` 在消息确实带图片附件时过滤 pi 生成的坐标提示行（严格匹配该固定格式并校验尺寸/缩放数字，用户手写的相似文本且无图片时保留），并去掉尾部空行；`apply::history` 不再重复调用 `user_images`，实时 `message_end` 也统一走 `user_images_and_text`（同时修复历史图片附件重复）。删除不再使用的 `user_images`。
- **验证**：新增 pi-adapter 单测（两条坐标提示被移除、保留正文、无图片时不误删），以及 apply history 单测（正文干净、附件数量为 1 不重复）；完整 409 个测试通过，clippy 0 告警。

### 150. 会话输入框 `@` 无法引用目录
- **原因**：`files::index` 遍历工作区时只在 `path.is_dir()` 分支递归，目录本身不加入 `state.files`；`@` 菜单清单一律来自由它构建的路径索引，因此只能搜到文件，看不到目录。`+` 的「附加文件夹」走 `attach::push_path` 所以能选目录，但 `@` 菜单没有目录项。
- **修复**：索引同时收集目录（相对路径保留末尾 `/`，如 `src/`、`executor_lib/`），仍跳过 `.git`/`node_modules`/`target` 等噪声目录与顶层隐藏目录；`@` 菜单接受目录后插入原子 `path:<dir>/` pill，线上展开为 `@<dir>/` 交给 pi 执行读取工具。同步修复 `walking_a_workspace_skips_the_noise` 单测并新增目录 mention 交互测试。
- **验证**：`files::tests` 断言 `src/` 被索引且 `node_modules` 仍跳过；`menu::tests` 断言选择 `executor_lib/` 生成 `@executor_lib/` pill；完整 410 测试通过，clippy 0 告警。

### 151. 大仓库里 `@` 仍找不到根目录 `scripts/`
- **原因**：索引虽然已收集目录，但仍是深度优先 + 总条数 4000 上限。大仓库按字典序先钻进 `backend/…`，4000 条预算被深层目录和 `.settings` 文件吃光，根级 `scripts/` 根本没被遍历到；同时目录尾部 `/` 让 `rfind('/')` 找不到路径段，目录失去“末段命中”加权，而弱子序列匹配的文件又没有被连续子串加权压制，于是结果里只剩一堆 `.settings/org.eclipse.prefs`。
- **修复**：`files::index` 改广度优先，目录与文件各自 4000 上限，同一层先收集所有兄弟目录；`rank` 增加连续子串 +120，并把末段命中判断改为基于 `trim_end_matches('/')`；Git 文件过滤排除目录条目。
- **验证**：新增 `root_directories_survive_a_large_sibling_tree` 与 `a_directory_is_ranked_ahead_of_scattered_file_matches`；410→412 测试通过，clippy 0 告警。

### 152. 流体噪声背景只随配色变黑 / 变白
- **原因**：`FLUID_WGSL` 的 `ground` uniform 取自 `p.bg_base`（暗色主题）或 `p.bg_deep`（亮色主题），云团再由 `background_hex` / `background_to_hex` 按 fbm 混合。两个颜色默认是近黑的 `#202024`、`#0b0b0d`，且设置页此前只在 Gradient/Pulse 显示第二个颜色选择器；Fluid/Waves/CyberGrid 只能改主色、底色又强制跟主题，所以亮色主题呈白底黑噪声、暗色主题呈黑底黑噪声，看起来只有黑白且随配色翻转。
- **修复**：新增 `Prefs.background_ground_follow_theme` 与 `background_ground_hex`（默认跟随主题，可在设置中切换为自定义底色），`shader_bg::shader_ground` 解析并供所有 WGSL 背景统一使用；Fluid/Waves/CyberGrid（以及插件着色器背景）在设置页同时显示「主色」「辅色」两个颜色选择器与渐变色板，并显示「着色器底色」跟随主题/自定义开关及颜色选择器；同步 i18n 与读写/迁移。
- **验证**：`shader_ground_follows_the_theme_until_a_custom_colour_is_picked`、`fluid_background_shows_both_shader_colours_and_a_ground_override`；完整 414 测试通过，clippy 0 告警。

### 153. GitHub Actions 构建慢（最长近 1 小时）且 CI 偶发失败
- **原因（慢）**：
  1. `actions/cache` 的缓存按 ref 隔离；`vX.Y.Z` 标签之间不能互相恢复缓存。Release 只在 tag 上跑，所以每个新 tag 都是冷构建（macOS/Windows 冷编译 Rune 需 15–40 分钟），且旧 tag 缓存还占着 10 GB 仓库缓存额度；10.46 GB 的实际缓存把部分平台 cache 直接挤掉，连 `cargo-packager` 都要每次重装。
  2. `opencode-rune` checkout 没钉 commit，每次构建可能拉取新的上游 HEAD，导致 Rune/opencode 依赖整体重编。
  3. 连续强推同一 tag 会产生多个并发 Release run 争抢 runner 和缓存；CI 的 PR/test cache 也会写入 1.9 GB 并挤占 release cache。
  4. 历史 Release 失败是 Windows 编译错误（`descendants_of` 未按 cfg 导出），已在后续修复；标签构建失败还会让 publish 跳过。
- **修复**：
  - CI/Release 钉 `opencode-rune` 到 `015fd9139798e77a7f8a1de9cf5e7d4be256acb8`（与本地 sibling checkout 一致）。
  - Release 增加 `warm` 任务：只有 Cargo 清单/lock/工具链/workflow 变化时在 `main` 上预热 6 平台 release target 与工具缓存；tag 构建用 `shared-key: release` 命中 main 缓存并设 `save-if` 只在 main 保存，避免 tag 缓存互相不可用又占预算。
  - CI 的 test cache 也只在 main 保存（PR 只读复用）；`cache-cleanup` 改为保留 main 每个 key family 最新一份、清理所有 tag/PR 的过期缓存。
  - 增加 concurrency：同 ref 的 CI/Release 自动取消旧 run；Release 可直接 `workflow_dispatch` 在 main 上按 Cargo.toml 版本发版（缓存必命中），tag 触发仍保留兼容。
  - 修复 CI 偶发失败：`attachment_chips_show_the_name_size_and_a_remove_button` 之前用异步解码的图片附件，首帧处于 Loading 无名占位，跟解码线程竞速；改为同步渲染的文本附件卡片。
- **验证**：本地 414 测试通过，clippy 0 告警；推送后 Release warm 任务在 main 生成缓存，后续发布恢复命中。

### 154. Markdown 阅读模式鼠标穿透到后方面板、无法选中复制
- **原因**：`file_viewer::markdown_body` 用 `Markdown::borrowed().images(...).build_str(...)`，从未调用 `.selectable(true)`。Markdown 默认不可选中，渲染出的文本不是命中目标；文件弹窗的卡片/遮罩只有填充没有 `.hit()`，于是文字区域的按键与悬停直接穿透到下层会话/面板，也选不中内容。
- **修复**：Markdown 阅读模式加 `.style(opencode_ui::style::markdown_style(p, p.text, width))`（跟随主题的选中色/排版）与 `.selectable(true)`；`file-view-card`、`file-view-overlay` 加 `.hit()`，弹窗范围整体拦住指针，避免点到后面的工作区。新增集成测试 `markdown_preview_text_is_selectable_and_keeps_pointer_hits_inside_the_modal`：读取 Markdown 文本矩形，悬停应为 I-beam 光标，拖拽应选中文本。
- **验证**：完整 415 测试通过，clippy 0 告警；`file-view` 场景正常渲染。

### 155. Markdown 阅读模式代码高亮丢失
- **原因**：上一版为了让选中色对齐时间线，把阅读模式切到 `opencode_ui::style::markdown_style`。该样式包含 `.shell_code(...)`，而 rune-kit 对 `bash`/`sh`/`zsh` 等 shell fence 在 `shell_code` 存在时会走纯文本分支，不生成任何语法 span，于是所有 `bash` 代码块变成单色。README 里的大量命令块恰好都是 ```bash。
- **修复**：阅读模式改用 `MarkdownStyle::from_kit(kit).selection(p.timeline_selection)`，保留 built-in syntax highlighter 与代码块着色，仅覆盖选中色；同时保留 `.selectable(true)` 与弹窗 `.hit()`。
- **验证**：新增 `markdown_preview_keeps_code_fence_syntax_highlighting`：渲染 `bash` fence 后统计代码块矩形内 glyph 的颜色数，必须 ≥2（修复前只有 1 种纯色）；完整 416 测试通过，clippy 0 告警。

### 156. 文件编辑弹窗滚动后点击行号/位置焦点偏移
- **原因**：Rune 的 `input_text_point`/`InputPress::offset` 在原生 GPU 保留滚动路径下，文本命中布局仍停在内层滚动视口的未滚动原点。滚动到 20 行后点击第 48 行，实际按未滚动坐标命中第 28 行（偏移量正好是滚动偏移）。这是平台/运行时层问题，headless 测试（无 GPU 保留滚动）无法复现；必须用原生窗口 + xdotool 验证。
- **修复**：
  - `file_viewer` 的代码编辑器改用应用持有的滚动视口（`CodeEditor::internal_scroll(false)` + `.scroll(...)`），通过 `.on_scroll_offset` 把滚动偏移保存在 `FileView.scroll_y`（`Live<f32>`）。
  - 在 `CodeEditor::on_input_press` 中用 `Tx::text_line` 拿到的实际行框与指针窗口 y 对比判断命中是否忽略了滚动；忽略时下一帧刷新后用正确的窗口点查询 `Tx::text_offset_at` 并应用选区/光标。用自维护的 `click_run` 处理单击/双击选词/三击选行；`on_pointer_move_local` 处理滚动后的拖拽选区（修正坐标后选择）。
  - `word_bounds`/`line_bounds` 辅助函数处理 UTF-8 词/行边界。
- **验证**：新增 `code_editor_click_after_scroll_lands_on_the_clicked_line_and_focuses`（点击第 40 行落点正确、聚焦、拖拽选到下一行）；原生窗口 xdotool 测试滚动后点击第 48 行，active line 落在第 48 行；双击/拖拽选区验证通过。418 测试通过，clippy 0 告警。

### 157. 切换会话后右键删除仍提示会话打开，且无关闭入口 / 提示未本地化
- **原因**：`switch_session` 切走的会话会被 `park_active_session` 放进 `state.runtimes` 当后台缓存；`delete_session`/`delete_sessions_in` 把“在 `runtimes` 里”一律当“正在打开”，即使该会话已空闲（无 supervisor/streaming/dialog）也拒绝删除，而会话菜单没有“关闭会话”项。提示 `"Not deleted"` / `"it is open in a session — close it first"` 没进 i18n 目录；另外目录里 `"Open"` 重复（先出现待办的“未完成”），导致菜单/通知按钮的 `打开` 被错误翻译成 `未完成`，`note_hidden`/后台完成 toast 也未过 `i18n::t`。
- **修复**：
  - `delete_session` / `delete_sessions_in`：对**非活动且空闲**的 parked runtime 先关闭（shutdown supervisor、移除 runtime）再删除文件；正在 streaming/等待输入的活动或后台会话仍拒绝并提示先关闭；会话菜单为活动或 parked 会话增加 `Close session` 操作，`close_session` 可卸载后台会话（活动会话无运行任务时关闭并切到新 draft，文件保留可重开）。
  - 补齐 i18n 缺失条目（未删除、先关闭提示、关闭会话、已从列表移除、撤销等）；后台/移除 toast 统一走 `i18n::t`；把待办筛选的 `Open` 改名为 `Open tasks`（键仍为 `todo-filter-open`）消除目录冲突，恢复会话菜单/通知按钮的 `Open` 翻译为“打开”。
- **验证**：新增 `parked_idle_session_is_closed_before_deleting_and_busy_session_can_be_closed`、`a_parked_background_session_offers_close_session`、`session_delete_and_open_strings_are_translated`；421 测试通过，clippy 0 告警。

### 158. 为什么没有手动压缩会话的命令
- **原因**：pi 的 `get_commands` 只返回扩展/提示词/技能命令，文档明确不包含 `/settings`、`/compact` 等内置 TUI 命令；客户端此前只有自动压缩阈值 watcher 会发送 RPC `Command::Compact`，客户端自身没有合成 `/compact` 行，`command_for` 也会把 `/compact` 当成普通 prompt 发给模型。
- **修复**：`/` 菜单与命令面板合成内置 `/compact`（去重：pi 若返回同名命令优先用 pi 的），分组显示本地化「内置命令」；`pi::command_for` 识别 `/compact` 与 `/compact <说明>` 并转为 `Command::Compact { custom_instructions }`；`submit` 发送时设置 `compact_requested`，响应/失败/压缩事件照常复位。同步本地化 `/` 菜单分组标题与压缩描述。
- **验证**：新增 `compact_is_offered_as_a_builtin_even_when_pi_omits_it`、`builtin_compact_is_available_when_pi_returns_no_compact_command`、`a_compact_command_uses_the_rpc_command_and_optional_instructions`；424 测试通过，clippy 0 告警。

### 159. 系统托盘、关闭弹窗与 Linux 无托盘桌面回退
- **需求**：托盘功能、关闭弹窗的最小化/关闭选择、勾选不再提示，并适配 Linux 各桌面环境、Windows、macOS。
- **实现**：
  - 直接复用 Rune 内置 `Tray` / `TraySpec` / `TrayItem`（Linux StatusNotifierItem + dbusmenu over D-Bus，macOS NSStatusBar，Windows Shell_NotifyIcon），不新增第三方托盘库；`rune` 默认 feature 已含 Linux `dbus`。菜单为「显示窗口 / 退出 pi-rune」、左键 `Activate` 恢复窗口（带 Wayland activation token）；macOS 使用模板单色 `tray-icon.png` 以适配深浅菜单栏与 HiDPI。
  - `App::keep_running()` + `App::on_close_request`：拦截原生关闭请求，`Prefs.close_behavior`（ask/minimize/close）决定弹出对话框、隐藏到托盘或退出；对话框勾选「不再提示」后保存该行为（设置 → 通用也可随时修改）。退出通过 `pi::shutdown` + `tx.quit()`，并注册 `on_quit` 覆盖系统退出路径，确保 pi 子进程和任务子进程被清理。
  - Linux 托盘宿主是可选组件：用 `Tray::host_shown()` 和 `TrayEvent::HostChanged` 判断；无宿主（如未装 AppIndicator 扩展的 GNOME）时最小化回退到普通 `tx.minimize()`（窗口留在任务栏/程序坞），绝不隐藏到没有图标可恢复的位置；托盘创建失败也走同一回退并提示一次。
  - 托盘事件经 `std::sync::mpsc` 队列 + `Waker` 唤醒，在 `pi::poll` 中在 UI 线程处理，避免在 D-Bus/macOS 回调里直接改状态。
- **验证**：单元测试覆盖 ask/remember/escape、设置持久化、托盘可用性回退；集成测试验证中英文弹窗、设置页开关；原生 Hyprland/XWayland 实测关闭弹窗、勾选后最小化隐藏（进程/pi 子进程仍存活）、D-Bus `Activate` 恢复窗口、托盘菜单 Quit 干净退出并清理子进程；v0.0.9 的 macOS arm64 runner 一度排队容量不足，与功能无关。

### 160. 托盘菜单语言不跟随 / `@` 菜单偶尔失效且看不到新复制文件
- **托盘菜单**：此前 `menu_items` 依赖线程局部 `i18n::active()`，在 `on_ready` 初始化或语言切换时可能落后一帧。改为 `i18n::t_in(language, …)` 直接按 `state.prefs.language` 构建，记录 `tray_menu_language`，`tray::poll` 检测到语言变化就 `set_menu` 重建（首次启动与切换语言都生效）。
- **`@` 偶尔失效**：`menu::open` 原先要求整段草稿**不含换行**、且 `@` 前必须是空白、`@` 必须在文本末尾。多行提示词、中文/标点后直接输入（`请看@src`、`（@src`）、以及 pill 后删掉空格再输入都会失效。现在：换行只限制 `/` 命令（首行整行）；`@` 从**光标前**最近一个 `@` 到光标取 query，支持草稿中间；`@` 前只拒绝 ASCII 标识符/邮箱字符（`a-zA-Z0-9_.+-@`），空格、标点、中文以及紧贴 pill 结束边界都允许；接受时按当前光标范围替换并避免在已有空白前多插空格。
- **文件列表不实时**：`state.files` 此前只在启动和切换项目时构建一次，新复制文件永远看不到。新增 `files::poll`（在 `pi::poll` 中调用）：`@` 菜单刚打开时立即启动后台线程重新 `files::index`，菜单保持打开时每 750ms 节流刷新，结果通过 channel + `Waker` 回主线程更新 `state.files`；项目切换时丢弃旧目录的在途结果并重置计时。大仓库只在 `@` 打开时后台遍历，不阻塞 UI。
- **验证**：新增 `a_mention_opens_on_a_later_line_and_after_natural_text`、`a_mention_after_a_pill_opens_without_a_space`、`a_mention_opens_at_the_caret_in_the_middle_of_a_draft`、`a_new_workspace_file_appears_in_the_mention_index_while_the_menu_is_open`、托盘菜单中英文标签与 `tray_availability_tracks_the_host_state`；438 测试通过，clippy 0 告警；原生中文配置下 dbusmenu `GetLayout` 实测返回「显示窗口 / 退出 pi-rune」。

### 161. 「会话面板」纯色只改了中间会话列，左右面板仍是主题色
- **原因**：`view.rs` 的会话列用 `settings::session_base(&prefs, p.bg_base)` 再交给 `panel_look`，而左侧栏、右侧 Files & Git 面板以及设置页 rail 仍直接传 `p.bg_base`；选了纯色后只有中间列变色，三张卡片颜色不一致。
- **修复**：左侧栏（`view.rs::sidebar`）、右侧面板（`git_panel::panel`）与设置页左栏（`settings::rail`）统一先调用 `settings::session_base` 再 `panel_look`，这样主题模式仍跟随主题，纯色模式左/中/右三块同时使用 `session_hex` 与相同的面板透明度/毛玻璃；同步更新设置页说明与中英文文案。
- **验证**：新增 `a_solid_session_surface_colours_the_left_and_right_panels_too`，断言 `sidebar`、`panel-frame`、`git-panel` 与设置页 `settings-rail` 的填充色都是 `#123456`；完整 439 测试通过，clippy 0 告警。

### 162. 日志/文件查看器换行续行左移、日志无高亮、打开文件不跟随磁盘变化
- **换行与选区左侧缺失**：`file_viewer` 使用 `CodeEditor` 的 `padding(pad_x, pad_y)`，`code_editor` 把 `px(10)` 加在 `code-pane` 上；Rune 的软换行续行（以及对应的选区高亮）按 pane 原点绘制，忽略了 pane 的 `pad_x`，于是续行比首行左移 10pt，选区高亮左侧缺一块。绕开方式：`CodeEditor::padding(0.0, 8.0)` 关闭内层水平 padding，把等量（甚至略宽）水平内边距放到外层 `file-code-editor` 容器（`pl/pr(16)` + `py(6)`），保持首行 x 与可用宽度基本不变；同时启用 `wrap_anywhere(true)`，长日志/JSON/URL 无空格也不会被横向裁掉。
- **日志高亮**：`rune-kit` 的 `lang_for_path` 明确把 `.log` 映射为 plain，因此 `.log` 没有任何颜色。新增 `log_highlight` 模块，扫描日志行的时间戳、级别（INFO/WARN/ERROR/DEBUG/...）、`[thread-tag]`、JSON 字符串/key、数字、布尔值与 `key=value` key，返回 `rune_kit::syntax::Highlight`；文件查看器对 `.log`/`.logs`/`app.log.1` 使用 `.highlight_with(...)` 自定义高亮器，其余扩展名继续走内置 lexer。
- **实时刷新**：`state.files`/文件视图只在打开时读一次，AI 改动文件后已打开的标签/弹窗不会更新。`FileView` 记录 `DiskStamp`（mtime + len），`file_viewer::poll` 在 `pi::poll` 中每 ~400ms 检查一次所有打开视图（弹窗和标签页）；文件变化且视图**未编辑**（`edit.text == saved_text`）时重读并保留光标/焦点，同步 `saved_text`、`find` 匹配与大小；有未保存编辑则绝不覆盖；保存自身写盘后刷新 stamp。通过 `tx.wake_after(250ms)` 仅在存在打开文件时驱动定时轮询。
- **验证**：新增 `log_highlight::tests`（路径识别/字段高亮/大小写与边界/范围合法）；集成测试 `wrapped_log_lines_stay_inside_the_code_padding_and_wrap_long_tokens`（断言续行 glyph 不落在 gutter 与 input 之间且长行确实折行）、`log_files_get_log_syntax_highlighting`（渲染出 ≥3 种颜色）、`unmodified_open_files_refresh_when_the_agent_changes_them_on_disk`（弹窗与标签页自动刷新，脏缓冲不覆盖）；完整 446 测试通过，clippy 0 告警。

### 163. 打开 4.2MB / 37500 行中英混合 warn.log 闪退
- **现象**：打开 `railway/.../logs/warn.log`（4.2 MB、37,500 行，ASCII 时间戳/类名与中文混合）应用直接 panic 退出。
- **根因**：Rune `CodeEditor` 是**非虚拟化**编辑器。开启 `wrap` 且显示行号/当前行高亮时，`GutterPlan::build_with_folds → visual_rows_per_logical_line` 会把整篇文档（或 >8 行的连续变更切片）一次性交给 `rune::text::measure_lines_with`，内部走 Parley `RangedStyleBuilder`；大量字符串/字体回退产生的 style run 超过 `u16::MAX`（65535）时触发 `parley ... range.rs:164: too many styles` panic。与自定义日志高亮 span 数量无关（去掉行号/当前行后仍会在 input 排版阶段遇到上限，且首帧耗时 5s+）。
- **修复**：
  - 大文本/日志（`Kind::Text` 且 >512 KiB 或 >5000 行）改用只读**虚拟化行视图**：`El::virtual_rows` 仅排版当前可见行，每行独立 `rich` + `wrap_anywhere` + `selectable`，保留行号、自动换行与日志高亮（`.log` 用 `log_highlight`，其它按扩展名用内置 lexer）；头部显示「大文件只读预览」badge，不构建 `CodeEditor`，不再触碰整篇 Parley 排版上限，首帧瞬间完成。
  - `FileView` 增加 `large_lines`（行首偏移索引）与 `large_rev`，磁盘刷新/项目替换后重建索引；`file_find::open` 在只读大文件预览下不打开普通查找条。
  - `log_highlight` 仍保留 512 KiB / 12k token 上限，防止普通 `CodeEditor` 路径的自定义高亮 span 过多。
- **验证**：新增 `log_highlight::huge_logs_are_bounded_for_parleys_style_budget` 与集成测试 `large_mixed_script_logs_open_in_the_virtualized_viewer_without_crashing`（6000 行中英日志断言使用虚拟化行视图、无 `input` 全量编辑器、有高亮色与只读 badge）；原生 Hyprland/XWayland 实测打开真实 `warn.log` 不再闪退、换行与行号对齐、高亮可见；完整 448 测试通过，clippy 0 告警。

### 164. 内置两个技能：创建自定义任务与插件开发
- **判断**：值得内置。pi 只有在系统提示里看到 skill 的 name/description 才会自动路由，用户手工写 `.pi-rune/tasks.json` 或 `plugin.json` 容易漏字段（权限、主题 token、JSONL 协议、`${workspaceFolder}` 变量等）。内置后模型能直接按正确格式生成或修改，也提供 `/skill:pi-rune-tasks`、`/skill:pi-rune-plugins` 显式入口。
- **实现**：在 `apps/desktop/pi-skills/` 新增 `pi-rune-tasks/SKILL.md`（`.pi-rune/tasks.json` 结构、`env`/`tasks`/`label`/`command`/`args`/`cwd`、变量展开、shell 执行方式、Zed/VS Code/Makefile 来源与保留已有任务）和 `pi-rune-plugins/SKILL.md`（客户端插件 `plugin.json` 全部字段与校验规则、权限白名单、JSONL 协议、声明式 UI 节点、宿主 API、安装/启用/调试流程，以及 pi 扩展路线）；描述含中英文触发词。`guard.rs` 用 `include_str!` 编译进二进制，`ensure_installed` 原子写入 `~/.config/pi-rune/skills/<name>/SKILL.md`（内容未变不重写），`guard::launch` 给每个 pi 子进程追加 `--skill <dir>`。
- **验证**：新增 `bundled_skills_are_valid_routable_agent_skills`、`bundled_skills_are_materialised_under_the_config_skills_directory`；用真实 `pi --mode rpc --skill ...` 查询 `get_commands` 确认返回 `skill:pi-rune-tasks` 与 `skill:pi-rune-plugins`；完整 450 测试通过，clippy 0 告警。

### 165. 任务标签与按标签筛选
- **需求**：任务支持添加多个标签，并可按标签筛选。
- **实现**：
  - `Task.tags: Vec<String>`；`.pi-rune/tasks.json` 的 `tags` 支持字符串数组或逗号/空格分隔字符串，`tasks::normalize_tags` 统一 trim、去掉前导 `#`、忽略空值、大小写不敏感去重、单标签最多 32 字符且最多 16 个；Zed/VS Code JSON 任务也读取现有 `tags` 并在编辑保存时写回/清理；`save_custom` 持久化 `tags`。
  - Run 面板：任务卡下方显示 `#tag` chips（超过 8 个显示 `+N`），点击 chip 按该标签筛选（再点同一标签取消）；来源筛选旁新增 `tasks-tag-select` 下拉（全部标签 / 各标签）；文本过滤同时匹配标签；`reload` 后若当前筛选标签已不存在则自动清除。
  - 任务编辑弹窗新增「标签（逗号分隔）」输入（`task-tags-input`）；内置换 `pi-rune-tasks` skill 同步说明 `tags` 字段与筛选方式。
- **验证**：`custom_tasks_round_trip_multiple_tags_and_normalise_input`、`task_editor_persists_multiple_tags_to_custom_tasks`、`task_tags_are_shown_and_filter_the_run_panel`；完整 453 测试通过，clippy 0 告警。

### 166. 预设标签库、任务标签选择/删除与筛选结果批量操作
- **需求**：标签可预设创建；编辑任务时可选择已有标签或直接创建新标签；标签管理可删除标签；任务上的标签也可删除；筛选结果支持一键全部启动和一键删除。
- **实现**：
  - `.pi-rune/tasks.json` 顶层新增 `tags: Vec<String>` 作为预设标签库；`tasks::load_custom` 读取并把现有自定义任务上的标签合并进预设库，`save_custom` 写回。`CustomTasks.tags` 随 `state.tasks.custom` 持久化。
  - Run 面板筛选行新增 `#` 标签管理按钮（标签下拉菜单也提供「标签管理…」）；弹窗可查看每个预设标签及使用任务数、输入框直接添加多个预设标签（`tag-manage-add`）、逐行删除（`tag-manage-del-N`，`remove_tag_everywhere` 同时从预设库和所有自定义任务移除并清理当前筛选）。
  - 任务编辑弹窗：保留「标签（逗号分隔）」输入（直接输入新标签保存后自动进入预设库），新增预设标签 chips 行（点击切换选中/取消）和「任务标签」chips 行（点击 `#tag ×` 单独从任务移除）；Zed/VS Code 任务也支持读取/写回 `tags`。
  - 筛选结果栏新增批量操作：`tasks-run-all`（`run_all_filtered` 启动当前文本/来源/标签筛选后的全部任务，跳过已在运行的任务）与 `tasks-delete-all`（`request_delete_filtered` 弹出确认，`ConfirmAction::DeleteTasks` → `delete_many` 删除匹配的自定义任务；Makefile/Zed/VS Code 外部任务不改动）。
- **验证**：`custom_tasks_round_trip_multiple_tags_and_normalise_input`、`tag_library_add_delete_and_per_task_removal_persist`、`task_tags_are_shown_and_filter_the_run_panel`、`filtered_tasks_can_start_and_delete_all_and_preset_tags_are_managed`；完整 455 测试通过，clippy 0 告警。

### 167. 任务编辑弹窗超出边框 / 标签溢出
- **现象**：任务编辑弹窗环境变量较多时内容超出卡片底部边框，保存/取消被裁切；标签较多时横向溢出卡片。
- **原因**：`TaskEditor` 使用 `DialogSize::Large + Fit::Content`，卡片只有 `max_h` 但内部表单列没有滚动容器，子项按自然高度直接画出卡片外；预设/任务标签 chip 用普通 `row()`（不换行）。同时卡片硬编码 `w(640)` / 环境/标签管理 `w(560)` 在窄窗口有溢出风险。
- **修复**：
  - 任务编辑弹窗拆成固定标题 + `task-editor-scroll`（`max_h = modal_h - 150`，内部滚动）+ 固定 footer（取消/保存，`task-editor-cancel`/`task-editor-save`），卡片用 `max_h(modal_h).clip_rounded(12)` 且去掉硬编码宽度；环境变量弹窗也加 `task-env-scroll`，标签管理/环境弹窗移除固定宽度并限制最大高度。
  - 标签 chip 改为圆角 pill：任务卡标签行、编辑弹窗预设标签行和已选任务标签行全部加 `flex_wrap()`，超出自动换行；样式统一为 22/20 高、圆角 11/10、细边框与强调态填充，已选标签用 `#tag ×` 双文本。
- **验证**：新增 `task_editor_with_many_env_vars_and_tags_stays_inside_its_card_and_window`（700×560 窗口、20 个环境变量、18 个长标签：断言卡片在窗口内、保存/取消在卡片底边以内、字段滚动区存在、所有标签 chip 不越过卡片左右边框且换到多行）；完整 456 测试通过，clippy 0 告警。

### 168. 运行面板重复的标签管理入口（# 按钮）
- **现象**：标签筛选下拉里已有「标签管理…」，筛选行又额外放了一个 `#` 按钮，属于重复入口。
- **修复**：移除 `tasks-manage-tags` 的 `#` 按钮；标签下拉现在始终显示（即使没有标签也能打开「标签管理…」），标签管理统一从下拉进入。
- **验证**：`filtered_tasks_can_start_and_delete_all_and_preset_tags_are_managed` 断言 `tasks-manage-tags` 不再出现、`tasks-tag-select` 存在并可通过标签管理弹窗增删标签；完整测试通过，clippy 0 告警。

### 169. 多选标签筛选（AND）与外部任务删除/确认/刷新
- **需求**：筛选标签可多选，多选必须同时满足才命中；同时反馈刷新无效、筛选结果全部删除无效且无确认提示。
- **原因**：此前筛选只有单个 `Option<String>`；浏览/编辑外部任务时标签写在 `.zed/tasks.json` / `.vscode/tasks.json` 的 `tags`，而 `request_delete_filtered` 只收集 `TaskSource::Custom`，用户筛选结果全是外部任务时得到空列表——直接提示无任务可删、既不弹确认也不删除。
- **修复**：
  - `TasksState.tag_filters: Vec<String>`，`filtered_tasks` 对每个筛选标签执行 `all(...)`（AND）；任务卡标签 chip、下拉菜单与新增的 `tasks-tag-filters` 多选 pill 行都通过 `toggle_tag_filter` 切换，`tasks-filter-tags-clear` 一键清空；`reload` 自动丢弃已不存在的筛选标签。
  - `request_delete_filtered` 收集 Custom / Zed / VS Code 任务并始终先弹 `ConfirmAction::DeleteTasks` 确认；`tasks::delete_external_tasks` 删除 `.zed/tasks.json`（数组或 tasks 对象）与 `.vscode/tasks.json` 中对应 label 并原子写回，自定义任务仍从 `.pi-rune/tasks.json` 删除；Makefile 目标不修改并从确认范围排除。确认框文案明确说明各类文件的处理方式。
  - 刷新按钮 `tasks-reload` 调用 `reload()` 重读 `.zed/.vscode/.pi-rune/Makefile` 全部任务源与 tags；新增 `tasks::delete_external_tasks` 单测与真实临时文件刷新/确认/删除集成测试。失败的无确认场景由 `confirm-ok`/`confirm` 断言覆盖。
- **验证**：`external_json_tasks_support_removal_by_label`、`run_panel_refreshes_external_tasks_and_delete_all_confirms_them`、`multi_selected_tag_filters_require_all_tags_to_match`、`filtered_tasks_can_start_and_delete_all_and_preset_tags_are_managed`；完整 459 测试通过，clippy 0 告警。

### 170. 任务列表缺少单个删除按钮 / 删除后提示「任务已保存」
- **现象**：外部（Zed / VS Code）任务行只有「终端」「编辑」，没有删除按钮；即使是自定义任务删除后，toast 仍显示「任务已保存 / custom tasks updated」。
- **原因**：删除入口仅对 `TaskSource::Custom` 渲染，且 `ConfirmAction::DeleteTask` 只带 label、`tasks_ui::delete` 只从 `.pi-rune/tasks.json` 移除；同时 `persist_custom` 无论保存、删除还是标签/环境修改都固定 `note_said("Task saved", "custom tasks updated")`。
- **修复**：
  - `ConfirmAction::DeleteTask { label, source }`；Custom / Zed / VS Code 任务行都显示带文字的「删除」动作，点击弹出对应来源的确认卡片（说明会从 `.pi-rune/tasks.json` / `.zed/tasks.json` / `.vscode/tasks.json` 删除、项目文件不受影响），确认后从对应文件原子移除，提示「任务已删除 / Task deleted」。Makefile 目标不显示删除（派生自 Makefile）。
  - 拆分 `save_custom_tasks()` 为静默保存/重载：保存任务提示 `Task saved` 带任务名，环境变量保存提示 `Environment variables saved`，单个删除提示 `Task deleted`，批量删除提示 `Tasks deleted`（带数量），不再复用错误的“已保存”文案；补全中英文条目。
- **验证**：新增 `single_external_task_delete_confirms_removes_entry_and_toasts_deleted`（断言删除按钮有宽度、确认弹窗出现并提及 `.zed/tasks.json`、确认后文件只剩 beta、toast 为 Task deleted 且不包含 Task saved / custom tasks updated）；完整 460 测试通过，clippy 0 告警。

### 171. 任务 env 中的变量引用不展开 / 刷新按钮缺少动画与提示
- **现象**：任务 env 值里的 `${env:NAME}` / `${workspaceFolder}` 不生效或引用同一配置里的其他变量得到空值；点击刷新按钮没有反馈。
- **原因**：`spawn_task` 只对 `task.env` 调 `expand_vars`，项目级 `custom.env` 原样传给子进程；`expand_vars` 的 `${env:NAME}` 只查 OS 环境，不读取项目 `.env` / 项目 env / 任务 env，也不支持 env 之间的引用；命令/参数/工作目录同样只在 OS env 里查。刷新按钮 `on_press` 只调用 `reload()` + `touch_chrome()`，无状态、无 toast。
- **修复**：
  - `tasks::load_dotenv` 解析项目 `.env`（注释、`export`、引号）；`tasks::resolve_env` 合并 process env + `.env`（不覆盖已有 OS 变量）+ 项目 `env` + 任务 `env`，用带环检测的递归解析 `${workspaceFolder}` / `${env:NAME}`；`tasks::expand_vars_with` 让 command、args、cwd 也使用解析后的 env 映射。`spawn_task` 与 `open_in_terminal` 都先解析 env，再展开 command/args/cwd 并传给子进程/终端。
  - 刷新按钮点击设置 `TasksState.reload_spin_start`，`tasks_ui::poll` 在 650ms 内每 16ms 请求重绘，`reload_spin_angle` 以 ease-out 旋转 ↻ 图标并高亮为强调色；同时 `note_said("Tasks refreshed", "<count> tasks")` 显示「任务已刷新」toast。
- **验证**：`resolves_env_references_from_dotenv_project_and_task_definitions`（.env + 项目 env + 任务 env 递归引用/覆盖/引号）；`refresh_icon_spins_and_poll_expires_the_animation`；集成测试 `run_panel_refreshes_external_tasks_and_delete_all_confirms_them` 断言刷新后显示 `Tasks refreshed` 且 `reload_spin_start` 启动；完整 462 测试通过，clippy 0 告警。

### 172. 删除任务 / 刷新列表时布局弹簧动画很怪
- **原因**：Rune 默认对布局变化使用 layout spring；任务列表卡片按数据重建、行高变化或增删时，整列在弹簧上滑动/回弹，删除和刷新看起来像在抖。刷新图标的 `.rotate` 也默认跟随元素布局弹簧，角度会滞后。
- **修复**：任务删除确认（`project_ui::confirm_with_tx` 对 `DeleteTask`/`DeleteTasks` 调 `tx.instant()`）、刷新按钮、标签筛选 pill/任务标签 chip、标签管理删除、任务编辑保存等会改变任务列表的操作都在同一事务里 `tx.instant()`，列表立即重排；刷新图标加 `.motion(Spring::NONE)`，由 `tasks_ui::poll` 每帧计算角度直接旋转，不再叠加布局弹簧。
- **验证**：`refresh_icon_spins_and_poll_expires_the_animation`、`run_panel_refreshes_external_tasks_and_delete_all_confirms_them`、`single_external_task_delete_confirms_removes_entry_and_toasts_deleted` 通过；完整 462 测试通过，clippy 0 告警。

### 173. 任务日志弹窗多行选择只能选到两行、无法跟随鼠标
- **原因**：日志弹窗把每一行渲染成独立的 `text(...).selectable(true)` 元素，但外层 `col` 没有 `.selection_group(true)`。Rune 对不在 selection group 里的 selectable 文本按独立选区处理，拖拽跨行时会停在元素边界，无法跟随鼠标跨多行。
- **修复**：`log-modal-lines`（展开的日志弹窗）与 `task-inline-log-{idx}`（任务卡内联日志）都加上 `.selection_group(true)`，拖拽/Shift 点击/Cmd+A 会按树顺序跨全部行选择，复制时以换行连接。
- **验证**：新增 `task_log_modal_allows_dragging_a_selection_across_many_lines`（8 行日志，鼠标从第 0 行拖到第 7 行，断言选中文本包含所有 8 行；并校验 I-beam 光标）；完整 463 测试通过，clippy 0 告警。

### 174. 文件列表不支持显示隐藏文件
- **需求**：文件列表需要支持显示隐藏文件，并提供按钮控制。
- **修复**：
  - `GitPanel` 新增 `show_hidden`（默认关闭）与隐藏文件索引 `hidden_files`；Files 标签页头新增眼睛按钮 `git-files-show-hidden`（高亮/斜线图标切换，tooltip「显示隐藏文件 / 不显示隐藏文件」）。
  - `git_panel::walk` 仅在关闭时跳过 `name.starts_with('.')`，打开后显示 `.env`、`.github/`、`.vscode/` 等；`SKIP_DIRS`（`.git`、`node_modules`、`target`、`.venv`、`venv`、`dist`、`.next`、`__pycache__`）始终跳过，避免展开噪声目录。
  - 新增 `files::index_with_hidden`，平铺列表和过滤搜索在 `show_hidden` 时使用包含根级隐藏文件的索引；切换树/列表时重新构建；项目切换清理缓存索引。
- **验证**：`index_with_hidden_keeps_dotfiles_but_skips_noise_dirs` 与 `files_panel_button_shows_and_hides_dotfiles_in_tree_and_flat_list`（默认隐藏、打开按钮显示 `.env`/`.github`、`.git`/`node_modules` 仍隐藏、平铺列表包含 `.github/workflows/ci.yml` 与 `src/.hidden.rs`、再次关闭恢复隐藏）；完整 465 测试通过，clippy 0 告警。

### 175. 隐藏文件按钮顺序调整
- **需求**：把 Files 面板的「显示隐藏文件」按钮调整到文件视图图标前面。
- **修复**：将 `git-files-show-hidden` 按钮移入 branch-bar 的 Files 子项链，放在 `git-files-view-mode`（文件视图图标）之前，保证眼睛图标在文件图标左侧；去掉原先独立渲染节点。
- **验证**：`files_panel_button_shows_and_hides_dotfiles_in_tree_and_flat_list` 增加几何断言 `hidden_btn.right <= view_btn.left`；465 测试通过，clippy 0 告警。

### 176. 运行面板视觉风格统一
- **问题**：运行中的任务卡片使用 `p.row_active.alpha(0.35)` 整块填色，在透明/毛玻璃面板上形成一叠不透明的灰色方块；运行任务条嵌套了带边框的折叠按钮与操作胶囊，层级过重，与设置/侧栏的扁平轻量风格不一致。
- **修复**：
  - 任务卡片改为透明底 + 运行态极淡强调色（`p.accent.alpha(0.05)`）与左侧 2px 强调条；删除操作不再常驻红色，改为 muted + hover 危险色。
  - 运行任务条外框改为 `p.layer1.alpha(0.35)` + 0.5px 细边；折叠标题与「全部停止/全部重启/清空」去掉常驻填充/边框；运行状态改为小号 pill；数量改为独立小徽标。
- **验证**：`many_running_tasks_stay_inside_the_active_runs_strip` 增加扁平控件断言（`tasks-active-toggle`/`tasks-stop-all`/`tasks-restart-all` 无边框，`tasks-active-count` 存在）；全量测试 465 通过，clippy 无告警，`tasks-running` 截图检查。

### 177. 运行面板按钮/卡片布局收口
- **反馈**：按钮布局混乱；运行中任务卡片与其余卡片不统一且过宽；「全部删除」始终比其他按钮更淡；任务卡片不够紧凑。
- **根因**：
  - 运行任务区标题、数量、操作被拆成两行且操作左对齐，窄面板下按钮溢出；`tasks-active-head` 的切换文案是「收起/展开」，丢失「正在运行的任务」标题。
  - 运行卡片带额外填充/描边与更大内边距，和普通卡片两套结构。
  - `tasks-delete-all` 在 `custom_count == 0` 时被 `.opacity(0.45)` 压淡，但外部（Zed/VS Code）任务同样可删。
  - 卡片 10px 内边距 + 多行独立排布，运行状态可达 3~4 行。
- **修复**：
  - 运行任务区单行头：箭头 + 「Running tasks」+ 数量徽标，右侧仅保留三个 22px 图标按钮（全部停止/全部重启/清空），带本地化 label/help；行高 36，6 行总高 264。
  - 所有任务卡片统一为扁平紧凑模板：`px8 py6`，标题行（标题 | 状态 | 来源 | 重启/启动/停止）→ 元信息行（标签左、终端/编辑/删除右）→ 可选最新日志行；运行态不再有独立底色/边框。
  - 「全部删除」移除 `custom_count` 降透明度分支，和「全部启动」同为 26px 高、0.14 alpha 填充；帮助文案改为 `Delete filtered tasks` /「删除当前筛选出的全部任务」。
- **验证**：`run_panel_refreshes_external_tasks_and_delete_all_confirms_them` 断言外部任务下 `tasks-delete-all` 的 `opacity` 与 `layer_opacity` 均为 1、卡片高度 ≤ 68；`many_running_tasks_stay_inside_the_active_runs_strip` 断言头部按钮全部在条内且位于标题右侧；465 测试通过，clippy 0 告警，并用 8 个 Zed 任务 + 6 个运行任务截图确认紧凑布局与头部按钮不溢出。

### 178. 运行任务区外框收窄
- **反馈**：「Running tasks」外框太宽/太醒目，希望缩窄一点。
- **修复**：运行任务条外层由满宽改为左右各缩进 8px（与下方任务卡片内容左右边距对齐），并把外框描边从 `p.border.alpha(0.8)` 降为 `p.border.alpha(0.35)`；内部间距保持不变，测试中的高度上限与行溢出约束继续通过。
- **验证**：`many_running_tasks_stay_inside_the_active_runs_strip` 仍断言头部按钮与运行行全部在框内；465 测试通过，clippy 0 告警，`tasks-running` 截图确认框体左右收窄并与其他卡片对齐。

### 179. MCP 支持命令 / HTTP / SSE 三种接入方式
- **背景**：扩展页 MCP 编辑器此前只有单个「Command or URL」输入框，靠 `http://` / `https://` 前缀猜测是命令还是 URL；没有显式 `type`、请求头与 SSE 方式。
- **事实核查**：pi 1.10.0 的 `docs/mcp.md` 明确写「legacy SSE transport is not supported」，实测向 `mcp.json` 写 `{"type":"sse","url":...}` 时 `pi mcp list --json` 报错 `legacy SSE transport is not supported; use the streamable HTTP URL`。pi 原生只支持 `stdio`、`http`、`streamable-http`。
- **实现**：
  - `mcp::Transport::{Command, Http, Sse}`；编辑器新增「接入方式」三选一并按方式切换字段：命令显示 Command/Arguments/Env，HTTP/SSE 显示 URL/HTTP headers（`Name: value` 每行，支持 `${VAR}`）；列表行显示接入方式标签。
  - 保存格式：命令写 `command`/`args`/`env`；HTTP 写 `type: "http"`/`url`/`headers`；SSE 写 `command: <当前 pi-client 可执行文件>` + `args: ["--mcp-sse-bridge", url]` + `env.PI_RUNE_MCP_HEADERS`（请求头 JSON）。手动写的旧版 `type: "sse"` 仍可识别编辑，并在顶栏给出迁移警告。
  - 新增 `mcp_bridge.rs`：`pi-client --mcp-sse-bridge <url>` 作为 stdio MCP 服务器运行，GET SSE 流等待 `endpoint` 事件，把 stdin 的每一行 JSON-RPC POST 到该 endpoint，把 SSE `message` 事件压成单行 JSON-RPC 写回 stdout；支持相对 endpoint 解析、`${VAR}` 请求头展开、流断开重连、POST 失败返回 JSON-RPC error。
- **验证**：单元测试覆盖解析/往返/三方式保存/SSE parser/URL 解析/header 展开/mock SSE 端到端；UI 测试覆盖三方式切换并落盘；真实用 `pi mcp list --json` 连接本地 mock SSE MCP 服务器返回 `state: connected`、`tools: ["echo"]`。全量测试 471 通过，clippy 0 告警。

### 180. 补上内置 `/reload` 命令
- **问题**：`/` 菜单和 ⌘K 只有合成的 `/compact`，缺少 `/reload`；并且 pi 的内置 TUI `/reload` 走 RPC `prompt` 不会执行（实测被当成普通用户消息，在无模型时报 `No API key found`）。因此原先 `toggle::reload_pi` 发送 `/reload` 也是无效的。
- **修复**：
  - 新增内置扩展 `pi-extensions/pi-rune-reload.js`，注册隐藏命令 `/pi-rune-reload`，调用 `await ctx.reload()`，与 TUI `/reload` 走同一套资源重载流程；由 `guard::ensure_installed` 释放到 `~/.config/pi-rune/extensions/pi-rune-reload/index.js` 并通过 `-e` 加载。
  - `/` 菜单、⌘K 面板合成 `/reload` 内置行（本地化说明）；`apply` 的 `get_commands` 过滤掉内部命令 `pi-rune-todo` 与 `pi-rune-reload`。
  - `pi::command_for` 将 `/reload` 映射为发送 `/pi-rune-reload` 扩展命令；`submit` 拦截 `reload`：运行中提示等待，空闲时触发重载并提示「已重新加载 / 资源已刷新」，无 child 时只提示不启动 pi。`toggle::reload_pi` 改发 `/pi-rune-reload`，并在 600ms 后重新拉取 commands/models/state。
- **验证**：新增菜单/面板/command_for/guard 测试；真实 pi RPC `-e pi-rune-reload.js` 发送 `/pi-rune-reload` 返回 `success:true, disposition:"handled"`；注意 `get_commands` 不再暴露隐藏命令由过滤保证。全量测试 474 通过，clippy 0 告警。

### 181. Toast 自动消失与设置时长
- **问题**：用户发现「已重新加载」「已启动任务」等 toast 长时间不自动消失，并询问是否采用了设置里的时长。分析全部 toast 后确认 4 个问题：
  1. `pi::poll` 调用 `opencode_ui::toast::poll` 后**丢弃了返回值**，超时后 stack 已删除 toast，但 `poll` 返回 `false` 时 Rune 不重建视图，卡片留在屏幕上直到其他状态变化；手动 `rt.update` 测试不暴露，需用 `rt.poll = Some(pi::poll)` 驱动帧才复现。
  2. `note_written` / `note_hidden` / `note_background_finished` / `note_background_input` / `note_update` 把时长写成 `notice_seconds * 2.0`，与设置页「How long they stay」以及普通提示不一致。
  3. `App` 未挂 `.on_visibility`，窗口隐藏时 `opencode_ui::toast::visibility` 从未被通知，隐藏暂停计时没有生效。
  4. `clear_faults()` 用 `toast::dismiss` 关掉「最新一条」toast，可能误关普通的保存/刷新提示，真正的重连故障卡片反而残留。
- **修复**：
  - `let toast_changed = opencode_ui::toast::poll(state, seconds, tx)` 并并入 `pi::poll` 的 `changed`（`changed = toast_changed | tray::poll | …`）。
  - 所有会自动消失的 toast 统一使用 `prefs.notice_seconds`（默认 3s，设置可选 3/5/8/12s，读取范围 1..30s）；带重试的 `note_fault(..., Some(retry_in))` 继续调用 `toast::fail` 为永久卡片，直到关闭或 `clear_faults`。
  - `App::new(...).on_visibility` 调用 `opencode_ui::toast::visibility`，隐藏窗口暂停计时。
  - `clear_faults` 仅按故障标题匹配并 `dismiss_id` 对应故障卡片，不再误关其他 toast。
- **所有 Toast 消失规则**：
  - 自动消失：`note_said`、普通 `note_fault(None)`、写入文件/隐藏会话/后台完成/后台等待输入/更新可用 = 设置秒数；鼠标悬停在栈上、按住、Alt+T/焦点展开、窗口隐藏期间暂停计时，离开/显示后继续剩余时间；可手动点 × 或触发 action 立即关闭。
  - 不自动消失：带 `retry_in` 的故障（`ToastTimer::Forever`）、`toast::fail_details`（pi-client 未用）、上传中卡片（无上传时下一次 poll 自动关闭）；关闭方式 × / Escape / `clear_faults`。
- **验证**：新增 `notices_expire_after_the_configured_duration`（包含直接断言 `pi::poll` 超时返回 `true`）、`every_timed_notice_uses_the_configured_duration`、`clearing_faults_only_dismisses_fault_toasts`；全量 477 测试通过，clippy 0 告警。

### 182. 补全多场景通知逻辑
- **需求**：会话完成、权限通知、异常等场景需要统一、可配置的通知（应用内 toast / 系统桌面通知 / 提示音）。
- **实现**：
  - `Prefs` 新增 `notify_session_finished` / `notify_needs_input` / `notify_errors`（默认 true，落盘并往返测试）；设置 → 通知新增「通知场景」三个开关，并保留全局的 Show notices / Desktop notifications / Notification sound。
  - 新增窗口状态 `window_focused` / `window_visible`（`App::on_focus` / `on_visibility` 同步），以及 `in_background_poll` 标记，避免后台会话被临时换入活动字段时误用活动会话的通知路径。
  - **会话完成**：后台会话完成 Ⓐ Note 仍在失焦/隐藏时通知；活动会话在 `pi::poll` 检测 streaming→idle 后，若窗口失焦或隐藏则 `note_active_finished` 发 toast+系统通知+音效；用户主动中止（`aborted`）静默；错误结束走异常通知而非「已完成」。
  - **权限/输入**：活动会话 dialog 到达且窗口失焦/隐藏时 `note_active_input`，结构化权限请求（`PermissionAsk`）标题为「需要权限」并带权限摘要/详情；后台会话把权限与 dialog 标题一起传给 `note_background_input_detail`（带 Open 按钮，可一键切过去）；扩展 Notify 的 warning 走 `note_warning`。
  - **异常**：`extension_error` 事件、`auto_retry_end` 最终失败、`compaction_end` 非中止失败、pi 进程故障/命令拒绝等统一走 `note_fault`；活动会话失焦/隐藏时同时桌面通知+音效；后台会话新故障由 `poll_background` diff 后调用 `note_background_fault`（带会话名、失败原因，重试中为持久卡片）。`note_fault` 在后台轮询时只记录不弹，避免重复。
  - **任务完成/失败**：`sync_history` 检测 Running→Succeeded/Failed 通知一次；失败卡为「任务失败」，成功仅在窗口失焦/隐藏时通知；用户手动停止（`TaskHistory.stopped`）不报失败；`stop_all`/关闭窗口同样标记停止。
- **验证**：`active_completion_notifies_only_for_finished_or_failed_turns`、`exceptions_and_permission_dialogs_produce_notifications`、`notification_scenarios_follow_focus_categories_and_permission_kind`、`task_completion_and_failure_notify_once_and_stopped_runs_stay_quiet`，以及设置页开关断言；全量测试 481 通过，clippy 0 告警。

### 183. 分支列表与切换后的实时刷新
- **问题**：分支列表/面板不会实时刷新，切换分支后文件树、历史或分支状态仍可能停留在旧值；外部 `git switch` 要等 2 秒自动轮询（且 turn streaming 时甚至暂停）。
- **原因**：
  - `switch_branch_menu` 只在打开时执行一次 `git branch`，当前分支取 `state.git_panel.branch`；切换成功后只调用 `refresh`（仅 `git status`），没有重建文件树、清空旧 diff、刷新已打开的 Git 历史，也没有在 notices 关闭时 `touch_chrome`。
  - `pi::poll` 的 Git 自动刷新固定 2 秒一次，并且 `!state.streaming` 才刷新；没有监听 `.git/HEAD`，外部切换分支无法立即触发更新。
- **修复**：
  - `git_panel` 新增 `branch_names` / `current_branch`（每次打开菜单实时执行 git）、`head_fingerprint`（读取 `.git/HEAD` 与当前 ref/packed-refs 的 commit）、`head_changed`；`refresh` 记录 `head_stamp`。
  - 新增 `switch_branch` + `after_branch_change`：`git switch` 成功后立即刷新 status/branch、重建文件树、清空旧 diff、重载已打开的 Git 历史、记录 `last_poll` 并 `touch_chrome`；失败保留原分支并提示。
  - `switch_branch_menu` 打开时重新读取分支列表和当前分支（外部切换过则同步刷新），选中后走 `switch_branch`。
  - `pi::poll` 在 Git 面板打开时每 500ms 检查一次 `head_changed`（包括 streaming 期间或外部终端切换）；检测到 HEAD 变化立即 `after_branch_change`，不等待 2 秒轮询。
- **验证**：新增 `branch_list_and_panel_refresh_immediately_on_switch_and_external_head_changes`（临时 git 仓库：实时菜单分支、外部切换 HEAD 检测、`switch_branch` 更新树/清空 stale 状态、失败保留分支）；全量 482 测试通过，clippy 0 告警。

### 184. 新拉取仓库只看到 main（远程分支未列出）
- **问题**：railway 重新拉取/新克隆后切换分支菜单只有 `main`；`git branch` 只显示本地分支，远程分支如 `origin/feature/...` 不出现在列表中。
- **原因**：`switch_branch_menu` 只调用 `git branch --format=%(refname:short)`；新克隆仓库通常只有本地 `main`，其余分支都停留在 `refs/remotes/origin/*`。
- **修复**：
  - `git_panel::branch_choices` 用 `git for-each-ref --format=%(refname)%09%(symref) refs/heads refs/remotes` 同时列出本地分支和「尚无本地同名分支」的远程分支（跳过 `origin/HEAD` 等符号引用），远程分支标注「远程分支」。
  - 选择远程分支走 `git switch --track <remote_ref>` 创建本地跟踪分支并切换，然后立即 `after_branch_change`（刷新状态/文件树/历史/diff、更新 HEAD 指纹并 touch）。
  - 保留选择本地分支的即时刷新；`switch_branch_menu` 每次打开实时查询本地与远程分支。
- **验证**：新增 `fresh_clone_lists_and_switches_remote_only_branches`（本地 clone 仅 `main` + `origin/feature/remote-only`，UI 点击远程分支后本地分支创建、HEAD 与面板更新）和既有本地分支菜单测试；全量测试通过，clippy 0 告警。

### 185. 任务通知死循环 / 成功却报失败
- **现象**：任务实际运行成功，却不停弹「任务失败」通知，通知仿佛死循环，界面卡顿甚至退出。
- **原因**：`tasks_ui::sync_history` 每一帧遍历所有 `RunningTask`，用相同 `label` 直接覆盖 `TaskHistory.status`，并在 `was == Running && status != Running` 时发通知。只要 `state.tasks.runs` 里同时存在同名的旧已完成 run 和新 run（或 Zed / `.pi-rune/tasks.json` 中同名任务同时运行），状态就会在 Failed ↔ Running ↔ Succeeded 间每帧翻转；每帧都调用 `note_task_finished`，失败栈持续触发系统通知/音效并 `touch_chrome`，造成死循环与卡死。旧 run 的失败还会覆盖成功状态，出现「明明成功却提示失败」。
- **修复**：
  - 通知改为按 **run_id** 一次性去重：`TasksState.notified_runs: HashSet<u64>`；某个 run 的 done 首次出现才处理，之后即便 runs 里仍有同名旧 run 也不再重复通知。
  - `sync_history` 先按 label 汇总所有 run，**只采用最新启动的 run**（runs 追加顺序）决定显示状态与最后一行，不再被旧 run 覆盖。
  - 用户手动停止改为 per-run `RunningTask.stopped: Arc<AtomicBool>`（替代按 label 共享的 `TaskHistory.stopped`），停止的 run 只消耗 notified id，不会误报失败；`stop_all` / `shutdown` 同样标记。
- **验证**：新增 `duplicate_or_previous_runs_with_the_same_label_do_not_loop_notifications`（旧失败 run + 新运行中 run 同时存在，连续 10 次 `sync_history` 只通知一次且状态保持 Running；新 run 成功后只多一条成功通知、最终状态 Succeeded）；全量测试通过，clippy 0 告警。

### 186. 超长会话裁掉旧消息导致用户消息「丢失」
- **现象**：长会话（例如 railway 会话 8878 条 message、52 MB）里用户之前发送的消息在界面中消失，顶部只显示「N older hidden」，且无法再滚动/复制；重启加载后更明显。
- **原因**：`State::MAX_MESSAGES = 2_000` 并在每帧 `enforce_budget` 裁剪最旧行。注释假设 pi 可重新读取旧条目，但客户端**没有实现加载更早消息的分页/回读**；railway 会话映射后有 4,817 行（503 条用户消息），加载即丢弃 2,817 行（其中 276 条是用户发送的提示），且没有任何恢复入口。用户消息上的复制按钮本身仍在（新增测试 `user_prompt_bubbles_keep_their_copy_button` 守卫），但被裁掉的行无法再复制。
- **修复**：将 transcript 保留上限提高到 `MAX_MESSAGES = 20_000`（当前大型真实会话 4,817 行完整保留；仍对病态会话有界），并在 `docs`/注释中如实说明当前没有 older 分页路径。新增 `history_keeps_user_messages_beyond_the_old_two_thousand_row_cap`：1,200 轮（2,400 行）历史加载后不裁剪、所有用户提示保留；以及复制按钮回归测试。
- **验证**：全量 487 测试通过，clippy 0 告警；railway 会话 8,878 条消息中映射出的 4,817 行与 503 条用户消息均可保留。

### 187. 失败任务一键发送日志给 AI 分析
- **需求**：任务运行失败时，能一键把相关日志发到对话让 AI 分析原因并给修复建议。
- **实现**：
  - Run 面板失败任务卡片（`history.status == RunStatus::Failed`）的元信息操作行新增强调色「AI 分析」按钮（`task-ask-ai-{idx}`），成功/运行中任务不显示。
  - `tasks_ui::failed_task_analysis_prompt`：汇总任务标签、经 `mcp::mask_secrets` 脱敏的命令行、最近最多 160 行 / 24,000 字符日志尾部（0 行时退回 last_line），日志被截断时在 prompt 中注明；按 `prefs.language` 生成中/英文分析提示，使用 `~~~` 围栏避免日志里的 ``` 破坏格式。成功任务返回 None。
  - `pi::send_prompt_text` 新入口：复用 `ensure_started`（懒启动 pi 子进程、等待 waker）与 `flush_pending_todos`；不触碰 composer 草稿与附件，流式中使用 `StreamingBehavior::Steer`，否则普通 Prompt；发送后 toast「已发送任务日志给 AI」，失败提示。重构 `submit` 使用同一 `ensure_started`/`flush_pending_todos`。
- **验证**：`failed_task_prompt_masks_secrets_and_keeps_the_newest_log_tail`（秘密脱敏、只保留最新 160 行、截断提示、成功任务无 prompt）、`failed_task_card_offers_ask_ai_without_touching_the_composer_draft`（仅失败卡显示按钮、点击不清空草稿、无 waker 记录启动失败）；全量 489 测试通过，clippy 0 告警。

---

## 复查入口

```sh
cargo test                      # 全部单元与集成测试，上述守卫都在里面
cargo clippy --all-targets      # 本仓库零告警
cargo run -p pi-client-desktop -- --selftest
cargo run -p pi-client-desktop -- --snap /tmp/out.png --scene demo
```

---

### 188. 迁入 `anomalyco/opencode` monorepo 时的 4 处编译断点
- **现象**：把 path 依赖从 `../../../opencode-rune/crates` 切到 `../../../opencode/packages/desktop/crates`、Rune 升到 `591bc516` 后，首轮 12 个 import/impl 错误，解开后又冒 7 个类型错误。
- **根因与修法**：
  1. `session_view::pickers` 拆成独立 crate `opencode-pickers`；`PickerHost` 不再继承 `TimelineHost`/`ComposerHost`，需自己实现 `knobs` 与 `composer_edit_mut`；`Pickers.search` 变为 `Tracked<TextEdit>`，赋值写 `rune::Tracked::set(&mut state.pickers.search, ...)`。
  2. `rune-kit-core` 的 `default` 只有 `syntax`，`ColorPicker`/`Hsv` 需显式加 `rune-kit` feature `extra-widgets`。
  3. `TimelineHost::subagents_awaited` 删除，改用 `has_running_subagent`（`is_session_live` 已含 `subagents.is_busy()`）。
  4. `subagent_card::Run` 增 `live_time`/`live_time_id`，`opencode_kit::model::Finished` 增 `shell_result`（子代理通知填 `None`）且 `agent` 改 `Option<Box<str>>`，`run_time` 首参改 `&str`。
- **守卫**：迁移在隔离 worktree 实测 `cargo check --all-targets` 0 错误、474 个测试全过；`scripts/check-pins.py` 入 CI。

### 189. 上游宽屏 toast 固定贴底，与输入框重叠
- **现象**：升级后 `a_notice_sits_above_the_composer_rather_than_over_it` 失败：通知占 `y 568..672`，输入框从 `y=603` 开始。
- **根因**：`opencode-ui::toast::view` 的 `finish_toast_stack` 只在 `narrow == true` 时计算 composer 避让，宽屏固定 `bottom = 48.0`（上游有意的桌面行为变更，多帧刷新也不会变）。
- **修法**：在 `view.rs` 包一层 `toast_layer`，对返回 stack 再调 `.pin(None, None, Some(32.0), Some(bottom))` 覆盖位置；`bottom = window_bottom - min(composer-dock/dock_top) + 8.0`（底部终端打开时回退 48）。上游未改一行代码。
- **守卫**：`a_notice_sits_above_the_composer_rather_than_over_it`。

### 190. 虚拟化测试阈值要断言行数，不要锁死每行 DOM 节点数
- **现象**：`a_long_transcript_only_mounts_a_window_of_rows` 在 5,001 条消息下挂载 1,192 个元素，超过旧的 `< 600` 断言，但底部吸附与最新行都在。
- **根因**：新版 overscan 窗口在 900×720 下挂载约 36 个气泡行，且每行含 actions/footer/meta 约 33 个节点。虚拟化本身没坏。
- **修法**：断言改为挂载的 `bubble` 行数在 `1..80` 且总节点 `< 1_600`，并保留“最新行在底部”断言。
- **守卫**：`a_long_transcript_only_mounts_a_window_of_rows`。

### 191. dev profile 依赖 `-O1` 在 AArch64 触发 rustc 1.99.1 误编译
- **根因**：上游 `packages/desktop` 的 profile 注释与 `docs/fast-builds.md` 实测记录：rustc 1.99.1 在 AArch64（Apple Silicon / arm64 Linux）以 `opt-level = 1` 编译安全的 `#[derive(PartialEq)]` 比较会出错（`0` 和 `2` 正常）；（后续接入 Psychoscript 插件宿主时，若引入 `psychoscript` crate，也需按其上游建议配 `debug-assertions = false`；当前 pi-client 桌面图尚未链接 `psychoscript`/`rune-psychoscript`，提前写 profile 会触发 Cargo 的 `did not match any packages` 警告，故不写。）
- **修法**：根 `Cargo.toml` 的 `[profile.dev.package."*"]` 改 `opt-level = 2`，并加 `[profile.dev.package.psychoscript] debug-assertions = false`。
- **守卫**：CI / Release 的 macOS-arm64、Linux-arm64 与 Windows-arm64 构建。

### 192. RPC 模式下 `project_trust` 钩子里 `ctx.hasUI == false`，且 `ctx.reload()` 不重新裁决信任
- **现象**：想在 `pi-rune-guard.js` 的 `pi.on("project_trust", ...)` 里用 `ctx.ui.select` 弹窗，或外部写好 `trust.json` 后调用 `ctx.reload()` 让项目 `.pi` 资源生效。
- **实测（Pi 1.11，`PI_CODING_AGENT_DIR` 隔离环境）**：
  1. `project_trust` 在 RPC 模式触发时 `ctx.hasUI === false`，其 `ctx.ui.notify` 直接写到 stderr；`select` 弹窗不可用。
  2. 进程以未信任状态启动后，外部写入 `trust.json` `{path: true}` 再执行 `ctx.reload()`，`APPEND_SYSTEM.md` 标记与受信任设置仍不加载——进程内信任结论在启动时已缓存。
  3. 启动时传 `--approve` 则立即信任并加载；`trust.json` 值支持 `true` 与 `false` 布尔值（`false` 时 `pi mcp list --json` 返回 `note` 说明项目未受信任）。
- **修法**：Rust 侧 `trust.rs` 在启动阶段检测未裁决的受保护资源并弹原生 `trust-dialog`；用户选择后写 `trust.json` 或记内存 `trust_overrides`（对应 `--approve`/`--no-approve` 子进程参数），需要生效时关闭并重启子进程且通过 `--session <file>` 恢复当前会话（恢复前先 `dialog::answer(Cancelled)` 回答未决 UI 请求，防 pi 挂住退出）。绝不默认全局 `--approve`。
- **守卫**：`trust.rs` 的优先级/最近祖先目录/合并写回测试与 `project_trust_modal_fits_the_window_and_keeps_all_buttons_inside_the_card`。

### 193. MCP 的「项目覆盖」是纯 `enabled` 条目，且编辑表单不能重建 JSON 丢字段
- **现象**：在 `.pi/mcp.json` 只写 `{"mcpServers":{"foo":{"enabled":false}}}` 后，`mcp::load` 原先是“项目同名项整体替换全局项”，导致 `foo` 的 `command`/`args` 在 pi-rune UI 里消失、编辑表单空白。另外在 `mcp.rs` 表单里改一个 URL，`save_server` 重建 `shape` 只保留 `enabled`，把 `oauth`/`exposure` 等抹掉；若文件原本 JSON 损坏，`read_root` 静默返回 `{}` 会覆盖掉全部服务器。
- **实测**：用隔离 `PI_CODING_AGENT_DIR` 跑 `pi mcp list --json`：无 `command`/`url` 的项目条目是覆盖项，会与全局定义合并（保留全局 `command`/`args`，输出带 `override` 路径），且全局 `enabled:false` + 项目 `enabled:true` 也能反向开启。
- **修法**：`mcp::merge_servers` 区分 `override_only`（合并到全局定义上）与完整项目条目（整体替换）；`save_server_at` 在旧对象上合并非互斥字段，传输方式切换时删除互斥键、空 `args`/`env`/`headers` 显式删除旧键；`read_root_strict` 遇坏 JSON 直接报错绝不覆盖；`toggle::set_mcp_enabled_at` 在项目上下文中只写项目覆盖文件（保留全局文件不动），未知（仅工具调用见过的）服务器返回 Err 不写幽灵条目。
- **守卫**：`mcp::tests::save_server_preserves_unmanaged_fields_clears_empties_and_renames`、`override_only_project_entries_merge_with_global_and_keep_connection_fields`、`toggle::tests::mcp_toggles_in_a_project_write_overrides_never_the_global_file`。

### 194. Pi 1.11 起 prompt 里不要人为给路径加前缀 `@`
- **现象**：附件与 pill 展开后 prompt 里出现 `@src/main.rs`、`@dir/` 文本行，模型把 `@src/main.rs` 原样传给 `read`。
- **根因**：Pi 1.11 官方 TUI 的 `@` 补全已改为插入不带 `@` 的普通路径，同时文件工具修复为**不再剥离开头的 `@`**（为了支持真实文件名以 `@` 开头的文件）；模型照抄带 `@` 文本当路径用就会去找字面量 `@src/...`。
- **修法**：`attach::format_path_reference` 统一输出普通相对路径；含空格或 U+3000 等空白时用反引号包裹（保留原始 codepoint），文件名字面以 `@` 开头时原样保留不重复加 `@`。菜单 `Item.value` 直接存不带 `@` 的路径，`trim_start_matches('@')` 不再误剥字面 `@` 文件名。`PI_CLIENT_PI_ARGS` 用 `split_launch_args`（引号/反斜杠解析，仅按 ASCII 空白分隔）替代 `split_whitespace`，保留含空格路径与 U+3000。
- **守卫**：`path_references_match_pi_1_11_plain_path_rules`、`pi_client_pi_args_split_quoted_paths_and_keep_unicode_spaces`、`prompt_with_a_space_path_wraps_it_in_backticks_once`。

### 195. 并行无头测试里按钮 label 偶发变成另一种语言（`opencode_i18n` locale 是进程全局）
- **现象**：`user_prompt_bubbles_keep_their_copy_button` 单跑永远过、多二进制全量并行 `cargo test` 偶尔失败；失败行显示按钮元素存在、role 是 button、rect 非零，但 `label.to_lowercase().contains("copy")` 为假。
- **根因**：pi-client 自己的 `i18n::ACTIVE` 是 thread_local，但时间线内部按钮文案来自上游 `opencode_i18n::I18N`（进程级静态 locale 索引）。同一测试二进制内多个测试线程并发跑，设置 `prefs.language = SimplifiedChinese` 的测试在帧里把全局 `opencode_i18n` locale 切成 `zh-CN` 时，另一个测试的时间线按钮 label 恰好用全局 locale 渲染成了「复制」。
- **修法**：对该类“查找本地化按钮 label”的断言接受当前支持的两种语言文本（`copy` 或 `复制`），不靠生产代码加全局锁（测试并行性不为此牺牲）；随后进一步在 `tests/session.rs` 给 `Runtime` 包了带进程级 `VIEW_BUILD_LOCK` 的 `TestRt`（`frame`/`update`/构造都串行执行 `view()`），因为每次构建结束后的文本字符串已定型，后续 locale 切换不会影响已生成树——根治同一帧中英文混排导致的 `remove`/`copy` 断言抖动。生产窗口是单 UI 线程，无此问题。
- **守卫**：修复后连续 10 轮全量并行 `cargo test` 全绿。

### 196. 时间线链接、工具条 memo 与行内 fork 的三个坑
- **链接点了没反应**：`TimelineHost::open_link` 默认实现是空函数（`open_external` 默认委托它）。须由宿主实现 `open_link`（外部 http(s)/mailto 走 `tx.open_url`，工作区相对/绝对路径与 `file://` 解析 `:line`/`:line:col`/`#L` 行号后进内建查看器并复用已开 tab/modal 以免丢未保存修改；工作区外走 `tx.open_path`；`javascript:`/`data:` 等未知 scheme 直接忽略）。注意渲染期（`tool_row_action`/`user_actions`）**不做磁盘 stat**（上游视图零磁盘 I/O 守则），检查留到点击回调里。
- **`composer_toolbar_items` 的第三个参数不是 queues**：上游 `session-view` 传的是 `busy && ready(self)`（内部还拿作 toolbar 的 memo 键），在其内部塞自定义按钮按 `self.streaming` 判断会出现 memo 不刷新。运行时专用的临时动作条（如「排队追问」）放在 dock 自己的流式布局区（如 `queue-room`），不经该 memo。测试里直接改普通字段（非 `Tracked`）后只调 `rt.frame` 也可能不触发 commit（`poll` 返回 false 时不重提交），测试须用 `rt.update(|s, _| ...)` 标脏。
- **行内分叉不能把本地气泡 id 传给 `fork`**：pi-rune 历史行 id 是本地拼的 `h{index}`，实时行是 `pi-{n}`，而 RPC `fork(entryId)` 要 session entry id。通过 `user_message_ordinal` 算出该用户消息在全部 user 消息里的序号，先 `get_fork_messages`（tag `fork_msg`）拿到真实 `entryId` 列表（`{entryId, text}`），按序号+文本匹配后转调普通 `Command::fork`（tag `fork`，复用原有 composer 回填逻辑）。另外 `queue_strip` 的 `steeringMode`/`followUpMode` 写 `set_steering_mode`/`set_follow_up_mode` 后靠 `GetState` 回读确认（已用真实 Pi 1.11 实测 `steeringMode`/`followUpMode` 字段与 `disposition` 字段一致）。
- **守卫**：`file_links.rs` 解析/跳行/内建 tab 选择测试、`user_ordinal_and_fork_entry_resolution_handle_duplicates_and_shift`、`prompt_disposition_handled_refreshes_instead_of_waiting_for_agent_settled`、`user_bubble_has_an_inline_fork_button_inside_its_card`、`queue_strip_shows_mode_chips_and_composer_shows_follow_up_only_while_running`。

### 197. `pi mcp list --json` 失败退出码是 1 但 stdout 是合法报告；OAuth 子进程必须 Drop 回收
- **现象与实测**：
  1. `pi mcp list --json` 在任一启用服务器连不上时退出码为 `1`，但 stdout 是完整合法的 JSON（`servers[].state == "failed"`、`error: "MCP connection closed"`）；把非零退出码当纯失败丢掉 stdout 会丢掉所有其他已连接服务器的状态。连接成功的服务器返回 `state: "connected"`、`tools` 为工具名字符串数组、`exposure`、`resources`。
  2. `--approve` 不能传给 `pi mcp` 子命令（放在子命令前后都会拒绝并报空输出退出 1）；探测是否加载项目 MCP 取决于 `trust.json`，未受信任时 CLI 返回顶层 `note` 字段解释被忽略原因（临时 `--approve` 会话的覆盖状态不会传给探测进程，所以直接把 `note` 透传显示给用户最诚实）。
  3. `std::process::Child` 的 `Drop` 不会杀进程！`pi mcp login` 默认最长等 300s 浏览器回调，如果只把 `Child` 存在 `State` 里，关窗或取消后登录监听进程会变成孤儿继续跑；而 `try_wait` 返回完成后若结构体还带 Drop kill 对已回收子进程调用 `kill`/`wait` 是安全幂等的。
- **修法**：新增 `mcp_live.rs`——探测用两路限字节读取线程排空 stdout/stderr + `try_wait` 循环硬超时 kill/wait；只由 Extensions 页打开期间按 30s 间隔 + 配置变更（`reload_pi` 标脏）触发，可手动「刷新状态」，不把 spawn 放视图函数里。OAuth job 在 UI `poll` 里 `try_wait` 非阻塞收割（stderr 用后台线程读进有界 `Arc<Mutex<String>>` 尾部用于失败诊断），Cancel、超时、窗口关闭（`impl Drop for OAuthJob`）三条路径都调 `kill + wait` 回收。登录成功后 `reload_pi` 触发会话内 `ctx.reload()` 重连。行 chip 绿色 `Connected · N` 的 tooltip 带 `exposure` 与前 12 个工具名，`failed` 用 danger chip 并把 `error` 挂 tooltip。
- **守卫**：`parse_report` 解析真实四态样本、`run_probe_program` 用退出码 1 但输出合法 JSON 的假脚本 + 超时强杀测试、`terminate_child` 与 `oauth_job_drop` 子进程回收测试（`/proc/<pid>` 验证无残留）、`extensions_page_renders_live_status_chip_and_oauth_banner_inside_cards` 布局测试。

### 198. PsychoScript 宿主接入的四个实测细节（raw string、事件帧序、无头 poll、能力门）
- **Rust raw string 撞颜色 hex**：JS 里的 `"#2563eb"` 含有 `"#` 子串，用 `r#"..."#` 包 JS 源码会提前闭合字符串报一片莫名其妙的 Rust 语法错误（`unknown prefix`）。包 JS/JSON 源码含 `"#` 时统一用 `r##"..."##`。
- **`plugin.toml` 零新 toml crate 解码**：用 Rune 同仓 `rune-toml`（纯 Rust TOML 1.0）解析为 `rune_toml::Value` 后按上游 `opencode-plugin-runtime/src/sources.rs` 的 `toml_to_json` 转 `serde_json::Value`（注意 `Value` 实现迭代 Drop，需 `&mut` + `mem::take`/`drain` 移出字段），再 `serde_json::from_value::<opencode_plugin_spec::Manifest>`，契约版本用 `ContractVersion::HOST.runs(target)` 判断 `Supported/NewerMinor/Unsupported`。依赖只加 `opencode-plugin-spec`（serde 两个依赖）+ `rune-psychoscript`（features `watch,serde`）+ `rune-toml`。
- **UI 回调晚于 `poll` 执行**：Rune 一帧顺序是先 `poll` 后执行输入动作，按钮 `onPress` 里调 `@pi-rune/host.notify` 产生的事件是在 `poll` 之后入队的。用 `ScriptOptions.around` 包裹 UI entry 后 `tx.wake_after(0)` 保证下帧运行；另外无头 `Runtime` 测试本来就不自动跑 AppSpec 的 `poll`（见 #10），测试须 `rt.update(|s, tx| { pi::poll(s, t, tx); })` 手动泵。VM 内不能直接拿 `&mut State`，桥接闭包只往 `Rc<RefCell<Vec<HostEvent>>>` 推事件，由 `poll` 在 UI 线程 drain，并给 `sendPrompt` 做 `capabilities` 含 `server-write` 的 default-deny 检查（未声明返回 `Val::num(0.0)`）。渲染缓存键用 `(script.version(), dark)`，非 VM 变更不重进 VM。
- **自动发现防写用户目录**：单测 `State::default()` 的 `pi_waker` 是 `None`，自动扫描/释放 demo 只在 `pi_waker.is_some()`（真实窗口运行）时执行；测试一律用显式临时 root 调 `scan_root`。
- **守卫**：能力 default-deny 单测、watchdog 死循环超时保护测试、契约 2.0 拒绝显示测试、以及 `psychoscript_right_panel_renders_and_vm_button_click_updates_js_state`（右栏渲染 → 真点击 `demo-inc` → `Counter: 1` → 点击 `demo-toast` → pi-rune 原生 toast）。截图 `--scene script-plugin` 肉眼核对通过。

### 199. `HostCtx::eval_module` 不接受 `module.exports`，`defineWindow` 的 `__setup` 在 `start` 钩子里跑
- **现象**：注册 `@opencode/plugin` 时先用 `ctx.eval_module("module.exports = ...")` 构建模块对象，结果 `eval_module` 返回的 `Val` 不是导出的对象（取 `exports` 属性也没有），`require("@opencode/plugin")` 报 `module not found`。
- **根因与修法**：上游 `contribs::register_modules` 用的是内部 `chunk::eval_call`（`return (function(){...})()` 形式），不适合当公共 API 猜返回值；小模块直接**在 Rust 里用 `ctx.new_object` + `ctx.new_local_fn` 构造**再 `host.register_module` 最稳（`@opencode/plugin` 的 `defineWindow/defineApp` 就两个函数，产出 `{__half, __setup}` 描述符）。`@opencode/ui` 则直接 `if let Some(ui) = host.get_module("@rune/ui")` 在 `setup` 里别名——上游就是这么做的，且 `@rune/ui` 在 `setup` 时已存在。
- **`defineWindow` 生命周期**：`plugin.defineWindow(fn)` 导出的只是 `{__half, __setup}`，**没有顶层 `render`**。宿主要在 `ScriptOptions.start` 钩子里识别 `__setup` 并调用 `__setup(ctxBridge)`（返回 Err 要 `map_err(|e| JsError::runtime(ctx.format_val(e)))`）；普通 `render` 模块与 `defineWindow` 模块在实例上标记 `is_define_window` 分开渲染，避免对描述符调用 `render_uncached("render")` 报错。面板 render 用 `JsFn::pin` 保存 `render` 函数句柄，调用 `script.render_fn::<State>(id, version, dark, &f, &[props_data])`（上游同款渲染方式），`props` 用 `Data::Map` 传。
- **Reload 句柄与预编译缓存**：`start` 在新 VM 装载后同步触发，里面先 `clear()` 旧的 `JsPanel`/`JsCommand` `Vec`（替换上一代的 `JsFn` pin 句柄）再收集。`.psbc` 用 `rune_psychoscript::precompile_module(rel, &src)` 预编译写入 `<plugin>/.psbc/<rel>.psbc` 加 `meta.json` 的 FNV 源指纹；加载时**先比指纹全量匹配**再 `sources.insert_psbc(rel, bytes)`（避免源码改了还跑旧字节码）。已用“只给 `.psbc` 不附任何源码文本的 `Sources`”单测证明纯字节码可独立执行。
- **守卫**：`define_window_collects_add_panel_and_add_command_and_runs_with_opencode_tokens`、`psbc_cache_precompiles_loads_from_pure_bytecode_and_invalidates_on_edit`（含 `used_psbc` 端到端断言）、CLI `--precompile-script-plugins` 实测生成 `.psbc` 与 `meta.json` 退出码 0。

### 200. Ctrl+K 命令面板在真机上打不开的三重原因，以及 `{}` 占位符未替换
- **现象**：桌面实测按 Ctrl+K 没反应；`palette` 的文案写 ⌘K/Ctrl+K，设置页显示 `Ctrl+Shift+P`，`+` 菜单写死 `Ctrl+Shift+P`；命令面板底部还显示字面量 `{} 条命令 · 客户端操作 56`。
- **根因**：
  1. `shortcuts.rs` 默认绑定是 `ctrl+shift+p`（早年把 Super 键的 `⌘K` 让给桌面时改的），而用户按物理 Ctrl+K；`Ctrl+K` 在编辑器里又是删到行尾的编辑键。
  2. `keys::on_capture` 虽然末尾调了 `palette::on_key_capture`，但它排在 `term::keys` 与「终端拿键盘则吞掉其余按键」块之后——终端或插件快捷键先吃掉 chord 时根本到不了 palette。
  3. `i18n::tf` 写的是 `format!("{} {value}", t(template))`，对不含 `{}` 的模板（`Matches`）是追加数值，对 `palette` 传入的 `"{} commands…"` 模板不会替换 `{}`，于是原样输出 `{}` 再拼一个数字。
- **修法**：默认绑定改为 `ctrl+k`（`binding_matches` 里 `ev.mods.ctrl || ev.mods.cmd` 使 Linux/Win 物理 Ctrl+K 与 macOS Cmd+K 都匹配，绝不用被 Hyprland 占用的 Super+K）；新增 `shortcuts::palette_matches` 在未自定义时兼容旧 `Ctrl+Shift+P` 别名；把 `palette::on_key_capture` 提到 `on_capture` 内 `shortcut_recording` 之后、终端和所有插件快捷键之前（弹 pi 对话框/信任弹窗/确认卡时让位）。`+` 菜单的 palette note 改为 `shortcuts::display(shortcuts::binding(...))` 实时显示当前绑定，README 同步。`tf` 改成模板含 `{}` 时 `replace("{}", value)`、否则沿用追加格式；底部文案统一为 `"{} commands"` / `"{} 条命令"`。
- **同时修位置/重复标题**：`AddPanel` 按契约属于“会话右侧栏 tab”，但从设置点「打开面板」原先不关设置页导致面板出现在设置页右侧，且 `script_plugins::panel` 内部又画了一遍与 tab 同名的标题+Reload 头。现移除面板内重复的宿主标题行，设置卡「打开面板」先 `settings_page = None`、`active_file = None` 回到主会话视图再开右栏插件 tab。
- **守卫**：`palette_ctrl_k_toggles_even_with_terminal_focused_and_supports_alias`（终端持键盘时 Ctrl+K 开关面板 + 兼容别名）、`tf_replaces_brace_placeholder_when_present_and_appends_otherwise`；桌面 `wtype -M ctrl -k k -m ctrl` 实测真实窗口弹出命令面板并截图核对。

### 201. 次级插件 tab 未选中时透明底，看起来像挂在其他面板上的散行文字
- **现象**：内置「待办」选中、插件未选中时，插件 tab 栏仍显示第二行，但未选中胶囊 `fill(TRANSPARENT)`，看起来像一行裸文字压在 Todo 内容上方，用户以为“插件位置错了”。
- **判断**：选中时插件内容渲染正常（`AddPanel` 契约就是会话右侧栏 tab）；问题只在**未选中态视觉语言不是 tab**。修复不是把插件挪位置，而是让未选中状态也明确长成 tab：第二行用浅底色槽（`bg_deep` 低 alpha）+ 未选中胶囊（`layer2.alpha(0.75)`）+ 底部 `rule(0.5, border)` 分隔线，左缘 `pl(12)` 与第一行严格对齐，并附切换提示 tooltip。这样选中时切插件、点上面内置 tab 回到待办/变更，切换关系一目了然。
- **后续**：该行式次级栏随后按用户要求改为单行合并（见 #202）。

### 202. 右栏插件 tab 挤进单行、拖拽把手压卡片内边、最大宽度三处卡死 520
- **同一行可装下的细节**：把插件 tab 放回内置 5 tab 的 `tabs` 行时，`tabs` 位于 `git-tabs-scroll` 横向滚动视口里。小面板（英文标签在 240pt 宽下）对 `tab_px` 很敏感：把紧凑阈值放宽到 `<420` 并加大 `tab_px=3` 会导致英文 `Todo` 溢出压到历史按钮、320pt 宽下 `tab_gap=1` 间距过小；所以**恢复原紧凑规则 `<280` 时 `(1.0, 1.5)`、否则 `(2.0, 6.0)`**，只把示例 `AddPanel.title` 精简为 `"Script"`（短标签适合 tab，`plugin.toml` 的 `name` 保留完整描述给设置卡），插件文字加 `.max_w(104.0).truncate()` 让第三方超长标题在胶囊内出省略号而非被视口硬切。中文 `变更/文件/搜索/运行/待办` 本身窄，343pt 默认宽度下 6 个 tab 全部落在可视区内。
- **拖拽分割条偏移**：原先 `side-panel-resize` 是圆角裁剪卡片 `frame` 的子元素并 `.pin(Some(0), ...)`，落在卡片内部左侧 8px（既偏离两卡之间的 8pt 缝隙，又遮挡第一排 tab 点击）。现参照同文件 `terminal-splitter` 的成熟模式：外层未裁剪 `side-panel-slot` 用 `live_width` 控总宽，内部放 `.w(8).ml(-8)` 的把手（外边距 -8 让其外边盒宽为 0，不挤占卡片宽度，视觉 rect 恰好是 `[card_left-8, card_left]` 整条缝隙）+ 内层卡片 `grow(1)`。
- **最大宽度写死三处**：`view.rs` 的 `side_max` 和 `side_panel_w_live` else 分支、`settings.rs` 读盘 `side_panel_width` 的 `.clamp(240, 520)` 都把上限写死 520——即使拖动允许更宽，重启读盘也会被夹回 520。现统一抽 `settings::SIDE_PANEL_MIN_W=240` / `SIDE_PANEL_MAX_W=1200`，并保留 `MIN_SESSION_W` 会话最小宽保护，`side_max` 也按实际左栏宽度预留。
- **守卫**：`plugin_tab_shares_single_row_with_builtin_tabs`（插件 chip 与 Run/Todo 同行，且 343pt 宽下 chip 右缘 `<= git-tabs-scroll` 右缘）；`side_panel_handle_sits_in_gap_and_width_can_exceed_old_520_cap`（1700 窗口设 760 宽不被压回 520、把手右缘贴合卡片左缘、把手内光标为 `ResizeColumn`）。

### 203. `TimelineHost` 代码块钩子是静态方法，线程局部桥要注意空作用域与 `active_code_blocks_version`
- **现象/难点**：`markdown_code_block`、`has_markdown_code_blocks`、`may_match_markdown_code_block` 在 `session-view` 里是**不带 `&self` 的静态方法**（普通 Markdown 代码卡由 `style/wrap.rs` 的 `code_card_inner` 在 `has_markdown_code_blocks()` 为真时调用 `markdown_code_block` 替换），而 PsychoScript `Script`/`JsFn` 是 `Rc`（非 `Send`）不能放全局 `static`。
- **修法**：用 `thread_local!` 维护 `CB_STACK: RefCell<Vec<Rc<CbScope>>>`，在 `enter_code_blocks` 压入由当前 `State` 实例克隆出的 `Rc<Script>` + `JsFn` 句柄列表（用 RAII `Drop` guard 保证弹栈），回调静态函数先克隆栈顶 `Rc<CbScope>`、释放借用后再进 VM（防嵌套 `RefCell` panic）。要点三处：
  1. **没有代码块插件时也要压入空 `CbScope`**，否则 `current_cb_scope` 回退到上一次非空作用域，测试或切实例后会在当前状态里读到陈旧插件卡片。
  2. `active_code_blocks_version()` 按契约**只查活跃栈顶**（栈外返回 0），不能回退到 `CB_LAST_SCOPE`。
  3. `code_blocks_version(&self)` 汇总各实例 `script.version()` 与代码块数量——卡片内按钮点击改 JS 状态会推进 `script.version()`，时间线行 memo 与行高随之更新。插件 `render` 返回 `null`/`undefined` 时 `try_render_fn` 给 `Ok(None)`，映射为 `None` 正好让 `unwrap_or(card)` 保留原生高亮代码卡；脚本出错也用 `.ok().flatten()` 回退原生卡。
- **守卫**：单测 `add_code_block_bridges_hooks_native_ui_nodes_and_hot_reload` 与无头真时间线测试 `script_code_block_replaces_matching_timeline_fence_and_falls_back_for_others`（同一回复里 `pillcard` 走自定义卡、`rust` 保持原生、`plain-fallback` 返回 null 回退原生）。

### 204. PsychoScript `on_press_with` 的 fields 平铺在 JS 事件对象顶层；`rune_kit::Switch` 无障碍标签
- **事件参数形状**：`NodeArgs::on_press_with(el, "onChange", vec![("checked", Data::Bool(!checked))])` 传给 JS 的是 `Event::to_val` 构造的对象，`for (name, value) in self.fields { r.data(name, value); }` 把 fields **平铺在顶层**（与 `kind`/`shift` 同级），因此插件里写 `onChange(e) { st.on = e.checked; }`，不是 `e.fields.checked` 也不是第二个位置参数布尔值。
- **无障碍告警**：直接 `rune_kit::Switch::new(checked).build(&kit)`（不带 `.on_toggle`）渲染后在 debug 模式触发 Rune 的 `a focusable switch has no name` 警告。用 `.label(...).hide_label()` 只提供屏幕阅读器名称、不重复绘制可视文本，交互放在外层 `row` 的 `on_press_with` 上（与上游 `ui_nodes.rs` 一致）。
- **守卫**：集成测试用 `rt.click` 真点击围栏卡片内的 `ui.switch`，断言界面从 `"Switch on: yes"` 变为 `"Switch on: no"`；`--scene script-fence --snap` 实测 stderr 无 a11y 告警。

### 205. 自定义 `HostNode` 的导入路径与 `Button` 图标槽位
- **导入路径**：本仓依赖下 `HostNode`/`NodeArgs` 从 `rune_psychoscript::{HostNode, NodeArgs}` 根导出（`rune_psychoscript::ui` 模块是 private 的）；`Pal` 用 `opencode_ui::palette::pal(dark)`（`Arc<Pal>`）解引用拿值，`Kit` 用 `opencode_ui::palette::kit(&pal)`（`Kit::from_palette` 收的是 `PaletteSeed` 而非 `opencode_ui::palette::Pal`）；`LABEL` 在 `opencode_ui::widgets::LABEL`、`UI_MED` 在 `opencode_ui::style::UI_MED`；`ButtonVariant`/`ControlSize` 从 `rune_kit` 引。
- **Button 构建器**：`rune_kit::Button` 没有 `.icon(Icon)` 方法（`Badge` 才有），左侧图标用 `.leading(rune::icon(ic, 14.0))`；尺寸避免已弃用的 `.size(ButtonSize)` 用 `.control_size(ControlSize)` 消除 deprecation 警告。
- **相对路径基准陷阱**：agent 的 `write`/`edit` 工具相对路径基准在工作区根 `pi-rune/`，给 `pi-client` 写文件务必用绝对路径或先核对，否则会出现 `file not found for module`（文件落在外层目录）。

### 206. 脚本插件与旧插件同目录导致「配置无效 plugin.json 缺失」重复行，且脚本插件缺卸载按钮
- **现象**：设置 → 扩展里上面的「插件」列表出现 `pi-rune-script-demo` 红字 `plugin.json: No such file or directory`（`已停止` / `配置无效`），下面「脚本插件（PsychoScript）」列表却有自己的一行且只有 `Reload` 没有卸载按钮。
- **根因**：两类插件共用 `~/.config/pi-rune/plugins/` 目录。旧扫描 `plugins::ensure_discovered` 把所有子目录都当旧版插件读 `plugin.json`，读不到就放进 `manifest: None` 的错误条目（该错误分支本意是给残缺的旧插件提供「卸载」入口）；而 `script_plugins` 行当初只做 `AddPanel` 管理漏加了卸载。
- **修法**：
  1. 旧扫描跳过 `plugin.toml` 存在但 `plugin.json` 不存在的目录（两个清单都有时才同时归类），既消除误报又不丢失对真正残缺旧目录的清理能力。
  2. 新增 `script_plugins::uninstall_instance`：校验目标规范化后路径必须位于 `config_dir()/plugins` 内且含 `plugin.toml`（拒绝删外部目录与根目录本身）；先 `retain` 移除实例释放 `Rc<Script>` 再 `remove_dir_all`，清理右栏属于该插件的 `plugin_tab` 与 `CB_LAST_SCOPE` 缓存。
  3. 脚本行新增「卸载」按钮，走与旧插件一致的 `s.confirm` 确认弹窗，新增 `ConfirmAction::ScriptPluginUninstall` 分支执行。
- **测试注意**：`projects::set_config_dir_override` 是线程局部，但 `runtime_at` 内部会调 `isolate_config()` 覆盖它，测试里必须在 `runtime_at` 之后再设置 override。
- **守卫**：集成测试 `script_plugin_excluded_from_legacy_list_and_uninstalls_via_ui`（旧列表不含脚本目录但仍含无清单的残缺旧目录、UI 点卸载→点 `confirm-ok` 真删目录并移除实例、越界目录拒绝删除且保留完好）。

### 207. 右键后壁纸背景“变成黑色”：Rune 固定 pin 的 ImageAtlas overlay 帧误清驻留导致大图被闲置淘汰
- **现象与定位过程**：用户反馈「一个项目新会话，右键背景会变成黑色」，且开了半透明毛玻璃（`panel_alpha: 0.63`、`panel_blur: 5`）+ 壁纸图片（`background_media`）。用 Rune `--inspect-socket` 在**非 tooling 真 GPU 窗口**（隔离 `HOME`/`XDG_CONFIG_HOME`，不碰真实配置）里按 `paced: True` 注入输入并用 `grim` 截图量背景块标准差，复现出必现序列：**右键输入框 `editor` → 再点一下左外侧缝隙 `(3,250)`（左键即可）**，壁纸瞬间消失且一直不回，变成均匀色 `(37,37,40)`（外沿 `(6,6,6)`）。
- **证据链**：
  1. 黑屏前后 `tree` RPC 全量树 diff 为 **0**（元素、rect、fill、`background-media` 节点都没变）；`prefs` 也没变。
  2. 颜色算术核对：外沿 `(6,6,6)` = 根 `linear_gradient` 暗底被 `background-dim`（24% 黑）压暗的值；面板 `(37,37,40)` = 半透明 `#37373d`（alpha≈0.631）盖在 `(6,6,6)` 上的精确合成值。**唯一没画出来的是壁纸图像层**，其余层都正常——所以深色半透明面板在暗底上看起来“变黑了”。
  3. 黑屏时 `image.size()` 仍是 `Some([2160, 4677])`（解码数据还在）、`RUNE_LOOP_CHECK=2` 不报局部重绘差异；关掉 `panel_blur` 仍复现（排除 backdrop blur）；左键点「新会话」触发一次完整 `view()` 重建后壁纸立即恢复。最后在上游 `rune-eval` 仓库 pin 之后 300 个提交里找到官方修复 **`b5ec088cc`（#11565，修 #11536）**，changelog 逐字吻合：
     > tooltip-fade overlay 等叠加帧调用了完整的 `ImageAtlas::end_frame()`，把所有可见图片槽从 `Settled` 降为 `Cold`，清空 `shown_slots` 与 budgeted `shown_last_frame`、释放 GPU pins，并在随后的可见 idle `rest()` 里把可见槽位/budget 大图全部淘汰。
- **修法（不改 Rune pin、不改上游源码，在 pi-client 层规避）**：静态壁纸仍用 `state.view.media.image_cache().file(path, DECODE_PT, 1.0)` 走 Rune 异步解码（保留全部解码器与 GIF 判断），但解码完成后由 `background::poll_still` / `element` 用 `image.pixels().to_rgba()` **一次性转成 `Pixels::from_rgba` 自持 CPU 像素句柄**并缓存在 `Media::Image.still: RefCell<Option<Pixels>>` 中，`poll_still` 首次转换成功时返回 true 让 `pi::poll` 触发一次 chrome 重绘。`Pixels::from_rgba` 的 `FrameData::Rgba` 的 `gpu_slot()` 为 None，**完全绕过 `residency` GPU 预算驻留池**（不再被 `rest()` 误淘汰），CPU RGBA 字节常驻、走普通 shelf 图集按需重传。动画图与视频仍用 Rune 原句柄。
- **两个坑**：
  - 不要用 `cache.file_with_limits(..., ImageLimits::new().with_max_side(1920))` 替代 `file`：非默认 limits 走另一套像素预算校验，实测直接报 `image exceeds pixel budget` 导致壁纸解码失败；保持原 `cache.file` 参数不变即可。
  - 测试脚本 `input` 必须用 `events` + `paced: True`（跨帧按下/抬起间隔）才稳定触发真实右键序列；一次性 `event`（`paced: false`）常常同帧合并触发不了。另外脚本里文本粘贴字段是 `"paste": "..."` 而不是 `"type": "paste"`（写错 `"type": "paste"` 会落到键盘快捷键把系统计算器按出来）。
- **守卫与实测**：单测 `background::tests::still_wallpaper_converts_to_app_owned_cpu_pixels` 验证解码→转换→缓存幂等与 RGBA 往返字节一致；真 GPU 隔离窗口 16 轮新会话+右键组合（旧逻辑 4/4 复现）全部 16 轮保持壁纸 0 丢失，单窗口 30 次混合右键后 31 次截图背景标准差恒为 `0.0318423`。

### 208. 会话队列 UI 八处问题：Clear 按钮误 abort、队列条宽度不对齐、被拒草稿丢失
- **现象与实测**：宽窗下（1600×1000）队列条铺满 1132pt 而下方居中输入框只有 720pt（左右各突出 206pt）；header 行高写死 24pt 装 28pt 默认按钮导致上下各溢出 2pt 且按钮底顶到第一条队列卡顶；中文界面混杂 `1 steering`、`steer: 逐条`、`Clear` 未走 `t()`；顶栏重复画不可点的英文 `N queued`。
- **更严重的交互问题（代码核查）**：
  1. 队列条 Clear 按钮与 Esc 共用 `clear_queue` tag `"clear"`，而 `apply` 的 `Some("clear")` 在文本非空时无条件发 `abort`——**点 Clear 按钮会把正在运行的模型回合停掉**，还会把清掉的文本塞进正在编辑的草稿。
  2. Esc 只发 `clear_queue` 依赖响应补发 `abort`，但原代码 `parsed.is_empty()` 时直接 return——若队列刚好在间隙被投递，**Esc 清了个寂寞也没停住任务**。
  3. `submit` / `submit_follow_up` 写进 stdin 就立刻清空 composer 与附件，`apply` 在 `!response.success` 只弹 fault 不还草稿。且流式回车发 `Command::Steer`、Ctrl+Enter 发 `Command::FollowUp`，而 Pi 1.11 文档明确 **`steer`/`follow_up` 不允许扩展命令**——输入 `/扩展命令` 排队被拒后字直接丢。
- **修法**：
  - 新增 `queue-column`（`w_full().max_w(dock_w())`）包在居中的 `queue-room` 里，队列条和追问条宽度严格等于 composer；header 改 `h(30)`、按钮用 `ControlSize::Small` 并 `.shrink_by(0.0)`，计数文本 `.shrink().truncate()`；删掉顶栏 3 处冗余 `N queued` 文本（`let queued` 一并清理）。
  - 文案全部走 `t()`：`steering`→`插队`、`follow-up`→`追问`、`Steer`→`插队`、`Follow-up`→`追问`，Clear 用 `t("Clear")`。
  - 拆开 tag：UI Clear 调 `pi::clear_queue_from_ui` 发 tag `"clear_ui"`，响应只清 `state.queue`、不动草稿、不发 `abort`；Esc 仍走 `"clear"` 保证响应先回来再发 `abort`（维持顺序），但**即使返回空也发 `abort`** 并清本地队列。
  - `command_for` 流式中以 `/` 开头改走 `Command::Prompt { streaming_behavior: Steer }`；`follow_up_command` 对 `/` 开头改走 `Command::Prompt { streaming_behavior: FollowUp }`。
  - 新增 `state.pending_prompt_drafts`（`PromptDraftBackup` 存 `composer`/`attachments`/`path_attachments` 快照，上限 64，成功响应移除），`apply` 在 `!response.success` 且 command 为 prompt/steer/follow_up 时按 request id 恢复草稿（若用户已另起新草稿则前插合并）。该 map 同时加进 `runtime::SessionState` 的 `capture`/`restore`/`Default` 与 `reset_session` 清理，避免跨会话串草稿。
- **编码小坑**：本版 Rune 的 `El::shrink()` 不收参数，设置收缩系数用 `shrink_by(factor)`；`TextEdit` 实现了 `Drop` 不能移出 `.text` 字段，需 `.clone()`。
- **守卫**：单测覆盖 Esc 空返回也 abort 并清本地队列、`clear_ui` 不动草稿、被拒 prompt 恢复草稿与合并不覆盖、`/` 命令流式路由到 Prompt+behavior、`SessionState` 搬运草稿 map；无头 UI 测试 `queue_strip_aligns_with_composer_and_header_buttons_fit_inside_row` 验证宽窗 queue/composer 宽度与左缘一致、按钮全在 header 内且不碰首行，以及窄会话双栏展开时按钮不越界不重叠。`--scene queue` 实测截图确认中文标签与对齐。

### 209. 历史会话图片回显两个独立问题：行 memo 固化占位灰块 + 旧路径文本消息 `/tmp` 已删
- **两个来源不同的现象**：用户两张截图分别对应——（A）12-23 会话用户消息 JSONL 里**有** base64 `image` 块，重开历史却画成一块纯灰圆角方块（无图）；（B）12-13 老会话用户消息 JSONL 里**只有** `/tmp/pi-clipboard-<uuid>.png` 文本行（无 `image` 块，图片是后续助手 `read` 工具调用读进会话的，在 `toolResult` 的 `image` 块里），而 `/tmp` 临时文件早已被系统清理，于是客户端只显示裸露路径文本。
- **A 根因（用临时插桩 `thumb` 铁证）**：`session-view` 的 `UserImages` 行 memo 键为 `(cx.base, id, pt, user_status_version, ..., prompt_extras_generation(), (store.media.version(), ...), ...)`，内联 base64 图片的 `Image` 解码完成或 GPU 上传完成都**不会** bump `store.media.version()`。行第一次在 `img.is_ready() == false` 时构建 `thumb`，缓存的是不带像素的 `tile.child(ring)` 分支；插桩证明随后 8 秒内 `thumb` **只被调用过一次**、`touch_rows()` 也不影响该键。并且 GPU-only `Image` 即使 `ready=true` 也可能长期 `is_resident() == false` 画不出纹理（调用公开 `Image::warm()` 后转为 resident 并常驻）。
- **A 修法（不改上游源码、不改 pin）**：新模块 `apps/desktop/src/timeline_images.rs` 在 `pi::poll` 中：
  1. 缓存最近最多 400 个图片附件候选（含用户 `user_files` 与工具 `files`，键带会话 transcript session 哈希防串会话），每拍轮转取 24 个调 `store.image_sized(f, 264.0)`（与缩略图相同的查询），对 `ready && !is_resident` 调 `img.warm()`（后台线程上传 GPU 纹理并在完成时唤醒 App）。
  2. 在 `(is_ready, is_resident)` 状态跃迁时（120ms 限速合并、支持 pending 补触发）递增 `State::image_rows_epoch`；在 `impl TimelineHost for State` 覆盖 `user_status_version` 返回该值——`user_status_version` 就在 `UserImages` `ver` 元组里，于是 `thumb` 会在图片真正可画时重跑并挂上 `pixels_fit`。单调递增不在切会话时清零，避免命中旧 memo 键。
- **B 修法（会话内找回丢失临时图）**：`pi-adapter` 新增惰性 `read_image_blocks_by_path`（先建 `toolCallId -> path` 的 `read` 调用索引，再把匹配到 image 块的 path 映射到 `&Value` 引用，**不预先解码 base64**）和 `recover_missing_path_images`（仅当某条独立图片路径行在 map 中命中时才解码对应 base64 生成 `Attachment`，去掉该路径行、清掉首尾空行；没找回图片的路径行和句中行内路径原样保留）。`apply::history` 在 `user_images_and_text` 后补充合并恢复出的图片再 `set_user_files`。
- **边界**：若老消息既没有内联图片、`/tmp` 文件又已删除、且会话里没有任何针对该路径的 `read` 工具结果，则无字节可恢复，保留路径文本作为如实回退。侧栏会话标题来自原始 JSONL 首行文本扫描（仍是路径开头），不属于气泡图片回显本身，未改。工具图沿用原有 `ToolImages` 行逻辑，本次覆盖的 `user_status_version` 主要作用于 `UserImages` 行。
- **测试教训**：给合成 `.jsonl` 重造 header 时自造 uuid/时间戳/entry id（`entry-1`）会被 Pi 1.11 以 `Session file is not a valid pi session` 退出码 1 拒绝；**必须保留原始首行 header 与原始 entry 的 `id`/`timestamp`，只改 `parentId` 串链**。另外 `grim -g` 截图后从该图裁剪子区域时坐标是图内相对坐标，不能再加一次窗口原点 `at`。
- **守卫**：`pi-adapter` 单测（惰性 map、恢复与路径清理、未匹配不动）、`apply` 单测 `history_recovers_deleted_clipboard_path_images_from_read_tool_results`、集成测试 `inline_history_image_decode_bumps_row_invalidation_epoch`（真 Runtime 驱动 `pi::poll` 直到 epoch 变化）、`timeline_images::batch_indices` 轮转测试；真 GPU 隔离窗口端到端把两类真实消息合成同一会话打开截图，两枚缩略图内部标准差分别达 `0.095` 和 `0.063`（原先纯灰仅 `0.0049`），肉眼确认两张图清晰显示且气泡无路径行。

### 210. 侧栏改版（Logo + 打开项目 + 项目右键菜单 + 去首页）与 CI checkout ref 花括号 typo
- **需求结论（用户拍板）**：侧栏顶部「新会话」改「打开项目」（复用 `project_ui::add_project`，快捷键 Ctrl+O 原本就是 `open_project`），保留顶部「导入会话…」；删掉左上角 `projects-chip` 下拉菜单（原功能全部迁走：添加项目→顶部打开项目、查看文件/移除项目→项目右键且支持非激活项目、项目列表切换→侧栏树本身）；左上角改为不可点的品牌 Logo + `pi-rune`；移除独立 welcome 首页，始终渲染会话 shell。
- **选项落地细节**：
  1. 项目行点击按选项 1 拆分：最左箭头+图标容器 `.key("project-toggle-{i}")` 只切 `collapsed_projects` 开合；项目名 `text.key("project-name-{i}").hit().on_press` 调 `switch_project` 切项目；右侧常驻小 `+`（`.key("project-new-{i}")`）调 `pi::new_session_in_project`；外层行不再绑 `.on_press` 只绑 `.on_secondary_press` 弹右键菜单（避免内外层 `on_press` 争抢）。
  2. `pi::new_session_in_project` **不能调 `switch_project`**：`switch_project` 内部 `check_dir` 会拒绝测试虚拟路径，且 `runtime::active_project` 优先读 `state.cwd` 而不是 `projects.active`。直接设置 `projects.touch`、`projects.active = Some(path)`、`state.cwd = Some(path)` 后调用 `new_session`（它用 `active_project` 取 cwd），草稿必落在目标项目。
  3. 右键「删除项目…」按用户选的语义 A：删除该项目会话目录里的 `.jsonl` 会话记录、**保留源码目录**（红色确认卡文案写明）。`delete_project_sessions` 在删除激活项目的会话前先 `new_session_in_project` 把当前会话切到无文件的新草稿，再复用 `delete_sessions`（会关闭空闲后台 runtime 并删除文件，仍在 busy 的跳过保护数据）。「移除项目…」走原 `ForgetProject`，非红色确认卡注明目录和会话文件保留。
  4. 无项目默认会话视图：删掉 `view()` 中 `projects.active.is_none() && supervisor.is_none()` 的 `welcome` 早退分支和 `welcome()` 函数，在 `panel_body` 的时间线位置按 `projects.active.is_none()` 渲染 `no_project_session_view`（π 标识 + `打开一个项目开始对话` + 按钮，底部 composer 常驻）。若用户在无项目时直接打字发送，`submit` 只置 `pick_project_for_prompt = true` 并在 `pi::poll` 里弹选目录框：选定项目后先备份/恢复 `composer`、`attachments`、`path_attachments`（因为 `add_project`/`switch_project` 会 restore 目标会话的草稿覆盖输入框）再调 `submit` 发出。`--scene home`（`FORCE_HOME`）自然落入此默认会话视图，无需改 main.rs。
  5. Logo 图标用 `include_bytes!("../assets/icon.png")` 内嵌字节经 `image_cache().load(...as_slice())` 解码并转一次 `Pixels::from_rgba` 缓存在 thread_local，打包安装后不受源码路径不存在影响。
- **场景与 CI 坑**：
  - Rune 场景函数在 `setup` 加载磁盘 `settings.json` 之前执行，此时 `state.prefs.language` 还是默认 English；场景里生成菜单要读 `settings::load(config_dir).language` 先 `i18n::apply` 才能预览到中文菜单。
  - Python 脚本里先算切片下标再做字符串替换插入文本，会改变字节长度导致下标切歪文件；任何插入后再切片必须**在最后重新计算 start/end**，或直接用 `git checkout --` 恢复后按正确顺序执行。
  - `.github/workflows/ci.yml` 的 checkout `ref` 曾写成 `${ env.OPENCODE_REF }`（单花括号+空格），被原样传给 git refspec 报 `fatal: invalid refspec` 退出 128（这也是 v0.0.15 CI 就失败的原因），改为 `${{ env.OPENCODE_REF }}`。
- **守卫**：单测 `project_action_rows_split_switch_create_forget_and_delete_semantics`、`all_project_menu_labels_translate_to_chinese`、`new_session_in_project_targets_requested_project_not_previous_active`、`session_files_in_dir_lists_only_jsonl_files`；集成测试更新旧 welcome/chip/new-session 断言，新增 `project_plus_button_creates_lazy_draft_in_that_project`、`project_row_option1_toggle_only_collapses_and_name_switches_project`；`--scene demo` / `--scene project-menu` / `--scene home` 截图肉眼核对 Logo、打开项目 Ctrl+O、中文右键菜单与无项目默认会话视图。

### 211. Release macOS ARM 因 GitHub 容量排队未获取 runner 被取消；MCP 超时硬期限与 ETXTBSY flake
- **Release `v0.0.16` 失败原因**：6 个平台构建中 linux-x64、linux-arm64、windows-x64、windows-arm64、macos-x64 **5 个全部成功**，`macos-arm64` 显示 `cancelled` 导致 `Publish GitHub Release` 跳过。API `jobs` 与 `check-runs/.../annotations` 查明：`runner_name` 为空、`steps: []`（一步没跑），官方注解为 `The job was not acquired by Runner of type hosted even after multiple attempts` 和 `Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times`——纯 GitHub macOS ARM 容量紧缺排队约 15 分钟未获取 runner 被自动取消，**不是代码编译失败**。处理：用 `gh run rerun <run-id> --failed` **只重跑失败/未获取的任务**，已成功 5 个平台直接复用原产物，无需整轮重编。
- **CI 反复失败的 MCP 测试（`probe_accepts_exit_code_one_...`）两个独立根因**：
  1. **临时脚本并行 ETXTBSY**：多线程测试进程中刚 `fs::write` 完的脚本文件执行 `spawn` 时，兄弟线程 fork 出的子进程在 exec 前短暂继承了它未关闭的写 fd，Linux 报 `Text file busy (os error 26)`。修法：spawn 循环遇到 `raw_os_error() == Some(26)` 时短睡 10ms 有限重试（最多 30 次），测试临时目录再叠加 `AtomicU64` 序号隔离。
  2. **硬超时被管道 EOF 架空（真实超时逻辑 bug）**：旧 `run_capped_child` 超时 kill 后直接 `.join()` 两个 `read_to_end` 读取线程；而 `sh -c "sleep 30 & wait"` 这类孙进程继承了 stdout/stderr 写端且只杀直接 shell 不会退时，管道一直没 EOF，`join()` 会阻塞几十秒，使硬超时失效（CI 上 `<5s` 断言偶发失败）。改成：
     - 读取线程分块读入 `Arc<Mutex<Vec<u8>>>` 并置 `AtomicBool` done 标记（读到字节立刻进共享缓冲，不等 EOF）；
     - 调用方用 `wait_readers_done` 按极短 grace（正常 400ms / 超时 250ms）轮询 done 标志后取快照返回，**永不 `.join()` 等 EOF**；
     - Unix spawn 设 `command.process_group(0)`，超时时 `kill_child_group` 先 `/bin/kill -KILL -<pgid>` 杀整组再 `child.kill()+wait()`，连孙进程一起清掉。
  - 顺带加测试覆盖：「孙进程持管道时超时返回 <4s」和「shell 已正常退出但后台孙进程持 stdout 时仍能拿到已输出的 `done` 且返回有界（<5s）」。
- **守卫**：新测试 `timeout_and_exit_do_not_wait_for_grandchild_holding_pipe` 与原 `probe_accepts...` 连续 8 轮并行运行全绿。

### 212. tmux 持久终端：detach 与 kill 边界、状态栏选项粒度、测试默认偏好导致系统 socket 会话泄漏
- **detach 本质**：客户端 PTY 里运行的只是 `tmux attach-session -t <name>` 客户端进程，`Pty::Drop` 杀掉本地 PTY 子进程只让 tmux server 里的 client 断开（`session_attached` 归零），shell 与内部服务继续活。先 `new-session -d -s <name> -x 120 -y 32` 同步创建再 `attach-session` 比 `new-session -A` 一步走更好控制尺寸与选项。
- **状态栏选项是 session 级**：在终端标签里再叠一条 tmux 绿底状态栏既丑又偷一行高度；用 `tmux set-option -t <name>:0 status off` 关**该会话**的 status（`set-option` 默认就是 session 选项，千万不要写 `set -g status off` 改用户全局 tmux 配置），同时 `history-limit 5000`。`Pty` spawn tmux 必须 `command.env_remove("TMUX")`，防止用户在 tmux 里启动客户端时 `attach-session` 报 `sessions should be nested with care`。
- **测试会话泄漏（实测踩到）**：`Prefs.terminal_persistent` 默认 `true`，若把 `TerminalTabs::ensure_started` 或快捷键测试里的 `new_tab` 默认改成走 tmux，跑 `cargo test` 会在**系统默认 tmux socket** 留下多个 `pirune-*` 会话且测试结束无人 kill。修法：`ensure_started` 保留纯本地非 tmux 默认给测试/普通调用；持久模式只经 `ensure_started_mode(..., state.prefs.terminal_persistent)` 由真实 UI `toggle`/`+` 调用，且单元测试用独立 session 名跑完显式 `kill-session` 清理。修完用「测试前后 `tmux list-sessions` diff 为空」验证零泄漏。
- **会话名白名单**：扩展工具和客户端只认 `pirune-` 前缀 + `[A-Za-z0-9_-]`（总长 ≤64），拒绝 `:`、`;`、空格等（tmux `-t` 支持 `session:window.pane` 目标语法，不校验会被拼窗口/窗格甚至当参数）；所有 tmux 调用走 argv 数组 + `execFileSync`（零 shell eval）。

### 213. Handoff 为什么不用扩展 `/handoff` 里的 `ctx.newSession`，而用客户端 RPC `NewSession`
- Pi 二进制里 `mode: "rpc"` 确实绑定了 `commandContextActions.newSession -> runtimeHost.newSession`（可用 Python 在二进制字节串里 `find` 定位 `case "new_session":` 和 `mode: "rpc"` 附近确认，比 `grep -E` 大正则扫描 120MB 二进制快且不会回溯卡死）。
- 但 RPC `prompt` 执行扩展斜杠命令时，返回给客户端的是 `{ command: "prompt", disposition: "command" }` 响应，而 `apply.rs` 清 transcript、重置 identity 并请求 `GetState`/`GetMessages` 的逻辑挂在 `tag == "new"` 的 `new_session` 响应上——扩展内部换会话不会触发那条清理，桌面会停在旧时间线。
- 因此桌面 `/handoff [focus]` 放在客户端 `command_for`/`submit` 拦截：发 `Command::NewSession { parent_session }`（tag `handoff-<n>`），等 `apply.rs` 收到 `tag == "handoff"` 的响应（pi 已换完会话，遵守 #88 顺序坑）后 `reset_session`、请求 `GetState`+`GetMessages` 并立即发 handoff kickoff `Prompt`；`new_session` 失败时清掉 `pending_handoff_kickoff` 不残留。`handoff_session` 里插入辅助函数注意别插到 `new_session` 文档注释与函数之间（会产生 `empty line after doc comment` clippy 告警）。
- 历史自查扩展的 `.jsonl` 直接解析要容忍最后一行写到一半的 JSON（逐行 `try JSON.parse` 跳过坏行）；`contextIdsFor` 按 `firstKeptEntryId` 在当前分支 `ordered` 列表中的位置区间保留（`firstKeptEntryId == compaction.id` 表示 retain-none），并用 `compactedOut` 明确标注给模型哪些命中已被压缩出上下文。

### 214. 插件卡片「回传会话」必须用 `chain_on_press` 并存插件回调；`ui.textInput` 的缓冲必须挂在 `State` 上
- `NodeArgs::on_press` 通过 psychoscript 的 `Press::attach` 挂 VM press handler（内部走 `script.around_write(s, Some(tx), ...)` 管理 VM 写周期）。直接在同一个 `El` 上再调 `.on_press(closure)` 会**覆盖**插件自己的 `onPress`。改用 `El::chain_on_press`（Rune 原生支持按顺序组合多个 press 闭包）：先 `a.on_press(el, "onPress")`，再对配置了 `reply`/`sendToSession` 的按钮链上 `move |s: &mut State, _tx: &mut Tx| { pi::send_prompt_text(s, msg) }`——只在真实点击（或聚焦按钮键盘激活）触发，插件代码本身拿不到后台发消息句柄。
- 若需在循环子元素上带不同数据调 JS 回调（`ui.tabs` 每个 tab、`ui.table` 每行），用 `a.press_later("onChange")` 拿 `Press` 再逐个 `p.attach(el, vec![("index", ...), ("value", ...)])`；要在已有闭包里直接调则用 `Press::run(s, tx, fields)`（内部同样走 `around_write`）。
- `text_input`/`field` 的 `.on_edit_opt` 签名是 `for<'a> Fn(&'a mut S) -> Option<&'a mut TextEdit>`，生命周期绑定在 `&mut S` 上——**从 `thread_local RefCell<HashMap>` 里借不出 `&mut TextEdit`** 返回给调用方。把缓冲放进 `State.plugin_inputs: HashMap<String, TextEdit>`，构建时把初始值推到线程局部 `INPUT_INITS` 队列，在 `pi::poll` 里 `sync_input_edits` 搬进 `State`（返回 `bool` 触发重绘；只在 `!edit.focused` 时用外部 `value` prop 覆盖缓冲，避免用户打字时光标被外部值打断），用 `.on_input_change` + `Press::run` 把最新 `value` 传给 `onChange`。

### 215. 直接复用上游 `DiffViewer::notes` 的接线约定与场景里的 `loaded_cwd` 清理坑
- 上游 `DiffViewer`（pin `e654298`）已内置：`NoteGutters` 画悬停 `+` 按钮、行号注释标记、`wrap_notes_row` 排布 `annotations` 返回的槽位（`--diffs-comment-bg` 底色）、overview 导航圆点（`commented_lines`）以及文本选区观察（调 `text_selection`）。宿主 `LineNotes` 的 `annotations` 只需返回**注释内容卡片 `Vec<El>`**，不要自己再调 `annotation_row` 包一层 gutter buffer。
- `pose_quiet` 默认 `false` 才能走注释检查（`decorate_notes_row` 开头 `if notes.pose_quiet(s, path) { return row_el; }` 会直接跳过）；`plus` 里参考上游逻辑用 `selected_range.filter(|r| r.contains(line, side)).unwrap_or(LineRange::line(line, side))`，这样先拖选多行再点 `+` 自动变成区间批注，普通文本复制选区（`text_selection`）不弹编辑器。在 annotation 编辑器里用 `.on_edit_opt` + `Option::map` 防闭包触发时草稿已被关闭而 `unwrap()` panic。
- 无头 `--scene` 测试 diff 弹窗时，场景函数在启动 `setup`/`poll` 前执行；若只设 `state.git_panel.diff` 不设 `state.git_panel.loaded_cwd`，第一次 `pi::poll` 检测到 `loaded_cwd != cwd` 会执行 `state.git_panel.diff = None` 把场景里的 diff 清掉，截图里只剩聊天页。场景里务必同步 `s.git_panel.loaded_cwd = s.cwd.clone()`。

### 216. 右栏 `field` 挤掉按钮与卡片文本不换行；版本快照存放位置与可逆回滚
- `field(&edit, BODY)` 本质是 `rune::text_input(edit, BODY)`，给它 `.w_full()` 放进横向 `row()` 再跟一个按钮兄弟节点时，输入框吃掉整行宽度把按钮推出可视区（截图里「新建」按钮消失、右边缘被截）。在横向 flex 行里用 `.w_full().shrink().min_w(0.0)` 让输入框可收缩，按钮自然留在行内。
- scroller 的 content 列里 `text("长句")` 默认按 max-content 单行排版，不自动换行就会超出卡片右边界：独立说明段落加 `.w_full().wrap()`，列表摘要行加 `.shrink().min_w(0.0).truncate_fade()`，弹窗里这种 1pt 差别用 `--scene` 无头 PNG 截图一眼就能看出来。
- 文档版本快照**不要**放进 `<project>/.pi-rune/docs/` 里（会出现在工作区文件树和 git untracked 里，甚至快照目录被当成文档扫进去）；存 `<config_dir>/doc-versions/<DefaultHasher(project+rel)>/<seq:06>.md` + `<seq:06>.json` 元数据，内容 hash 对比最新版本去重。回滚属于覆盖写操作，稳妥做法是回滚前先把当前磁盘内容 `snapshot(..., "回滚到 #N 前的自动备份")` 再原子替换，同时同步已打开 `FileView` 的 `edit` 与 `saved_text` 防 buffer 变脏冲突。

### 217. SSH 远端 `pi --mode rpc` 与本机 guard 扩展路径/沙箱解耦、host 防选项注入、交互式终端与 RPC 的 BatchMode 差异
- `guard::launch` 返回的 `-e ~/.config/pi-rune/extensions/...` 和 `--skill` 全是**本机**绝对路径，`sandbox::wrap` 包装的也是本机二进制。把 pi 子进程改为远端 `ssh` 时，若沿用这套 args 远端 `pi` 会因找不到本地扩展路径而报错；必须在本机 `trust::apply_launch_override` / `guard::launch` / `sandbox::wrap` 之前分流：用 `pi_supervisor::Config { program: "ssh", args: ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", host, remote_cmd], cwd: None }`（远端 `cd` 写在 remote_cmd 里，本地 supervisor 不需要也不应设置远端 cwd 作为本地 `current_dir`）。`cwd: None` 避免本机 `Command::current_dir` 去找远端路径。
- `remote_cmd` 是交给远端 shell 解析的**单个字符串参数**：`cd <quote_remote_dir> && exec <pi_cmd> '<arg1>' '<arg2>'`——`pi_cmd` 只允许安全字符白名单且不以 `-` 开头；cwd 用 POSIX 单引号转义（`'` → `'\''`），`~/` 前缀转成 `"$HOME/..."`（内部仍转义 `\` `$` `` ` `` `"`），不要把 `~` 包进单引号（远端 shell 不展开）。`pi_args` 每个参数分别 `sh_quote`。
- **`host` 也必须防 ssh 选项注入**：即便用 argv 数组不经 shell，若 `host` 是 `-oProxyCommand=touch /tmp/pwn`，`ssh` 会把它当成自己的命令行选项执行！`is_valid_host` 必须要求首字符为 ASCII 字母数字、只允许 `[A-Za-z0-9_.@-]`。
- **BatchMode 差异**：非交互式 RPC 会话必须 `BatchMode=yes`（管道无法回答密码提示，挂起会卡死启动），因此要求用户预配密钥登录；交互式 SSH 终端（`ssh -tt`）在 PTY 里跑，**不能加 `BatchMode=yes`**，让用户在终端标签里直接输密码/密钥口令。
- 项目右键菜单 `label` 是传给 `i18n::t` 的英文键（`project_ui` 测试断言 `t(label) != label` 保证已中文化）：新增菜单项要写英文 key 并在 `i18n.rs` 表里加中文映射，直接写中文文案会触发该测试失败。

### 218. 远端会话浏览切换：远端 shell 列表脚本、截断 JSON 解析兜底、`switch_session` 的 `cancelled` 与本地/远端路由
- **验证扩展不能只做 Node mock**：Node mock `pi.registerTool` 只证明 JS 逻辑对，不会过 Pi 真正的 JSON Schema 注册校验，也不会触发 `mode: "rpc"` 扩展宿主绑定。直接 spawn 真实 `pi --mode rpc --session-dir <临时目录> -e ...` 发 `get_state`/`new_session`，收集非 response 事件确认没有 `extension_error`，并保证结束时 `terminate` 干净回收（临时 `--session-dir` 不碰用户真实 `~/.pi/agent`）。同理 RPC `switch_session` 的返回结构实测为 `{"command":"switch_session","success":true,"data":{"cancelled":false}}`（先用 Python 临时目录实测再写解析分支）。
- **远端列 `.jsonl` 的跨平台 POSIX 做法**：远端目录写死 `$HOME/.pi/agent/sessions` 常量字符串（零用户输入插值），不要依赖 GNU `find -printf`（macOS 远端 BSD `find` 没有 `-printf`）。Pi 会话文件名以 `YYYY-MM-DDTHH-mm-ss-…Z_` 开头，本身 ISO 字典序即时间序：`find "$d" -type f -name '*.jsonl' | sort -r | head -n 80` 直接拿最新一批，再 `head -n 1` 取完整 session header JSON、`grep -m 1 '"role":"user"' | cut -c 1-800` 取首句预览，`printf '%s\t%s\t%s\n'` 本地用 `splitn(3, '\t')` 解析（预览里含 tab 也不会串列）。本地侧通过 `timeout 20 ssh -T -o BatchMode=yes -o ConnectTimeout=6 ...` 带硬超时，并放到后台线程 + `mpsc` 在 `pi::poll` 收割，绝不卡 UI 帧。
- **截断 JSON 不能直接 `serde_json::from_str`**：`cut -c 1-800` 截断后的用户消息行是残缺 JSON，必须解析失败时走 `"text":"` 子串定位 + 转义感知字符扫描（处理 `\"`/`\\`/`\n` 并在未转义 `"` 停止）的兜底提取，保证长首句预览不丢。
- **`switch_session` 响应要检查 `data.cancelled`**：上游 `apply.rs` 原有 `Some("new")` 分支没有读 `data.cancelled` 就直接 `reset_session`（仅 `!response.success` 被提前拦截）；新加的 `swrem` 分支显式检查 `data.cancelled == true` 时保留旧 transcript（有单测 `switch_remote_session_respects_cancelled_flag` 把守）。响应 id 里第一个 `-` 之前就是 tag（`apply.rs` 用 `split_once('-')`），所以 tag 前缀本身不要含连字符（用 `swrem-1`）。
- **本地 `.jsonl` 与远端 `.jsonl` 不能混喂同一个 pi**：绑定 SSH 的项目侧栏里仍可能列着以前本机的 `.jsonl` 文件。规则定为 `should_spawn_remote(resume)`：`resume` 为 None（新草稿）或路径在本机不存在（远端 `.jsonl` 路径）时走 SSH，且远端分支把 `resume` 作为 `--session` 参数一并 `sh_quote` 发给远端 `pi`；`resume` 对应的文件本机真实存在时走本机 `pi` 加 `--session` 恢复。切远端历史会话按钮通过 RPC `SwitchSession` 发给远端 pi 子进程。
- **Hyprland 新 `dispatch` 语法**：本机 Omarchy/Hyprland 的 `hyprctl dispatch focuswindow ...` 已被 Lua `hl.dispatch` 包装接管，带空格/逗号参数的旧写法可能报 Lua `')' expected`；多窗口置顶遮挡时不要猜 `hl.dsp` 表方法名，无头 `--scene --snap` 场景截图更稳定。

### 219. 内置远程访问 Web 服务（`--serve` + Settings 开关）：无新依赖 HTTP/SSE、Cookie 与 `#token=` 配对、测试隔离
- **选型不引 WebSocket 重依赖**：仓库刻意不引 `tungstenite`/`axum` 全家桶，用纯 `std::net::TcpListener`（非阻塞 accept + 30ms 轮询 `AtomicBool` 停止位，停服后 `join` 线程毫秒级退出）+ 每请求一线程即可稳定跑局域网单用户。服务端推送用 **SSE**，POST 发命令/回复；浏览器 `EventSource` 不能自定义 `Authorization` 头，因此登录走 `POST /api/login` 校验令牌后下发 `Set-Cookie: pw_token=…; HttpOnly; SameSite=Strict`（严格 SameSite + 不写 CORS 头防跨站 CSRF），同时兼容 `Authorization: Bearer` 和 `?token=` 兜底。`write_response` 的 `extra` 参数已按 `(Key, Value)` 拼接，调用方只传 `("Set-Cookie", "pw_token=…")`，别再在 value 里带一次 `Set-Cookie:` 前缀。
- **配对链接用 URL fragment `#token=`**：像 OpenCode `pair` 一样给完整 `http://IP:端口/#token=…` 链接，片段不会发给 HTTP 服务器也不进 Referer 日志；页面加载 JS 拿到后用 fragment 调 `/api/login` 换 Cookie，再 `history.replaceState` 抹掉地址栏哈希。实测 Chromium 无头截图注意不要用 `--virtual-time-budget` 等常开 SSE 页面（虚拟时间在 SSE 流挂起时不推进），直接用 Playwright `page.goto` + `waitForSelector('#perm.show')`。
- **Web 会话是独立 `pi` 子进程而非劫持桌面会话**：每个 Web 会话由 `pi-supervisor` 拉起自己的 `pi --mode rpc`（沿用 `guard::launch` 参数和 `sandbox::wrap`），避免与桌面 GUI 抢同一个 JSONL 或内存状态；pump 线程每 35ms `poll`+`drain` 把 `Record` 转成 JSON（`Event.raw()` 直传、`UiRequest` 展平成手机易渲染字段、忽略非对话框 `setStatus` 等噪声），进 400 帧环形历史 + SSE 订阅广播。SSE 新连接建立先同步塞快照入本连接 `mpsc` 再注册 sender（锁内顺序保证不重不漏），随后主动发一次 `GetMessages` 让客户端拿到权威全量消息。Web 端回复权限后服务端额外广播 `{type:"web_ui_resolved", id}`，所有标签页同步收起该卡。
- **手机端权限标题也要解 `pi-rune:permission:v1` 标记**：guard 的 `select.title` 是「问题 + `pi-rune:permission:v1` + JSON payload」，直接显示会把原始 JSON 糊进标题（截图实测）。页面侧 split 解析出标题与 `command`/`path` 等宽代码块、`outside`/`sensitive` 徽标；选项里含「拒绝」时不重复显示「取消」按钮。
- **测试隔离**：① 共享全局 `SERVER` 的单测必须加互斥锁串行，否则两个测试并行 `start_server`/`stop_server` 互相杀服（踩过一次 `listener closed` 偶发失败）；② 测 UI 开关 `set_gui_enabled` 会调 `save_prefs`，测试必须用线程本地 `projects::set_config_dir_override(Some(tmp))` 指到临时目录并设 `remote_port = 0`（随机端口防冲突），结束清空 override；③ 验证「端口已释放」断言「同一端口能立刻重新 bind 成功」，不要断言瞬时 `TcpStream::connect` 失败（内核 backlog/TIME_WAIT 时序不稳定）。`Prefs` 手工 `load`/`to_json`/两处 `Default` 字面量新增字段时四处都要同步。
- **进程回收**：服务端停服或子会话 close 时显式 `Supervisor::shutdown()`（关 stdin）+ `Drop` 兜底 kill；实测服务端停止后远程 `pi` 子进程均正常退出无孤儿。本机清理残留测试进程的脚本只能按 `/proc/<pid>/exe` 可执行名匹配，绝不能用包含源码字符串的 bash 命令行自匹配（脚本把自己杀掉 exit 143）。

### 220. Cloudflare 临时/命名隧道内置集成与设置内置操作手册的实测要点
- **GitHub Release 直连 `curl` 卡住用 `gh release download`**：本机 `curl` 跟 `github.com/.../releases/latest/download/cloudflared-linux-amd64` 重定向到 S3 时 180s 超时未下完，而 `https_proxy` + `gh release download --repo cloudflare/cloudflared --pattern <pkg>` 几秒下完（40MB）。模块自动下载逻辑改为：优先 `gh release download`，失败再回退 `curl -fL --max-time 240`，代理优先取环境变量 `https_proxy`，否则探测 `127.0.0.1:7897` 端口实际在监听才用它。下载到临时目录后先跑 `--version` 校验可执行再 `rename` 原子落盘，免 sudo 放 `<config>/bin/cloudflared`。
- **cloudflared 参数细节（2026.12.2 实测）**：快速隧道 `cloudflared tunnel --no-autoupdate --protocol http2 --url http://127.0.0.1:<port>`（`--protocol` 不在精简 help 里但实测有效，HTTP/2 TCP 443 对国内/防火墙网络比默认 QUIC 更稳）。临时域名 `https://<word>-<word>….trycloudflare.com` 打印在 **stderr** 的表格分隔行里（格式 `INF |  https://….trycloudflare.com  |`），stdout/stderr 都要起读取线程防管道写满阻塞。命名隧道 `cloudflared tunnel --no-autoupdate run` 配环境变量 `TUNNEL_TOKEN`（`run --help` 确认 `--token value [$TUNNEL_TOKEN]`），用环境变量而不是 `--token` argv 参数可避免 `ps` 进程列表泄露 Token。cloudflared 输出日志里可能含敏感请求头 debug 信息，默认 `info` 级别即可。
- **`#![forbid(unsafe_code)]` 禁止测试里 `std::env::set_var`**：Rust 2024 把 `set_var` 设为 `unsafe`，crate 禁止 unsafe 代码时改 PATH 测试编译直接报 `usage of an unsafe block`。改用模块内 `#[cfg(test)]` 的静态 `TEST_BIN_OVERRIDE` 指定假 `cloudflared` 脚本路径（配互斥锁串行），不污染进程环境。
- **公网隧道无需在本机检查 Host 白名单**：pi-rune 的 `remote_web` 服务端不校验 `Host` 头，因此 `trycloudflare.com` 或任何自有域名反代进来都能直接用（区别于 Pi Roam 要配置 public address）。只要注意 Cloudflare Public Hostname 的 `service: http://127.0.0.1:<port>` 端口必须与 pi-rune 远程监听端口一致（改端口是最常见 502 原因）。
- **真实公网测试用 `#[ignore]` 手动跑，不进默认 `cargo test`**：避免离线 CI 环境因 Cloudflare 网络抖动挂掉。本次实测 `cargo test --lib live_cloudflared_quick… -- --ignored`：模块真实拉起快速隧道拿到公网域名，`curl https://<域名>/api/health` 公网返回 200，随后停隧道并关本地服务，全流程约 10s。
- **挂在 `pi::poll` 里的辅助函数不能无条件改 state 并返回 `true`**：曾把输入框懒同步 `if !state.remote_cf_synced { …; changed = true; }` 无条件下放在 `pi::poll`，导致 `State::default()` 首次 `pi::poll` 从返回 false 变成 true，把老测试 `notices_expire_after_the_configured_duration`（断言空闲首拍 `poll` 为 false）打挂。正确做法是先判断页面可见（`settings_page == Some(Page::Security)`），不可见直接 `return false`，既不影响空闲帧也不干扰现有 poll 测试。
- **场景里 `Prefs` 字段仍会被 setup 重读磁盘覆盖**：测内置展开文档时把展开开关放 `State.remote_docs_open`（非 `Prefs`）才不会被重置；验证运行中的隧道状态栏按钮用真实非临时 config 路径单测/实机检查（临时 `XDG_CONFIG_HOME` 会让 `config_dir()/bin/cloudflared` 也指向空临时目录，从而误判「未安装」）。

### 221. 全平台（Win / macOS / Linux）兼容审计：远端下载资产矩阵、本地 `timeout` 命令不是跨平台的、菜单能力门控
- **`cloudflared` 官方 Release 资产格式按 OS 不同**：Linux 是裸二进制 `cloudflared-linux-amd64` / `cloudflared-linux-arm64` / `cloudflared-linux-arm`；Windows 是 `cloudflared-windows-amd64.exe`（官方无 arm64 exe，Win ARM 用 amd64 内置仿真），下载目标文件名必须带 `.exe`（用 `std::env::consts::EXE_SUFFIX` 拼 `cloudflared{EXE_SUFFIX}`）；macOS 是 `.tgz` 压缩包 `cloudflared-darwin-amd64.tgz` / `cloudflared-darwin-arm64.tgz`，不能直接 `rename` 成可执行文件——下载后要用系统自带 `tar -xzf` 解压到 `unpacked` 子目录再递归找内部 `cloudflared` 二进制、设权限并跑 `--version` 校验后再 `rename`。资产映射写成纯函数 `asset_for(os, arch)` 便于全组合离线单测。macOS 可顺手 `xattr -d com.apple.quarantine`（容错忽略非零退出）。
- **GNU `timeout` 命令在 macOS / Windows 默认不存在**：之前 M6 `fetch_remote_sessions` 本地调用 `timeout 20 ssh ...` 在 Linux 正常，但 macOS/Windows 会直接报启动失败。跨平台超时改为纯 Rust `run_with_timeout`：`Command` stdout/stderr 分别起线程读取到 `Arc<Mutex<Vec<u8>>>`，`try_wait` 循环 + 截止后 `child.kill()/wait()`，读线程用 300ms 有界 grace 轮询 `done` 标志而不阻塞 join 等 EOF（防孙进程持管道——同 pitfalls #211 的原则）。单测覆盖快速命令捕获输出与 30s 睡眠命令在 250ms 超时内及时返回。
- **tmux 在 Windows 原生不可用要「静默降级 + 不展示假入口」**：核心 `TerminalTabs::new_tab_mode` 已有 `persistent && tmux::available()` 回退普通 PTY；终端右键的「Attach persistent terminal…」「New persistent terminal (tmux)」也应包在 `if crate::tmux::available()` 里，避免 Windows 无 tmux 用户点了只开出普通 shell 的假持久终端。`pi-rune-term.js` 捕获 `ENOENT` 给模型返回明确英文说明（提示宿主缺 tmux、建议改用普通 bash 工具）。
- **本机交叉 `cargo check --target x86_64-pc-windows-gnu` 的边界**：target 的 rust-std 虽已通过 rustup 安装，但依赖 `cc-rs` 在 build script 阶段就需要 `x86_64-w64-mingw32-gcc` 交叉 C 编译器，未装 mingw 时检查在依赖构建脚本阶段停止（并非本仓代码报错）。验收 Windows 相关代码应用「新模块 cfg 审计（所有 Unix 专属 `PermissionsExt`/`sh` 只在 `#[cfg(unix)]` 块内）+ 纯函数矩阵单测」，如实报告未完成的交叉编译验证，不伪造交叉编译通过结论。

### 222. 跨模块共享全局服务/隧道单例的测试锁与对话内实时开关边界
- **同一 crate 内不同模块的全局单例需要共享测试锁**：`remote_web` 测试原先只用本模块的 `test_lock` 保护 `remote_web::SERVER`，而 `cf_tunnel` 的假隧道测试用自己的锁保护 `cf_tunnel::MGR`。后来 `remote_web` 的对话开关测试（`/remote off`）内部也会调用 `cf_tunnel::stop_tunnel()`，跨模块并行跑时把另一个测试正在管理的假 cloudflared 子进程杀掉，导致单跑全过、全量并行偶发失败。修法：在 `remote_web.rs` 提供 `#[cfg(test)] pub(crate) fn global_server_test_lock()`，所有会读写全局 `remote_web::SERVER` 或 `cf_tunnel::MGR` 的测试（包括 `#[ignore]` 的真实公网测试）统一拿这一把锁。
- **对话内一键开启的 bind 策略与 `/remote` 不依赖 `Tx`**：表头左键或 `/remote` 开启时若当前 bind 是 loopback 会切为 `0.0.0.0` 以便手机直接连（显式用户点击授权），而设置页顶部开关仍尊重用户在设置里手动选的 bind；`/remote` 在 `pi::submit` 中没有 `rune::Tx`，因此子命令只做启停/公网隧道并弹 `note_said` 提示，需要「复制到剪贴板」的动作放在有 `tx` 的右键菜单与命令面板 `Action` 中完成。
- **推送 main 与发布的边界**：本仓库 `release.yml` 的 `main` push 仅在 Cargo 清单或 `release.yml` 变更时跑 warm 缓存预热，发布任务带 `if: github.ref_type == 'tag' || workflow_dispatch`；普通代码与文档 commit 推 main 不会误发 Release。

### 223. 上下文/缓存命中率/金额计算的口径核对：Pi `input` 不含缓存、`totalTokens` 四元求和、压缩后 `null` 不是 0%、`history()` 漏设 `stopReason` 标记
- **Pi 1.11 `usage` 字段口径（用真实 `.jsonl` 的 `totalTokens` 验证）**：`input` 只是非缓存输入 token（不含 `cacheRead`/`cacheWrite`），`totalTokens = input + output + cacheRead + cacheWrite`（如 `9438 + 276 + 512 = 10226`）。因此缓存命中率分母 `input + cacheRead + cacheWrite` 是对的（与 Pi TUI 的 `latestPromptTokens` 和 OpenCode context 插件 `lastIn+lastRead+lastWrite` 一致），**不会重复计入缓存**。同理 `reasoning` 已含在 `output` 中不能再加一遍。
- **上下文用量用 `get_session_stats.contextUsage` 而非自行累加消息**：Pi `getContextUsage()` 用 `estimateProjectedContextTokens(buildSessionProjection(), branch)`（上次有效 assistant usage + 其后 trailing 消息估算，且考虑 `context_edit`/`compaction` 失效点），这就是 Pi TUI 底栏和自动压缩阈值（`shouldCompact: tokens > window - reserve`）用的同一个值。刚压缩完且尚无新 assistant usage 时 Pi 明确返回 `{ tokens: null, contextWindow, percent: null }`（Pi TUI 显示 `"?"`）——客户端若把 `null` 回退到旧 `identity.context_percent` 再兜底 `0.0`，会画成误导性的 `0%` 蓝条，应该显示 `?/窗口` 且条为空态。
- **`cost` 与 `session_stats.tokens` 是「全 session 文件条目累计」而非仅当前分支**：Pi `getSessionStats()` 遍历 `sessionManager.getEntries()`（含已切走的旧分支、compaction/branch summary、toolResult 嵌套模型 usage 和 `type:"usage"` 条目）累加 `usage.cost.total`。作为「本会话文件累计账单」准确，但用户切分支（`/tree`/fork 后）不要以为金额会随分支上下文变小；客户端直接用 `identity.cost`（来自 stats 响应）没有重复累加本地 `assistant.cost`。
- **历史重建 `apply::history` 曾漏掉 `step_outcome`**：实时 `message_end` 会 `assistant.set_error(step_outcome.0)` 和 `set_failure(.1)`，而 `history()` 只设 `tokens`/`cost` 不设 error/failure，导致重载历史后 `Assistant.has_error()`/`failure()` 全为 false（中断标记也丢），连带按 `has_error` 过滤无效命中率步骤失效。补齐 `history()` 的 `step_outcome` 调用使重载与实时一致，命中率过滤（跳过 aborted/error 残缺 usage）才真正生效。

### 224. 状态条「命中率总是 100% 且与弹窗不符」根因：单轮 vs 全程均值口径分裂 + `{:.0}` 整数进位
- **真实案例（Kimi K3.2 Flash / magpie）**：agent 工具循环后段的每个 step 只新增几千未缓存 `input`、携带几十万缓存 `cacheRead`（实测真实 `.jsonl` 单轮 `in=4066 cr=694133 -> 99.42%`、`in=2895 cr=716899 -> 99.60%`）。状态条原先用「最后一条助手消息单轮命中率」并做 `{:.0}` **整数格式化**（`99.6% -> 100%`），于是几乎一直显示 `100%`；而用量弹窗 `Prompt cache hit` 显示的是 `session_stats.tokens` **全会话平均命中率并保留两位小数**（`cacheRead/(input+cacheRead+cacheWrite)`，被早期冷启动/未命中轮拉低到如 `97.77%` 或 `90.60%`），两者口径与精度都不同，用户必然觉得矛盾。
- **修法（单一数据源、单一精度）**：抽出共享纯函数 `usage::session_cache_hit_pct(state)`（读 `session_stats.tokens` 的 `cacheRead/(input+cacheRead+cacheWrite)`），弹窗的 `cache_hit` 与底部状态条都调它，且统一 `"{:.2}%"` 两位小数格式——**结构性保证两者永远精确一致到 0.01%**，不可能再各算各的。单轮命中率不丢弃，放进状态条 tooltip（同时展示「会话平均命中率（与弹窗一致）」和「上一轮单轮命中率」）便于诊断缓存失效；仅在 `session_stats` 尚未加载的极早期回退单轮值且 tooltip 说明。
- **测试锚点**：用真实量级参数（`input=2_512_006, cacheRead=109_995_727 -> 97.77%`）单测断言 `context_meter_values` 的命中率文本等于 `format!("命中 {session_cache_hit_pct:.2}%")`，并在场景里同时打开用量弹窗截图核对「90.60%」与「90.60%」同框一致。

### 225. `.gitignore` 里 `*.html` 把 `include_str!` 内嵌页面静默漏出 git，本机全绿而 CI 全平台编译失败
- **现象**：`remote_web.rs` 用 `include_str!("../web/remote.html")` 内嵌手机页面。本机文件存在于磁盘上，测试、`cargo build` 全过；commit 时 `git add apps/desktop/src apps/desktop/web ...` 因为 `.gitignore` 第 3 行 `*.html` 把 `remote.html` 忽略而**静默跳过**（`git status` 也不显示 `??`，`git add` 多路径时不报错），导致该 commit 在 CI 干净检出里根本没有这个文件，`include_str!` 编译报 `couldn't read ... No such file or directory`，tag 发布的 6 个平台同时挂。
- **修法**：页面放到 `apps/desktop/src/remote_web_page.html`，并在 `.gitignore` 紧跟 `*.html` 后加精确例外 `!apps/desktop/src/remote_web_page.html`，提交后必须 `git ls-files --error-unmatch <文件>` 确认已被跟踪（不要只看 `cargo build` 成功）。
- **教训**：任何用 `include_str!` / `include_bytes!` 引用的仓库内文件（尤其 `.html`、`.png`、`.psbc` 等可能被忽略规则的扩展名），提交前用 `git ls-files --error-unmatch` 或 `git check-ignore` 验证已入库；移动 tag 重发时确认上一个失败 tag 的 `Publish GitHub Release` 是 `skipped`（没建出半成品 Release）再 `git tag -f` + `push --force`。

### 226. 手机网页四项体验补齐（历史自动加载、`/` 与 `@` 补全、图片显示与发送）的实现细节
- **进页面空白是因为只认活动 Web 会话**：初版 `boot()` 只看 `ov.sessions`（内存里已由 Web 打开过的会话），首次打开为空数组所以停在「未打开会话」。现按 `localStorage` 活动会话 → `activeDesktop`（桌面当前会话，经 `pi::poll` 的 `sync_desktop_hint` 同步到 `Shared`）→ 该项目最新 `.jsonl` 的顺序自动 `POST /api/sessions`（`--session` 恢复）打开，并展示加载提示直到首个 `get_messages` 返回。
- **CLI `--serve` 没有 GUI `pi::poll`**：`sync_desktop_hint` 只在桌面 GUI 内跑，独立 `--serve` 下 `activeDesktop` 为 `null` 属于正常情况（自动回退到最近 `.jsonl`）。测试时若要把真实 `.jsonl` 拷进临时目录，注意 Pi **懒落盘**：只 `new_session` 或 `set_session_name` 都未必立即写文件，复制一份已有真实 `.jsonl` 最稳妥。
- **文件补全列表的性能与安全**：浏览器 `encodeURIComponent` 传 `cwd`/`q`，后端手写 `url_decode` 处理 `%XX` UTF-8 字节（含中文目录）；用 `ignore::WalkBuilder` 遵守 `.gitignore` 并 `filter_entry` 在遍历阶段就剪掉 `.git`/`node_modules`/`target`/`dist` 等目录，上限 25000 文件、8 秒缓存按目录隔离，避免每次敲 `@` 都扫盘。路径拼接插入用纯 DOM `textContent` 构建，拒绝任何 `innerHTML` 拼接模型/文件名内容。
- **图片显示与发送格式**：Pi 图片块和 `ImageContent` 都是 `{ "type": "image", "data": "<base64>", "mimeType": "image/..." }`（`type: "image"` 字段漏掉会被 serde 拒绝！）。上传时前端 canvas 压缩至 ≤1568px JPEG（GIF 保留原 dataURL），避免手机原图几 MB 撑爆请求；`renderMessages` 用长度+时间戳签名跳过无变化刷新，防止节流拉取 `get_messages` 时每 600ms 重建 DOM 导致图片闪烁和 `<details>` 收起。

### 227. 网页端视觉对齐客户端与嵌套工具卡懒渲染细节
- **助手回复不要包大灰框**：客户端助手回复是直接排在底色上的正文（用户气泡才右对齐卡片），工具调用从文本流里拆成独立可折叠行。重构渲染时保留了 open 状态集合（按 `data-tid` 记录用户展开的卡）以防 600ms 节流重绘把用户刚展开的工具输出收起——重开后调用挂在 `El._fillResult` 上的闭包回填输出（或交给 toggle 事件触发，避免既手动调又触发 toggle 造成重复填充，`resultFilled` 布尔位保证幂等）。
- **DOM 语法高亮防 XSS**：代码高亮只用 `RegExp` 命名分组匹配后用 `createElement('span')` + `textContent` 建 DOM，绝不把含代码原文的高亮 HTML 字符串赋给 `innerHTML`（代码里含 `<script>` 也不会执行）。链接仅允许 `https?://` 正则命中并设 `rel="noopener noreferrer"`。
- **替换多函数块后检查遗留引用参数**：上一轮重构删除了 `consumed` 变量但调用处 `toolCard(..., consumed)` 忘了改，JS `node --check`（只做语法检查）**抓不到运行期 `ReferenceError`**，页面一半消息后中断渲染——必须靠 Playwright 断言完整尾条文本 + `pageerror` 监听为 0 才能兜住这类错误。浏览器默认请求 `/favicon.ico` 会刷 404 console 噪声，后端直接返回 `204` 空响应即可消除。

### 228. Markdown 代码围栏误判吞段与工具步骤合并成「已运行 N 条命令」
- **全局正则 ```` ```([^\n`]*)\n([\s\S]*?)(?:```|$) ```` 会误吞正文**：模型在正文里提到 `` `~~~` `` 或 `` ```` ``` ```` `` 围栏字样、或用 `~~~` 包着含反引号的内容时，非严格行首匹配会把后面的标题、`**加粗**`、列表全吞进一个以 `影响 markdown 格式` 为语言名的代码卡，而真正的 ` ```sh ` 反而掉到代码卡外只剩 `sh` 文字。修法：改成**逐行状态机**（参考 CommonMark）：开启行必须 `^ {0,3}(\\`{3,}|~{3,})` 且反引号围栏 info 不能含反引号；关闭行必须同字符且长度 ≥ 开启长度且后面只有空白。内嵌代码支持多反引号 `` (`+)([\\s\\S]*?)\\1(?!`) `` 才能渲染 `` ```` ``` ```` ``。
- **跨 assistant step 合并连续工具调用**：`session.messages`（`get_messages` 返回的是上下文投影后的消息数组，含 `usage`）里工具循环是多个 `assistant(thinking+toolCall)` 与 `toolResult` 交替排列，逐条渲染会产生十几个工具框和重复模型小标签。按 `user` 切回合、回合内把相邻的 `thinking`/`toolCall` 合并成一个 `<details class="tool-group">`「已运行 N 条命令」（默认收起），文本块（最终答案）放在组后按行渲染；展开状态按 `data-gkey` 跨节流刷新保留。
- **回合脚注口径对齐客户端**：tokens 用最后一条助手 `usage.totalTokens`（千分位），金额用本回合所有助手 step 的 `usage.cost.total` **累加**后保留 4 位小数（`$0.0631`），配「复制回复」小按钮。代码卡用 26px 细顶栏（语言在左、「复制」在右）而不是悬浮按钮压代码字，并用 `getBoundingClientRect` 断言 `btn.bottom <= pre.top` 防遮挡回归。

### 229. 桌面会话与 Web 会话实时互通：共享同一 supervisor 的「事件扇出 + 命令回传」而非双进程读同一文件
- **为什么不能让两个进程写同一 `.jsonl`**：两个独立 `pi` 子进程内存消息列表各自独立，外部追加 JSONL 不会重载内存（且各以旧 leaf 为 parent 分叉）。简单地把同一 `supervisor.drain()` 分给两个消费者更不行——会互相抢走响应帧。
- **正确架构（单 owner 多订阅）**：桌面 GUI 的 `pi::poll`/`poll_agent` 仍是 `supervisor` 的唯一消费者；在 `for record in records { apply(...) }` 前加 `broadcast_live_record(&record)` 把记录扇出给 `LIVE` SSE 订阅列表（`LIVE_COUNT` 原子计数为 0 时零锁开销，直接返回）。Web 端 `desktop-live` 会话不创建 `WebSession` 子进程，HTTP `/command` 与 `/reply` 只把 `LiveCmd` 推入 `mpsc` 命令队列，由 GUI 线程在 `pi::poll` 里调 `pump_live_bridge` 写进**桌面自己的 `state.supervisor`**。网页发 prompt 到桌面草稿（无 supervisor）时走 `pi::send_prompt_text` 让桌面自己拉起子进程。
- **广播用的查询 tag 不能触发桌面状态覆盖**：桥接为网页补发 `GetMessages`/`GetState` 时必须用专用 tag（`livemsg`、`livestate`、`web_live`）——`apply.rs` 只认精确 tag `"messages"`/`"state"` 去替换桌面 transcript 或重置 `history_pending`，若复用 `"messages"` 可能在非流式 `history_pending=true` 时重刷桌面或改状态。同时网页端 `requestMessages` 的 tag 也改成 `webmsg`，只靠 `rec.command === 'get_messages'` 匹配响应（不依赖 request id）。
- **权限弹窗互相同步关闭**：桌面点按钮在 `dialog::take_answer` 里广播 `web_ui_resolved`（所有调用方含 Esc/取消都走 `take_answer`）；网页回复走 `pump_live_bridge` 时除了 `sup.reply_ui` 还必须调 `dialog::dismiss_by_id` 把桌面打开的同 id `state.dialog` 清掉（并从 `pending_dialogs` 移除同 id 防后排复活），且不能二次 `reply_ui`（`dismiss_by_id` 只清状态不写响应）。SSE 新连接连上时发 `LiveCmd::Sync` 让 GUI 主动把当前 `state.dialog` 重播一遍给新订阅者，手机中途打开也能看到正弹着的权限卡。
- **停服即时唤醒**：`handle_live_sse` 在 `recv_timeout(15s)` 内阻塞，若 `stop_server` 只置停止标志，SSE worker 最长要等 15 秒才退出；停服时先 `broadcast_live({"type":"web_server_stopping"})` 立即唤醒所有 SSE 循环跳出（集成测试从 15.5s 降到亚秒）。

### 230. 远程 Web 防劫持与防本地被控的安全加固（CSP、防点击劫持、Host/Origin 校验、限速与命令白名单）
- **内联 `<script>` 与严格 CSP 冲突**：要开 `script-src 'self'`（禁止任何内联脚本注入执行）就必须把页面 `<script>`/`<style>` 拆成外置 `remote_web_page.js`/`remote_web_page.css` 由 `/app.js`/`/app.css` 提供，并在写盘后立即 `git add` 加 `git ls-files` 校验入库（见 #225）。`style-src` 保留 `'unsafe-inline'` 只是允许元素 `style="..."` 属性（不涉及脚本执行）。JSON API 响应统一加 `Content-Security-Policy: default-src 'none'`，HTML 加 `frame-ancestors 'none'` 与 `X-Frame-Options: DENY`（防权限按钮被透明 iframe 点击劫持）。
- **Host 白名单别把合法自建隧道误杀**：Host 校验允许 loopback、`local_ips`（服务器启动时枚举缓存一次，避免每请求 spawn `ip` 子进程）、`*.trycloudflare.com`、`cf_tunnel::status().public_base`、`prefs.remote_cf_domain` 和环境变量 `PI_RUNE_REMOTE_HOSTS`。用户若自己在终端跑命名隧道而不点内置启动按钮，需要设置页「保存白名单」按钮只把域名写进 `prefs.remote_cf_domain`（不启动内置隧道）才能过 Host 白名单。
- **Origin 校验模型**：浏览器的跨站 fetch/form POST 必带 `Origin`（且 `null` 来源如沙箱 iframe 必须拒绝）；非浏览器客户端（curl/Termux 脚本）不带 `Origin` 放行（它们本就没有浏览器同源策略，仍需有效令牌/Bearer）。同源判定优先比较 `Origin` authority 与 `Host` 头完全相等，再退到 `host_is_allowed` 兼容反代改端口。
- **限速状态测试隔离**：`login_guard` 放在每次 `start_server` 新建的 `Shared` 实例里而不是全局静态，避免前一个测试触发的 60s IP 锁定污染后一个测试（锁定期内连正确密码也拦是预期行为，测试要验证别的分支需重启干净 server 实例）。

### 231. 手机端防劫持：CSP 挡不住 HTTP 同源篡改，点击劫持要按「失误偏向拒绝」设计
- **CSP `script-src 'self'` 防不了 HTTP 中间人改 `/app.js`**：CSP 只限制脚本来源不能是别的域，公共 Wi-Fi 下攻击者若劫持明文 HTTP 响应把 `/app.js` 替换成恶意脚本，该脚本属于同源 `'self'`，CSP 会放行！所以文档和手机页必须明确提醒「HTTP 仅限可信局域网，外出用 HTTPS 隧道或 Tailscale」，不能给用户「有 CSP 就绝对安全」的错觉。同理，纯网页代码无法 100% 挡住拥有系统级无障碍权限的木马模拟真实触摸事件，必须同时给出系统权限清理指引。
- **防伪盾秘密绝不能放进 `/api/health` 或未登录 HTML**：防伪徽章来自持久化本机密钥（`remote_server_secret` 以 `OpenOptions::mode(0o600)` 直接创建，避免先默认权限写入再 chmod 的窗口期）的 FNV 指纹；只在已鉴权的 `/api/overview` 返回，且 API 响应里绝不返回密钥本身。读取用 `OnceLock` 缓存，避免桌面 UI 每帧重绘时反复读磁盘。
- **长按确认按钮在移动端会被原生 `contextmenu` 抢走**：手指按住 500ms 左右安卓 Chrome 会弹文本选择/右键菜单，打断 `pointerup`/`pointercancel` 序列导致长按失败。必须在按钮上 `contextmenu` 事件 `preventDefault()`，CSS 加 `user-select:none; -webkit-touch-callout:none; touch-action:manipulation`，并在长按完成后设置 `suppressClickUntil` 忽略浏览器随后补发的 `click` 事件防二次触发。判定以 `pointerdown` 时间戳为准而非 `click` 延迟，实测鼠标按住 800ms 松开后 `confirm` 只触发一次。

### 232. 不要把 URL 正文 `.child()` 追加到 `setting()` 返回值上（它是横排 `row`）
- `settings.rs` 的 `setting(p, key, title, desc, control)` 返回的是**横向 `row()`**：第 1 个子元素是「标题+说明」纵列（`grow(1).shrink().min_w(0)`），第 2 个是右侧 `control` 按钮区。若想把 URL 放到下方整行展示，绝不能对 `setting(...)` 返回值继续 `.child(col().w_full()...)`——那会变成第 3 个**横排列**，把左侧说明挤成 1 字一列（20px 宽、几百 px 高），URL 同时横向溢出卡片。正确做法：外层包纵向 `col().w_full()`，`child(setting(...))` 下面再 `child(url_box)`，URL 文本设 `grow(1.0).min_w(0.0).wrap()`。几何回归测试用 `Runtime::new` 直接断言描述节点宽高和 URL 右边界（见 `external_link_row_keeps_description_wide_and_url_inside_card`）。

### 233. Web 多会话自由切换与远程路由白名单单点化
- **裸 Bash RPC 与外层包装同名字段冲突**：远程 `/command` 接口同时接受 `{"command":{...rpc}}` 包装格式和裸 RPC 对象，而 `Command::Bash` 本身就有 `"command": "<shell>"` 字符串字段！若写 `v.get("command").unwrap_or(v)` 会把裸 Bash 的 shell 字符串当成 RPC JSON 去反序列化，得到 400 而非 403。正确判定：`match v.get("command") { Some(c) if c.is_object() => c.clone(), _ => v.clone() }`。并且普通会话 `/command` 与 `desktop-live` `/command` 必须**共用同一个 `parse_web_command_body`**（曾在字符串缩进匹配补丁时把第二处白名单重复插进普通路由、导致 live 路由漏插——现已通过共用单函数 + `assert!(!s.contains("pre_c"))` 根除这类重复代码分叉）。
- **Python 批量替换连续相同后缀陷阱**：结构体多个实例（生产构造与测试构造）若尾部几行完全一致，连续两次 `s.replace(old_tail, new_tail, 1)` 第二次仍会命中第一个实例的尾部（新插入字段后尾部依然匹配），导致第一个实例字段重复、第二个实例缺字段。定位字面量时锚点必须包含各自唯一的上下文行（如 `id: id.clone()` vs `id: "test-ws"`），且每步改完立即 `cargo check`。
- **切片下标不能在删前部文本后复用**：先计算 `start/end` 切片位置，再先删除文件中位于它前面的另一个函数，会导致已保存下标前移而切进目标函数中间（本次把 `recent_session_files` 切烂）。凡切片前先改前文，后续切片全部重新 `index` 计算，或统一用「先替换本段，再重算下标删它段」的顺序。

### 234. 桌面实时桥挂在 `pi::poll` 上必须主动唤醒与排帧，不能依赖窗口重绘；空 desktop-live 自动回退历史
- **症状与实证**：桌面窗口未聚焦/不重绘时，手机连 `desktop-live` SSE 后 4 秒收到 **0 帧**，HTTP POST `get_messages` 虽返回 200 入队成功却无人消费；用 `hyprctl` 仅聚焦桌面窗口（不点击任何会话）后 1.5 秒内瞬间涌出 12 帧响应。原因是 Rune 的 `spec.poll` 在 `clock_driven=false`（空闲）时不会持续调用，只有 `tx.wake_after(...)` 或外部 waker 唤醒事件循环才会再跑 `pi::poll`（进而执行 `pump_live_bridge` 与 `poll_agent`）。
- **修复**：在 `pump_live_bridge` 缓存 `state.pi_waker`（`rune::Waker` = `Arc<dyn Fn() + Send + Sync>`）到全局 `OnceLock<Mutex<...>>`，HTTP 线程 `send_live_cmd` 每次入队后立刻调用该 waker 跨线程唤醒 GUI；同时在 `pi::poll` 中当 `live_bridge_needs_tick()`（有活跃实时桥 SSE 订阅者）时调用 `tx.wake_after(50ms)` 保持抽泵心跳。实测把系统焦点留在 Chrome 不动、不碰桌面窗口，手机全新会话 0.98s 即加载出真实对话。读查询（`GetMessages` 等）绝不在 `state.supervisor.is_none()` 时顺手 `ensure_started` 拉起桌面新子进程（只有显式 `Prompt` 才允许）。
- **空 `desktop-live` 回退与自动/手动边界**：桌面已启动但用户尚未点开任何会话时，`get_messages` 返回 `messages: []`（空草稿会话），若 Web 默认死绑 `desktop-live` 就显示一片空白。Web 自动默认打开（用户未手动点选，`state.userPicked=false`）时若收到空消息或 4s 无响应，自动回退打开磁盘上最近一条非空历史 `.jsonl`（排除当前空桌面文件以免又路由回 live 形成循环）；一旦用户手动点选过任何会话（`userPicked=true`），绝不自动抢切换。
- **切换入口显性化**：移动端用户不会把小「会话」按钮识别为切换器，且不可点的纯文本标题没有下拉暗示。有效做法是：右上角放文字明确的「切换会话」主按钮，标题行再放带下拉箭头的「切换 ▾」描边按钮与可点标题，且空消息区域渲染带大号「选择/切换历史会话」与「新建会话」按钮的引导卡片。`#secbar` 长文案 `⚠ HTTP 明文（仅限可信Wi-Fi）` 会挤换行成两行，缩短为 `⚠ HTTP 明文` + `nowrap` + badge `min-width:0` 省略即可压成单行（31px）。
- **同屏切换入口去重（用户反馈 #2 切换按钮）**：同一页面顶部按钮与标题行各放一个「切换」按钮属于重复控制，应只保留一个主按钮（右上角「切换会话」），标题行用纯文字+紧贴标题的小箭头 `▾` 作辅助暗示（标题 `flex:0 1 auto` 外层 wrapper `flex:1` 包住，避免文字 span 占满 flex 宽度把小箭头推到右边）。`#secbar` 右侧帮助按钮缩为「防护」可保证 280px 超窄屏也不换行。

### 235. cloudflared 孤儿进程跨 GUI 重启残留与临时域名 1016 窗口期
- **SIGTERM 不跑析构导致 cloudflared 泄漏**：`start_quick`/`start_named` 里调用 `stop_tunnel()` 只能清理当前进程内存里的 `Child`；Rust 进程被 `SIGTERM`/`SIGKILL` 默认终止时不执行 `Drop`，`std::process::Child` 析构也不会 kill 子进程——每次重启 GUI 都遗留一个 PPID=1 的孤儿 `cloudflared`（本机曾同时跑着 4 个，指向 4 个不同临时域名）。修法：定期/启动时扫描孤儿（Linux 读 `/proc/<pid>/stat` 取最后一个 `)` 后的第 2 个字段为 `ppid`，`cmdline` 按 `\0` 拼接），**不要只判 `ppid==1`**——systemd 用户会话常开 subreaper（如本机 PID 1091 `systemd --user`），孤儿会被接管到 `ppid==1091` 而非 1！应读取 `/proc/<ppid>/comm`，**只要父进程 comm 不以 `pi-client` 开头**（已是 init/systemd/其他进程而非活着的客户端），且可执行名是 `cloudflared`、参数带 `--no-autoupdate` 签名才杀；父进程 comm 是 `pi-client` 的绝不杀（兼容多实例并存）。有 `unsafe` 限制的 crate 不能用 `pre_exec(PR_SET_PDEATHSIG)`，用启动时孤儿清扫即可在无 `unsafe` 下可靠收敛。
- **`trycloudflare.com` URL 一打印就设 `public_base` 必然撞上 1016**：cloudflared stderr 打印域名早于边缘 DNS 传播与连接注册（实测启动后第 19 秒访问返回 Error 1016，几分钟后同 URL 返回 200）。正确做法是把候选 URL 放 `candidate_base`，后台线程用 `curl --max-time 5 -w "\n%{http_code}" <base>/api/health` 轮询，**只有 HTTP 200 且 body 含 `"pi-rune-remote"` 标识**才写进 `verified_url` / `public_base`；`external_pairing_url` 与图标变蓝只认 `public_base`。探测循环必须持有 `Weak<Runtime>`、每次 curl 前释放 `rt` 锁并在 `stop_tunnel`/替换时置 `probe_stop`，避免慢 curl 阻塞 UI 锁。
- **加载动画排帧别混入 `clock_driven` 满帧唤醒**：`pi::poll` 的 `clock_driven` 会触发 `wake_after(Duration::ZERO)` 连续满帧渲染，网络等待或端口绑定失败场景下会长期空转烧 CPU；用独立的 `wake_after(50ms)`（约 20fps）+ `changed` 单独标记驱动准备动画，并在 `#[cfg(test)]` 下默认关闭外部全局状态触发的排帧，防止并测的全局假隧道污染其他 `pi` 测试。

### 236. 无 `unsafe` 实现子进程「父死即亡」（`PR_SET_PDEATHSIG` 的安全替代）
- crate 根 `#![forbid(unsafe_code)]` 下不能写 `pre_exec(prctl(PR_SET_PDEATHSIG))`（`forbid` 不能用内层 `allow` 覆盖），仅靠 `Drop`/`stop_tunnel` 又挡不住 `SIGKILL`/崩溃。可用纯 std 的 POSIX `sh` 看门狗：`sh -c 'while kill -0 "$1" && kill -0 "$2"; do sleep 0.4; done; ...'` 把 `watch_pid` 与 `victim_pid` 作为 `$1/$2` 位置参数传入（避免任何字符串拼接注入）。双向 `kill -0` 检查让「父死杀子」与「子正常停则看门狗自杀」两种路径都能在 0.4s 内收敛；必须为看门狗子进程配一个 `thread::spawn(move || w.wait())` 回收线程，否则看门狗自己退出后会在长寿命父进程里变成僵尸。Windows 无 POSIX `sh`，此看门狗限 `#[cfg(unix)]`，Windows 正常停止仍走 `Child::kill()`+`wait()`。

### 237. 长会话分页与 `scroll-behavior: smooth` 对 `scrollTop` 赋值的隐形拦截
- **现象**：分页 prepend 后按公式 `box.scrollTop = oldTop + (newH - oldH)` 恢复位置完全无效，`scrollTop` 赋完值立刻读仍是旧值，过几百毫秒才慢慢移一段。原因是 `#msgs` CSS 设了 `scroll-behavior: smooth`——它会把**所有 JS 对 `scrollTop` 的赋值**都变成平滑滚动动画！这不仅让分页位置恢复失效，还让「打开长会话滚到底部」变成滚过几十万像素的慢动画（也是长会话打开显得极卡的主因之一）。程序化瞬时跳转必须用 `box.scrollTo({ top, behavior: 'instant' })`（保留 `scrollBehavior='auto'` 兜底）。
- **prepend 滚动锚定的正确顺序**：不要在 `loadOlder` 开始时先 `renderMessages()`（它内部 `box.textContent=''` 会让浏览器瞬间把 `scrollTop` 夹成 0，随后读到的 `oldTop` 就错了）——只在原地更新分页按钮文字；CSS 给滚动容器加 `overflow-anchor: none` 防浏览器原生滚动锚定与手动补偿叠加；在新页数据到手并一次性 `renderMessages()` 后，再 `scrollInstant(box, oldTop + (box.scrollHeight - oldH))`。实测 prepend 40 条大消息气泡后原锚点像素偏差 **0.13px**。
- **磁盘字节游标分页算法（O(page) IO）**：每页从 `[0..before]`（默认 EOF）末尾倒序读取窗口（512KB 起倍增至覆盖文件开头，上限 32MB），跳过窗口首字节截断的半行；收集 `type:"message"` 行绝对偏移与 `message` 对象，当消息数 `> limit`（至少多 1 条）或窗口已到文件字节 0 时停止。取最后 `limit` 条，`startOffset` 为其中第一条的行首字节偏移，`hasMore = total_found > take || wstart > 0`——下一页 `before=startOffset` 恰好把这一页起点之后的行全部排除在外，页与页严格首尾相接零重叠零空洞。
- **磁盘历史页 + 实时 RPC 尾窗拼接防重复**：`historyItems`（磁盘页，含 `startOffset` 游标）与 `liveTail`（`get_messages` 最近 30 条，含流式进行中部分消息）用最大公共前后缀重叠长度 `k` 去重（比较前预 stringify 避免 O(K²) 序列化）；若 `k==0` 说明新消息爆发导致两窗口不相交出现空洞，**不要硬拼制造断层**，暂时显示 `liveTail` 并触发一次防抖的尾部磁盘页重载重新对齐。`renderMessages` 的流式自动滚底只在用户本来就靠近底部（`nearBottom`）时执行，不再用 `|| state.streaming` 把翻历史的用户强行拽回底部。
- **Web 切换会话必须区分「加载中」与「真无消息」**：`openSession` 清空 `messages` 后立即 `renderMessages` 会让长会话在拉取首屏期间短暂闪「当前会话还没有对话内容」空态卡片（公网 HTTPS 下尤其明显、误导用户以为历史丢了）。修法：`openSession` 置 `historyLoading=true, diskInitDone=false, rpcMsgDone=false`，立即（与 SSE 建连并行，不等 `es.onopen`）发起磁盘第一页请求并渲染纯 CSS 动画加载卡片（spinner + 聊天气泡骨架呼吸条）；仅当（磁盘或实时尾窗已有消息）或（磁盘与 RPC 都确认空）时清除 `historyLoading`，另加 12s 超时兜底与签名包含 `historyLoading` 确保切换态触发重绘。自动回退会话走 `openSession` 同样保持加载卡不闪空态。

### 238. 公网 Web 发送延迟、连点重发与「SSE 收不到导致消息不回显」
- **根因：HTTP 命令通道与 SSE 推送通道可靠性不对称**：公网隧道下 SSE 长连接可能掉线或卡在重连状态，而 HTTP POST 每次新建连接仍可到达服务器——用户点发送，命令到达子进程执行了，但 `get_messages` 响应和流事件都经 SSE 推送，浏览器收不到，导致「实际发了三次执行了三次，Web 一次都没显示」。再叠加 `submitInput` 等 `await` POST 返回才清输入框（`Connection: close` 下公网 POST 每次重握手延迟高）且无防连点锁与乐观气泡，用户看到没反应连点必重发。
- **发送端标准三件套**：① 同步锁 `sendingPrompt` + 按钮 `disabled` 在点击的同一同步块内生效，POST 未完成前绝不再发第二次；② 先同步清空 `input.value` 再做 `await`（POST 失败时若输入框仍空则退回草稿文本）；③ 立即推入本地乐观用户气泡（`pendingEcho` 独立于磁盘历史与实时尾窗参与拼接），等 `get_messages` 或 HTTP 拉取回来的真实消息里按一对一匹配最近若干条用户文本确认后再移除乐观气泡（同一用户故意连发两条相同文本时按 `used` 下标只消费对应条数，不误去重）。发送 POST URL 用点击时捕获的 `targetSid`，防发送中途切会话发错进程。
- **HTTP 直拉兜底（去 SSE 单点依赖）**：服务端缓存 pump 收到的 `get_messages` 响应到 `msg_cache`（带单调递增 `seq`）和 `broadcast_live_record` 的 `LIVE_MSG_CACHE`；新增 `GET /api/sessions/:id/messages?rpc=1` 在 HTTP 处理线程内按需触发子进程 `GetMessages`（用 `AtomicBool` 防并发重入，短轮询 `seq` 递增最多等 ~1.65s）并直接在 **HTTP 响应体**返回尾部 30 条 JSON，完全不经过 SSE。前端发完消息后在 200ms/1s/2.5s 主动拉三次，平时每 1.5s（流式/刚发送）或 7s（空闲）自适应轮询一次——SSE 通畅时走快路径，SSE 挂掉时 HTTP 轮询独立保证页面最终一致。
- **同一 `.jsonl` 不要桌面与网页双进程并存各聊各的**：抽屉 `fileMap` 若后遍历非 live 会话会覆盖 `desktop-live` 映射；必须先写 `ws-*` 再写 `live`（让 `desktop-live` 覆盖），`openSessionPath` 也先判桌面当前文件走实时桥。Rust 2024 `gen` 是保留关键字不能作字段名（用 `seq`）；测试 `http_call` 返回完整 HTTP 报文需切 `\r\n\r\n` 再解 JSON。

### 239. Cloudflare 临时隧道「边缘已打 URL 但公网长期 TLS EOF / 半注册」与自动重试止损
- **真实网络观测**：`trycloudflare.com` 边缘可达性受本机代理 TUN（Mihomo `198.18.x` fake-IP / `2001:2::` fake-IPv6）出口抖动影响很大：实测健康新隧道 URL 第 6 秒就打印了，但前 5 次公网 HTTPS 探测依次出现连接超时（curl 28）和连续 4 次 `TLS unexpected eof`（curl 35），到第 **26.4 秒**第 6 次才拿到 200 含服务标识。也遇到过真坏的分配实例（`ha_connections` 只有 1 条，公网在直连/代理/IPv4/TLS1.2 下持续 TLS EOF 数分钟）。因此探测**既不能打印 URL 就放行，也不能 45 秒一刀切把慢隧道杀掉**。
- **合理的两段式策略**：单实例公网验证预算 **60 秒**（curl `--connect-timeout 3 --max-time 8`：连接 3s 快速淘汰死端点、总预算 8s 允许慢 TLS 完成）；超时后临时隧道（quick 模式）在 `START_STOP` 互斥锁下**自动重抽新实例重试一次（第 2 次）**——重试在管理器锁外拼命令但启停全程持锁串行化，避免与用户手动点取消/停止产生 TOCTOU 竞态把已取消的隧道重新拉起。第 2 次仍不过才彻底 `stop_tunnel`、持久写 `TUN_RUNTIME_ERR` 并在 `poll_ui` **设置页提前 return 之前**弹一次错误通知（让用户在会话页也能看到失败原因），图标停止转黄。测试预算秒数用 `#[cfg(test)]` 原子覆盖缩短到 4s 以在 ~11s 内测完重试+终败链路。
- **确认误杀 `pgrep -f` 的自匹配风险**：清理残留 `sleep 120` 测试子进程时若用 `pgrep -fa 'sleep 120' | xargs kill` 会匹配执行该字符串的 bash 自身并把自己 SIGKILL（exit 137）——必须按 `/proc/<pid>/comm == "sleep"` 过滤再核对参数。

### 240. 公网 Web 流式状态不停止 & 网页/桌面打开同一 `.jsonl` 不互相渲染
- **HTTP 拉取兜底必须同时带权威 `busy` 状态**：`get_messages` 只返回消息数组，不带是否还在生成；若 `state.streaming` 只由 SSE `agent_settled`/`agent_end` 复位，公网漏掉结束事件时按钮会永远停在「插队 + 停止」。在 HTTP `/messages?rpc=1` 响应中附带由服务端子进程事件直接维护的 `busy`（普通会话读 `sess.busy`，桌面实时读 `LIVE_BUSY` 并用 `get_state.isStreaming` 校准），前端 HTTP 拉取时在「`busy==true` 则置 streaming，或 `busy==false` 且乐观气泡已全部确认则清 streaming」规则下同步 `setStreaming`。
- **同一 `.jsonl` 被两个 `pi` 进程打开不会互相同步内存**：网页独立 `ws-*` 子进程跑 prompt 写入 `.jsonl`，桌面另一个 `pi` 进程只读自己内存快照，界面不会实时渲染新增对话。桌面原生已有 `pi::open_session_path(state, path)`（多会话 runtime 后台驻留切换）——新增 `POST /api/desktop/sync-session` 通过 `LiveCmd::OpenDesktopSession(path)` 投递到 GUI 线程调用它把桌面切到该会话，同时网页切到 `desktop-live`，两端**共用桌面同一个进程**实现真双向同步。等待切换期间设 `LIVE_DESK_TICK_UNTIL` 5s 心跳保证 `pi::poll` 持续抽泵更新 `desktop_hint`，HTTP 轮询确认 `desktop_hint` 已指向目标文件后再返回 200。前端在「非 live 会话的 `sessionFile` == `activeDesktop.sessionFile`」时于输入框上方显示一次性合并提示条，点击一键合并，平时与合并后都不占空间。

### 241. 外部通道白名单与 Tailscale 集成（bare_host 协议头 bug、serve 官方语法、价格实核）
- **`bare_host` 把 `https://domain` 误解析成 `"https"`**：原实现只看 `:` 数量==1 就按 `host:port` 切分，而 `https://...` 恰好只有一个冒号（协议冒号），返回 `"https"`，导致「保存白名单」存的 `prefs.remote_cf_domain`（带 `https://` 前缀）算出的 extra_domain 永远是 `"https"`，外部自建/付费隧道域名白名单完全失效！修复：先 `strip_prefix("https://")`/`"http://"` 再去 `/` 后路径，再处理 `[::1]` 与单冒号端口。凡改白名单解析必须用带 scheme 的真实保存格式（`https://xxx.cpolar.cn`）做测试。
- **Tailscale 原生集成与 `serve` 官方参数**：以官方 `serve_v2.go` 源码与 CLI 文档核实——后台映射用 `tailscale serve --bg --yes <port>`（`<port>` 自动映射到 `http://127.0.0.1:<port>`，旧版本无 `--yes` 时回退 `--bg`），查询 `tailscale serve status --json` 扫描 `Web` 配置里的代理目标端口（递归遍历 values，**不要写 `k == "Web" || ...`** 否则只要有 `Web` 键就恒真；端口数字要解析成 `u16` 精确比对防 `4179` 子串误中 `41790`），关闭映射 `tailscale serve reset`。解析 `tailscale status --json` 用 `BackendState == "Running"/"NeedsLogin"`、`Self.TailscaleIPs`、`Self.DNSName`（去掉末尾 `.`）。UI 每帧调用 `ts_link::status(port)` 必须走 **3 秒 TTL 缓存**（否则 60fps fork 子进程卡死界面）；`tailscale up` 登录收割登录 URL 用自带超时+杀进程组的 runner（`kill -9 -pgid` 防子进程持有管道导致 join 卡死），timeout 也要返回已读到的 stdout/stderr 才能拿到 `login.tailscale.com` 链接。Host 白名单放行 `*.ts.net` 后缀（严格带点，防 `not-ts.net` 后缀欺骗），Tailscale 100.x IP 随网卡枚举自动进 `local_ips`。
- **付费与价格写文档必须实抓官网并标核查日期**：Tailscale 新 Personal 免费版已改为 $0、不限个人设备数、最多 6 用户（旧帖 3 用户/100 设备过时）；cpolar 官方价格页实抓 Free ¥0 1Mbps 随机（24h 变）、Base ¥99/年 2Mbps 保留 3 子域名、Pro ¥149/年 3Mbps 自定义域名、Business ¥204/年 3Mbps IP 白名单，官方标不限流量+21天退款；cpolar 国内自定义域名需 ICP 备案但 hk/us 节点免备案（官方 docs 原文）；花生壳价格页动态渲染难稳定抓数，如实写计费维度与官网链接而不编造数字。提示用户「Cloudflare 升级 Pro/Business 不加速国内 Tunnel」避免冤枉钱。

### 243. 弹窗改造与 Web 模型选择器（外置 script 顺序、CSS 优先级、列表幂等渲染）
- **同步外置 `<script>` 必须放在所有弹窗 DOM 之后**：页面 `<script src="/app.js"></script>` 原本位于 body 中段，若在 `</body>` 前追加新的弹窗 HTML，脚本执行时后面的 `#modelModal` 尚未解析，`$('modelCloseBtn').onclick` 抛 null 中断整段后续初始化。应始终把非 defer/async 的脚本标签放在 `</body>` 正前方（所有 DOM 节点之后），并在改 HTML 结构后跑真实浏览器验证 0 `pageerror`。
- **ID 选择器旧样式会覆盖类名弹窗外壳**：`#secGuide { max-height:38vh; padding:... }`（ID 优先级 1,0,0）会压过 `.modal-overlay`（类优先级 0,1,0）里的背景/间距规则，把复用 modal-overlay 的弹窗压坏导致按钮跑出视口。复用通用类时给覆盖规则 `#secGuide.modal-overlay`（优先级 1,1,0）清理旧属性，正文 `min-height:0; flex:1; overflow-y:auto` 保证关闭按钮固定在可视区内。
- **可点列表必须幂等渲染防「点击途中 DOM 节点被重建」**：`get_state` 等后台响应到达或点击失败回调若每次 `box.textContent=''` 重建列表行，会让用户手指刚按下的节点消失（移动端误触「像没点上」，Playwright 也会出现稳定性等待/重试循环）。用包含过滤词、行 ID 序列、当前选中 ID、切换中 ID、错误文本的签名比较，签名未变直接返回不动 DOM（实测 1 次成功 + 1 次失败精确对应 `setCalls.length == 2` 零多余请求）。
- **模型切换与手册弹窗架构**：模型列表与切换都走纯 HTTP 同步接口（`/api/sessions/:id/models` 带 `currentModel`；`/set-model` 服务端下发 `SetModel` 并用 `SetModelRes.seq` 等待真实 RPC 结果在 HTTP body 直接返回 `ok/model` 或 `400 error`，桌面实时会话与普通会话共用解析逻辑），不依赖 SSE 即可在公网准确知道切换成败与具体错误（如 `Model not found: ...`）。桌面设置手册改用 `widgets::dialog_card` + `.modal_tx(true, ...)`（原生遮罩外点击关闭/Esc/焦点圈定）挂在 `view.rs` 根浮层，并在 `keys::on_key` 中让 `remote_docs_open` 的 Escape 优先于 `settings_page` 的 Escape（单测断言按 Esc 只关弹窗、底层设置页保持打开）。

### 244. GitHub Actions 打包非 GUI 二进制与 YAML `run: |` 内嵌 Python 缩进坑
- **YAML `run: |` 块标量里的 heredoc 每一行都要保持块缩进**：`run: |` 下首行 `python - <<'PY'` 若缩进 10 空格，Python 代码行和结尾 `PY` 写到第 0 列会直接报 `Psych::SyntaxError: could not find expected ':'`（即使跑 YAML 解析器都不易定位到具体哪行 Python）。把整段脚本统一缩进到块标量缩进（10 空格），YAML 解析剥离公共缩进后 `PY` 自然回到第 0 列满足 heredoc 要求。提交 CI workflow 前用 `ruby -ryaml` 解析 + 抽出所有 `shell: bash` 的 `run` 跑 `bash -n` 静态检查，并把打包脚本原样抽出来本地执行验证 `sha256sum -c` 与压缩包内容。
- **即使只构建纯非 GUI crate，在 GitHub runner 上也仍需稀疏 checkout `../opencode`**：`pi-rune-server` 本身只依赖 `pi-protocol`/`pi-supervisor` 纯 crates.io 依赖，但 workspace 根 `Cargo.toml` 包含 `apps/desktop` 成员，其 Cargo.toml 含指向 `../opencode/packages/desktop/...` 的 path 依赖；Cargo 执行任何 `cargo build/test -p pi-rune-server` 前都会解析整个 workspace 成员清单，缺少该 sibling 目录会直接报路径不存在。因此 `ci.yml` 的 `server` 门禁和 `release.yml` 的 `build-server` 都保留与桌面一致的 `anomalyco/opencode` sparse checkout（`packages/desktop`）。
- **小体积纯 Rust 服务端别共享桌面 10GB release 缓存 key**：本仓库有 10GB Actions 缓存预算注释；server 构建不挂 `shared-key: release` 大缓存避免挤掉桌面 Rune 暖缓存，`build-server` 独立矩阵编译仅约 1~2 分钟；产物 artifact 命名 `pi-rune-server-pkg-*` 正好被 publish 的 `pattern: pi-rune-*` 收集（压缩包内文件名统一 `pi-rune-server-<ver>-<name>` 不与桌面包重名），且 `publish.needs` 必须改为 `[build, build-server]` 保证原子发布。

### 245. 冗余粘贴残留与自建 Docker 构建上下文三坑（`--help`、会话扫描与热路径优化同轮清理）
- **`pi.rs` 重启回调里的重复 RPC 与冗余内层 `if let`**：`poll_agent` 的 `if restarted` 块内已在外层持有 `supervisor` 的情况下又 `if let Some(supervisor) = state.supervisor.as_mut()` 包了一层，且因粘贴残留连续发出 3 次 `GetAvailableThinkingLevels` 和 2 次 `GetCommands`（缩进混乱是肉眼信号）。清理为在已有 `supervisor` 上各发一次（`state`/`messages`/`models`/`commands`/`levels`），减少重启后的冗余 RPC 往返。同类机械排查：用脚本找相邻或 8 行内缩进不一致的重复语句行，可抓到肉眼难发现的粘贴残留。
- **`pi-server` 工作区去重循环里写了两遍 `canon_ws.push(c)`**：`if !canon_ws.contains(&c)` 判断没重复，push 却重复，导致 `/api/overview` 的 `workspaces` 每项出现两次。删掉多余 push 并加回归断言：同一目录同时以 `--workspace` 和别名 `--dir` 传入时 `cfg.workspaces.len() == 1`。
- **自建 `pi-rune-server` Docker 模板原先无法真正跑通**：① 仓库没有 `.dockerignore`，本地 `target/`（实测 23 GB）与 `.git`/`dist` 全被作为构建上下文传给 daemon；② 构建容器 `/src/apps/desktop` 的路径依赖 `../../../opencode` 解析为 `/opencode`，而 Dockerfile 未检出 sibling `opencode`，Cargo 在 `-p pi-rune-server` 前解析 workspace 成员清单即失败；③ `docker-compose.yml` 用只含 `--public-base` 的 `command:` 覆盖了镜像完整 `CMD`，Compose 的 `command` 是**替换**而非追加，导致 `tini` 尝试 exec `--public-base` 失败。修法：根目录加 `.dockerignore`（排除 `/target`、`/.git`、`/dist` 等）；Dockerfile builder 内把 `OPENCODE_REF`（默认与 CI 一致的 `e654298…`）稀疏检出 `packages/desktop` 到 `/opencode`；Compose 默认走镜像 `CMD`，注释里给出含 `pi-rune-server` 可执行名与全部必需参数（含容器内 `--bind 0.0.0.0`）的完整 `command` 模板。`docker compose config` 校验通过，`cargo build --locked --release -p pi-rune-server` 与 `pi-rune-server --help` 实测通过（Docker 全量镜像拉取受 Docker Hub 外网带宽限制未在本机跑完，如实记录）。

### 246. 远端后端 id 映射竞态、Git blame 尾行号与全局服务测试互杀（含本轮守卫测试）
- **`start_server` 第一行是 `stop_server()`，连 token 校验失败也先停旧服务**：`remote_web::tests::non_loopback_requires_token_and_urls_format` 原先没拿 `global_server_test_lock()` 就调 `start_server`（空 token 预期报错），测试调度时机一变就把并行跑的 `desktop_live_bridge_syncs_two_ways…` 刚启动的全局服务停掉，报 `ConnectionRefused`。修法：凡调用 `start_server`（即便预期 `Err`）的测试都必须持锁；本轮已补上。
- **远端 RPC id 不一致与 SSE 早于 HTTP 响应到达**：`pi-rune-server` 的 `POST /command` 只回 `{id: server_rid}`，子进程真实 `Response` 走异步 SSE，且 `Response.id` 是服务端分配值；而桌面 `apply.rs` 用本地 `send()` 返回的 id 做 `pending_prompt_drafts` 关联（失败时恢复草稿）。直接透传会导致草稿恢复失效、prompt 关联错乱。修法：桌面 `RemoteSupervisor` 用 tag 原样下发 `/command`（服务端 `sup.send(&tag, …)` 保留 `<tag>-` 前缀供 `apply_response` 路由），HTTP worker 拿到 `server_rid` 后登记 `id_map: server_rid -> local_id`；SSE 线程先到的响应进有界 `early` 队列（64 条），HTTP 映射一到立即改写 `id` 投递。且**绝不读 SSE 历史回放**（避免旧 prompt/response 污染新会话）：服务端 `/events` 新增 `?live=1&full=1`（独立 `full_subs` 无损原生帧含 `setStatus`/`setWidget`，跳过 `sse_connect` 自动查询与历史回放）；桌面只在收到 HTTP 200 响应头（服务端此时已把订阅者注册进 `bus`）后才发初始化 `GetState`/`GetMessages` 批，实现严格因果屏障。守卫测试：`remote_backend::tests::remote_supervisor_streams_events_maps_ids_and_switches_sessions_end_to_end`、`pi_rune_server` `server::tests::full_live_sse_streams_native_frames_over_tcp_without_web_replay`。
- **光标停在末尾换行 EOF 会算出超出文件行数**：`"a\nb\n"` 在字节末尾光标行号算为第 3 行，`git blame -L 3,3` 报「文件只有 2 行」。修法：`poll_blame` 行号 clamp 到 `text.lines().count().max(1)`。守卫测试：`file_viewer::blame_and_conflict_tests::inline_blame_background_lookup_and_cache_work_end_to_end`。
- **`Parts` 不支持 `.insert`**：向时间线 `Assistant.parts` 在 `Tool` 后插入钩子围栏需收集变更后用 `Parts::from_vec` 一次性重建（仅实际变动时），且用 `PartialEq<&str>` 比较目标文本避免每帧深拷贝字符串。钩子围栏内容用**单行序列化 JSON**（serde_json 转义全部换行），围栏关闭行永远不会被内容里的反引号提前截断。守卫测试：`script_plugins::tests::tool_custom_entry_and_event_hooks_are_bridged_gated_and_rendered`（同时经 `<State as TimelineHost>::code_block` 真实接缝断言返回插件卡片）。
- **插件安装审查的 TOCTOU 与半拷贝风险**：审查完再复制之间源目录可能被改动；直接删目标目录再复制会在中途失败丢插件。修法：审查记录 `canonical_package_bytes` 的 FNV 指纹，确认时重算不一致则刷新审查并要求二次确认；复制到同级 `.stage-*`（拒符号链接、限额），旧目录改名 `.bak` 再原子 rename 替换、失败回滚。守卫测试：`script_plugins::tests::update_review_reconfirms_if_source_changes_then_applies_atomically`。

### 247. 本地/远程混跑会话的身份、配额与目标隔离（混合会话特性的守卫点）
- **远端会话绝不复用 `SessionKey::File(remote_path)`**：服务端 `.jsonl` 路径在服务端机器上，若塞进 `File(PathBuf)`，本地隐藏/删除/拖拽排序和 `project_of` 都可能误操作本地同名文件。用独立的 `SessionKey::Remote { server_id, remote_path }`，且 `project` 分组信息**不放进 key 的相等性/哈希**（`project` 从 `SessionRuntime.project` 或目录映射查），否则映射调整或归组变化会导致侧栏行与后台 runtime 对不上。远端草稿首发后由 `sync_active_session_key` 迁移为 `Remote` 键；后台泊车的草稿由 `poll_background` 里的分支迁移为 `Remote`（若复用本地 `Draft -> File` 分支会把远端路径错转成本地 File 键）。守卫测试：`pi::mixed_backend_tests::concurrent_local_and_two_remote_servers_stay_isolated_and_switching_reuses_runtime`。
- **HTTP 远端会话不能占用本地子进程配额**：`live_count()` 原先只判 `supervisor.is_some()`，会把纯 HTTP/SSE 的 `RemoteSupervisor` 算进 `MAX_LIVE_SESSIONS = 6`，导致多开 6 个远端会话就把本地 `pi` 挤休眠、或远端空闲连接被本地回收器关掉 SSE。修法：`SessionOrigin::uses_local_process()`（`Local`/`Ssh` 为 true，`Server` 为 false），本地配额和 `oldest_idle_runtime` 只看本地子进程；HTTP 远端单独 `live_remote_count` + `MAX_LIVE_REMOTE_SESSIONS = 24` 独立上限。守卫测试：`draft_target_switches_only_before_start_and_remote_sessions_do_not_consume_local_cap`。
- **新建目标必须是草稿自身的字段，不能靠全局一次性开关**：早期单开关 `force_remote_spawn` 在切换/泊车/切项目时容易串到别的草稿；且首发后若还允许改目标会把会话历史切到另一台机器。修法：`SessionTarget` 放在 `State`/`SessionState` 并随 `capture`/`restore` 走；`set_draft_target` 只在 `supervisor.is_none() && transcript.messages.is_empty() && identity.session_file.is_none()` 时允许切换，否则锁定返回 false（UI chip 同步变只读）；`set_draft_target` 本身不直接写盘（纯状态变更），持久化 `last_session_target` 只在用户显式菜单选择的 UI 回调里做，避免单元测试写真实用户配置。
- **测试不写真实用户 `settings.json` / 配置目录**：凡是写配置文件的纯逻辑函数都接收显式 `config_dir: &Path` 参数（`servers::save_profiles` 等直接以临时目录测试），UI 按钮回调里才调用 `crate::projects::config_dir()` 包装函数；这样并行测试互不污染也绝不碰开发者真实配置。守卫测试：`sidebar_merges_local_and_remote_rows_with_badges_mapping_dedupe_and_filter`、`remote_at_mentions_and_remote_file_links_use_server_apis`（同时断言 `@` 走 `/api/files`、文件内容 URL 编码 `%20` 且 `remote_readonly` 视图 `save` 不落本地盘）。

### 248. 新草稿/新项目模型显示 `Select model`、下拉为空与懒草稿选模型丢失（已修，含守卫测试）
- **现象**：打开无历史会话的新项目（`switch_project` → `open_session_key` 建 `Draft`）模型 chip 显示 `Select model` 且模型下拉 0 项；已有会话点「新会话」后 chip 暂时有字但下拉模型列表变 0 项；懒草稿里先选模型再发第一条消息，子进程实际跑默认模型。
- **根因**：
  1. 模型目录放在会话级 `SessionState.pickers.catalog`，新建 `SessionState` 用 `default()` 重建了空目录；懒草稿不 spawn 子进程也就没发 `GetAvailableModels`；`switch_project` 的 Draft `current_model` 默认 None，而 `PickerHost` 默认 `picker_fallback_model` 返回 None，`durable()` 落到 `ModelRef::default()`（`id=""`）-> chip 显示「选择模型」。
  2. `picker_changed` 只在 `supervisor.is_some()` 时发 `SetModel`/`SetThinkingLevel`，懒草稿阶段只改内存状态，spawn 时也没补发就发了 `Prompt`，pi 按默认模型执行。
  3. `get_state` 响应无条件覆盖 `current_model`（会把 `None` 或在途切换前的旧模型写回界面）。
- **外部库小坑（重要）**：`opencode-pickers` 的 `PickerCatalog::set_models(Vec<Model>)` 公开方法注释标注是 scene/story 预览用的**非权威安装器，不会把 `models_loaded` 置 true**（`models_loaded` 只有 `load_live`/解析缓存路径才置 true）。pi-rune 的 `apply.rs` 走的就是 `set_models`，因此**业务代码判断「后端是否真的没有模型」应直接看 `catalog.models.is_empty()`，不能看 `state.pickers.models_loaded()`**。
- **修法**：
  - `State` 增加跨会话全局缓存 `model_catalog_cache`（按后端作用域 `local`/`server:<id>`/`ssh:<host>` 分桶，不进 `SessionState` 避免泊车互相覆盖）与 `last_model_by_scope`（按作用域记住上次使用的模型）；新建草稿/冷开会话先恢复对应作用域的缓存目录与模型；切换草稿目标到不同后端作用域时切换对应目录并重选该后端模型，不残留异机模型；实现 `picker_fallback_model` 保证有模型可用时 `durable()` 不落空 `id`。
  - 懒草稿选择模型/思考等级记入随 `SessionState` 保留的 `pending_model_pick` / `pending_thinking_pick`（同时乐观更新 chip）；`spawn_child_target` 在发送 `GetState` 与返回给 `submit` 发 `Prompt` **之前**按序写入子进程（本地 stdin 管道 FIFO、远端 `RemoteSupervisor` 单 HTTP worker 顺序队列都严格保序，因此 `set_model` 一定先于 `get_state`/`prompt` 到 pi stdin）。
  - `get_state` 保护：有在途 `pending_model_pick` 且返回模型与目标不符时不覆盖乐观选择（返回匹配模型或 `set_model` 响应到达时清除 pending；`set_model` 失败立即清 pending 并重新拉 `GetState` 对账）；`get_state` `model: null` 只在当前目录本身为空（`catalog.models.is_empty()`）时才清成 None。
- **守卫测试**（`model_empty_tests.rs`）：`opening_new_project_draft_and_new_session_never_wipes_models`、`switching_draft_target_swaps_model_and_catalog_between_local_and_remote`、`lazy_draft_picker_change_queues_model_and_flushes_before_get_state_and_prompt`（真实脚本子进程 stdin 日志断言 `set_model < get_state < prompt` 行序）、`remote_supervisor_sends_queued_set_model_before_prompt_over_http`（远端 HTTP `/command` 到达顺序断言 `set_model` 先于 `prompt`）、`get_state_does_not_blank_or_revert_model_against_pending_or_loaded_catalog`、`cold_open_existing_file_inherits_last_local_model_before_get_state`。

### 249. `rune-kit::Slider::value_text` 只进无障碍不进屏幕；`compaction_end` 提前 return 漏清状态（已修）
- **`Slider::value_text` 是 `aria-valuetext`**：查 `rune-headless` 源码，`value_text` 的文档写明只暴露给辅助技术，从不画到屏幕上。所以设置页所有 `.value_text(...)` 滑块（压缩阈值、终端字号、背景不透明度等）在界面上都看不到数值。要在界面上看到数值必须自己在旁边摆一个可见 `text(...)` 节点（压缩阈值已在右侧加定宽 44px 等宽百分比标签，避免拖动时数字宽度跳动导致滑块横向位移）。
- **`CompactionEnd` 曾因卡片缺失提前 `return` 漏清标记**：`apply.rs` 的 `CompactionEnd` 分支原来先找 `state.compaction` 对应的 transcript `Message::Compaction`，找不到就 `return false` —— 结果 `state.compaction` / `state.compact_requested` 都没清。当压缩标记用于「禁止发送消息」时这会**永久锁死发送**。
- **修法与多源状态收敛**：
  - 清理动作（`compaction.take()`、清 `compact_requested`/`compact_since`/`pi_is_compacting`）放在查找卡片**之前**，找不到卡片也照常刷新 stats、拉 `GetState` 对账并返回 `true`。
  - 统一判定 `pi::is_compacting(state)` = `compaction.is_some() || pi_is_compacting || (compact_requested 且未超过 120s 看门狗超时)`。`compact_requested` 只是「发出 `compact` RPC → 收到 `compaction_start`」之间的短暂闩锁，收到 `compaction_start` 后立即转交给 `state.compaction`（卡片 id）承担；`get_state.isCompacting` 存入 `pi_is_compacting` 覆盖远端重连中途压缩场景（`else if compaction.is_none()` 才清，防止迟到的 `get_state` 误杀刚开的卡片）。
  - `reset_session` 必须清 `compaction`/`compact_requested`/`pi_is_compacting`（原来不清，切会话会残留锁死新会话）。
  - 禁发拦截在 `pi::submit` / `submit_follow_up` / `send_prompt_text` 三个入口同时做（按钮点击、Enter、Ctrl+Enter 排队、插件/脚本/网页自动 prompt 全覆盖），**保留草稿和附件不清空**，只在 3s 节流的 `note_said` toast 提示一次；composer 层配合 `composer_placeholder` 与 `composer_before_editor` 常驻横幅提示。
- **守卫测试**：`compact_guard_tests.rs` 5 项（三来源拦截并保留草稿、follow_up/send_prompt_text 拦截、缺卡片/缺 start 的 `compaction_end` 必清标记、生命周期+失败响应+`get_state`+`reset_session` 收敛、120s 看门狗自动解锁）。

### 250. Run 面板「在终端打开」attach 正在运行任务本身（PTY 任务与查看端分离，已修）
- **原状**：任务用 `std::process::Command` + `Stdio::piped()` 启动，**根本没有终端/PTY**，stdout/stderr 被两个后台线程收进内存。点「在终端打开」只能往当前激活终端里重新敲一遍命令（另起一个进程），还可能与后台原任务端口冲突或卡在忙碌 shell 的输入缓冲里。
- **架构**：任务改为用 `Pty::spawn_command_with_env`（`portable-pty`：Unix PTY / Windows ConPTY）直接在伪终端里启动（带 `cwd` 与 `resolve_env` 合并环境变量，120×32 初始尺寸）；PTY 失败自动回退旧 pipe 路径（`spawn_task_piped`），此时「在终端打开」才退回旧命令重放。
- **关键坑与正确姿势**：
  1. **`Pty::take_output()` 是消费式队列**，多方调用会互相抢走字节导致花屏/丢日志。因此给 `Pty` 加了 `subscribe(replay_buffer) -> PtySubscription`（每个订阅者独立 `Arc<Mutex<Vec<u8>>>` 队列 + Drop 自动注销）：reader 线程推送时按**固定锁顺序 `buffer` → `subscribers`** 同时更新主缓冲和所有订阅队列；`subscribe(true)` 也在同样锁顺序下先克隆最近 `buffer`（最多 256 KB 原始字节回放）再注册订阅，保证新打开/重开的终端 tab **立即回放当前屏幕画面且无缝接上后续实时字节，不丢字不重字**。每个 attach 的 tab 有独立 `TerminalSession` 和自己的队列，互不抢字节；订阅队列设 2 MB 上限防爆内存。
  2. **`Pty::drop` 会 `kill()` + `wait()` 子进程**，所以共享给 viewer tab 时必须包在 `Arc<Pty>` 里，并由任务侧的 `RunningTask.pty` 持有主要引用：关闭 viewer tab 只 drop 订阅与引用，**不触发 `Pty::drop`，后台任务继续运行**（detach 语义）。运行中的任务在 Run 面板只显示 Stop 不显示 Dismiss（Dismiss 会 `runs.retain` 移除任务），保证运行期 `RunningTask` 引用不丢。
  3. **日志与退出监控独立线程**（`task-pty-monitor`）：消费自己的 `sub` 字节流喂 `TaskLogParser`（剥 CSI/OSC/ESC；`\r\n` 当单次换行；单独 `\r` 清当前行但**保留 `live_written`** 覆盖 `output` 同一末行，否则进度条会变成每帧追加一行！），用 `pty.try_exit_code()` 拿退出码收尾并置 `done/ok`（`stopped` 时不覆盖 ok=false）。不依赖 UI 帧 `tick`、不依赖终端是否打开。
  4. **停止/重启/关窗统一 `take_kill_job`**：PTY 分支用 `pty_taken` 原子闩锁保证只杀一次，后台闭包执行 `kill_tree(pid)` + `pty.kill_child()`（杀进程树 + 杀并回收直接子进程），pipe 分支保持原 `child.kill/wait`。`open_in_terminal` 优先按 label 找 `runs` 中带 PTY 的运行实例调 `TerminalTabs::attach_task_pty`（同一 `run_id` 已 attach 则只 `switch` 切过去）。
- **守卫测试**（`task_terminal_tests.rs`）：`log_parser_strips_ansi_handles_cr_progress_and_split_escapes`、`pty_subscription_broadcasts_independently_without_stealing_bytes`、`open_in_terminal_attaches_running_task_process_interactively_and_detaches_safely`（真实交互 shell 循环 `read`：attach 前后 PID 不变、向 attach 终端写字符串直达原进程 stdin 并收到回显、重复点不新开 tab、关闭 tab 后任务 `done` 仍 false、重开 tab 回放画面含历史输出且能再次交互、`stop` 正常终止）。

### 251. `get_tree` 深链会话树嵌套超 512 层被拒导致报「nested JSON exceeds depth limit」（已修）
- **现象**：会话一切正常（`pi status: Running`、stderr 空），打开会话树或 fork 后刷新时弹 `协议记录解析失败: nested JSON exceeds depth limit`，会话树面板空。
- **根因**：pi 会话 `.jsonl` 按扁平 entry（`parentId`）逐行落盘，实测 1250 行会话单行最大 JSON 嵌套仅 11 层；但 RPC `get_tree` 返回 `sessionManager.getTree()` 把扁平 entry 组装成 `{entry, children: [...]}` **嵌套树**，每层 `children` 增加 2 层括号深度，长链会话（上千连续线性节点）嵌套深度达几千层，被 `record::decode` 为防 `pi-stdout` 栈溢出设的安全阀 `MAX_DEPTH=512` 整条拒收。
- **为什么不能只调大阈值**：serde_json 的 `Value` 反序列化是递归的，几千层深嵌套 `Value` 交给 8MB 主线程或服务端 SSE/缓存做反序列化、`clone`、序列化、Drop 都可能栈溢出。
- **修法（源头拍平隔离）**：
  - `MAX_DEPTH` 提至 16384（覆盖约 8000 线性节点单链）；`pi-supervisor` reader 线程栈扩为 **64 MiB 按需分页虚拟栈**（物理 RSS 按需增长极小）。
  - `compact_deep_tree_response` 在 `decode` 内（reader 大栈线程上）立即把 `get_tree` 的嵌套 `data.tree` **按所有权逐节点 move 拆解**（绝不 `clone` 子树以免 O(N²) 深拷贝和深递归 Drop），拍平成浅层 `data.flatTree`（每项 `{entry, label, labelTimestamp, parentIndex}`，DFS 先序父下标 < 子下标）并清空原 `tree`；输出给下游的 `Response.data` 序列化深度 < 40，主线程/服务端广播/缓存 clone/远端转发只接触浅层 `Value`。
  - `Tree::from_data` 优先从 `flatTree` 用非递归后序 arena 算法还原 `TreeNode`（保序、保留 label/leafId，无 flatTree 回退浅层解析）；`TreeNode::walk`、`active_path`、`render_nodes`、`find` 全部改显式栈非递归遍历。
  - 远端 SSE 线程栈 32 MiB 并用 `parse_deep_json_value`（带 `disable_recursion_limit` + 即时拍平），兼容未升级的旧 `pi-server` 转发的深 `get_tree`；深度超限时非 `{` 开头噪声行报 `NotObject` 不误报嵌套深度（保留 `"not json"` 原 `ProtocolError::Json` 契约）。
- **守卫测试**：`record.rs` 的 `deep_get_tree_6000_node_chain_decodes_to_shallow_data_and_restores_exactly`（6000 节点链解析拍平、wire 深度 <40、还原链长/首尾 ID 精确）、`get_tree_compaction_preserves_sibling_order_and_labels`、`non_object_noise_lines_are_not_misreported_as_depth_overflow`。

### 252. 自定义图片壁纸偶发闪黑/短暂丢失（ImageAtlas 槽位回收 + paint keep 旧坐标，已修）
- **现象**：设置自定义背景图片后，使用过程中偶尔会背景变黑一下、看起来像壁纸丢了，过一会或重绘后又恢复。
- **根因**：pinned Rune rev (`591bc51`) 的 `ImageAtlas` shelf 槽位会在 tooltip/overlay `end_frame()`、idle `rest()`、`enforce_bounds`（40 MiB / slots 上限）时回收未标记 touched 的槽位（`slots.retain` + `free_rect` + `page.empty()`），而 paint 的 `paint_keep` 机制在某些帧会复用上一帧的 `Instance`（含旧 `image.page` 与 `uv` 坐标）。槽位被释放/复用后，实例采样到空槽或已分配给其他图的槽位，表现为全屏壁纸区域闪黑或丢失。此前用 `Pixels::from_rgba`（`El::pixels_fit`）试图绕过所谓「budgeted heads」是无效的——**所有 `Pixels`（无论 `Image.pixels()` 还是 `Pixels::from_rgba`）在 `shape.rs` paint 里都统一走 `ImageAtlas::place_at_filtered_held` 进入同一套 `slots/pages`**。另外静态图解码未完成的几帧若挂空 `pixels_fit` 节点也可能画出异常底色块。
- **修法（物理绕开 ImageAtlas）**：
  - 静态图片壁纸在异步解码完成后，转换为 **客户端自持的 `rune::NativeSurface`**：把 RGBA 字节互换 R/B 成 BGRA（`rgba_to_bgra`），通过 `NativeSurface::push_bytes`（`Format::Bgra` + `ColorInfo::default()` sRGB，`frame_id=1`）推入单帧，缓存在 `Media::Image.still`（`RefCell<Option<rune::NativeSurface>>`）。
  - 绘制改用 `layer.native_surface(&surface, SurfaceFit::Fill)`（与视频壁纸 `El::video` 同一通道），走 Rune 独立的 `SurfaceDraw` / `SurfaceImporter` 外部纹理通道，**完全不经过 `ImageAtlas`**。`NativeSurface` 内部一直保存 `Source::Bytes` 原始字节缓冲，GPU 纹理重建/丢失时可随时重新上传。
  - 解码尚未完成时 `element` 返回**不挂任何 `pixels` 的空透明 layer**（露出底层主题渐变 ground，不画黑块）；`poll_still` 转换成功一次后缓存并触发 chrome 重绘。动画 GIF/WebP 与视频仍保持原播放句柄不变。
- **守卫测试**：`rgba_to_bgra_swaps_red_blue_only`（BGRA 字节序精确）、`still_wallpaper_converts_to_independent_native_surface`（解码→推帧→缓存 NativeSurface→幂等转换）。

### 253. 通知 Toast 永不自动消失与一次开关弹重复通知（已修）
- **现象**：右上角多条通知一直挂着不自动消失，只能手动点 `×`；点一次「关闭远程连接」同时出现「远程访问已关闭」「已关闭远程连接」两条几乎一样的关闭通知，再叠上之前的开启通知共 3 条常驻。
- **根因**：
  1. `opencode-ui` 的 toast 在 `ToastStackState::Expanded`（鼠标悬停/按下）或 `ToastPage::Hidden`（窗口隐藏）时会把所有 timer 置为 `ToastTimer::Paused`，而 `next_due()` 返回 `None` 会让 `sync_wake` **取消 toast 的定时唤醒（`cancel_wake`）**。若对应的 `PointerLeft` 或 `on_visibility(true)` 事件因窗口切后台/点击按钮焦点切换等原因没送达，`page`/`stack` 卡在暂停态，之后不再有任何帧唤醒 `pi::poll` 去跑 `toast::poll`，toast 便永久滞留（探针实测状态机本身在非暂停时 3s/30s 到期正常清除）。
  2. 远程开关各入口重复弹 toast：`set_gui_enabled` 关闭时无条件弹一条（不看 `notify`），外层 `toggle_chat_connection` 和 `/remote off` 又各自再弹一条不同的关闭文案；命令面板 `toggle_from_palette` 开启时 `set_gui_enabled` 弹了带复制按钮的卡片后又多弹一条纯文本。
- **修法**：
  - 宿主侧墙钟兜底收割 `pi::reap_overdue_toasts`（在 `pi::poll` 的 `toast::poll` 后每次运行，与 `toast_changed` 用非短路的 `||` 合并）：跳过 `ToastTimer::Forever`（刻意常驻的错误通知），普通非 Forever toast 墙钟存在超过 `max(notice_seconds, 20.0)` 秒仍未消失时主动 `dismiss_id` 并触发重绘；`State.toast_seen_at` 同步清理已消失 id。正常未暂停的 timer 仍按原秒数准时消失，只有卡死的才被兜底收割。
  - 窗口重新获得焦点（`lib.rs` `.on_focus(focused=true)`）时补调 `toast::visibility(state, true, tx)` 对齐 `ToastPage::Shown`。
  - 远程通知去重：`apply_gui_enabled` 关闭分支尊重 `notify`；`toggle_chat_connection` 关闭改调 `apply_gui_enabled(state, false, false)` 后只弹一条整合关闭提示；`toggle_from_palette` 删掉重复的纯文本开启通知；`/remote off` 删掉外层重复关闭通知。开启卡片统一走 i18n 英文 key（`Remote connection enabled`）+「复制配对链接」「复制令牌」按钮（30s 自动关闭），`note_said` 走 `note_said` 的 i18n 翻译。
- **设置按钮文字优化**：`server_ui.rs` 默认目标第二颗 chip 由「上次选择的目标」精简为「上次使用」（`Last used`），两颗 chip 统一加清晰细边框与选中强调色，并补悬停说明 tooltip。
- **守卫测试**：`toast_reap_tests.rs`（Paused 卡死超阈值收割且 map 清空、Forever 常驻永不收割、正常 Running 在原 timer 到期先消失）。

### 254. 回复内反引号文件/方法点击跳转（`code_links` 契约与异步符号搜索，含新端点）
- **`code_links` 契约（易误解）**：`TimelineHost::code_links(session, body, live)` 返回 `HashMap<code原文, Option<tooltip>>`；上游把 key 命中的反引号渲染成链接时，链接 URL 写成 `opencode_ui::style::CODE_LINK`（`"opencode-code-path:"`）+ **code 原文**，而不是 map value！点击时上游经 `unverified_code_link` 校验 key 在 map 里后把该伪 URL 原样传给 `open_link`。因此必须在 `file_links::open_link` 开头拦截 `strip_prefix(CODE_LINK)` 并用**同一个纯解析函数无状态重算目标**（不依赖缓存里存的 url），同时在 `open_code_target` 内只走内部解析（绝不把伪前缀 URL 当本地路径/网页处理）。上游仅在 `!streaming` 且含反引号时调用，我们仍显式拒绝 `live=true`。
- **行号范围格式**：AI 常写 `file.py:558-600`，旧 `split_line_suffix` 只认纯数字 `:558` 会把 `558-600` 当文件路径一部分导致找不到文件；新增 `pi_protocol::symbol_defs::split_path_lines` 支持 `:start-end`（返回 start=558, end=600），打开查看器时选中整个行范围；方法定义则选中目标行内的符号词区间。
- **主线程零 I/O 与后台合并 worker**：`code_links` 在渲染线程调用，绝不调 `fs::is_file` 或扫盘——本地裸文件名/路径查内存 `state.files` 索引（过滤目录项 `x/` 尾斜杠）；符号定义搜索和远端文件/符号查询统一进静态 `Mutex` 队列由单个后台 worker 合并批处理（本地一趟 `scan_workspace` 匹配多符号、远端每 16 个符号一次 `GET /api/symbol-defs?names=...` 批量请求），结果写缓存并 `epoch += 1` + `pi_waker` 唤醒 UI，`code_links_version` 驱动该行重 build「点亮」链接。缓存 key 的 scope 构造必须本地与 worker 写回完全同构（远端统一 `base_url + cwd`，曾因一边用 profile.id 一边用 base_url 导致写回后读不到）。负缓存（0 命中空 Vec）也缓存防反复搜；HTTP 失败写 60s 冷却而非空结果。
- **环境敏感测试隔离教训**：`ext_ui::view` 每次渲染直接 `mcp::load` 读真实 `~/.pi/agent/mcp.json`，因此 `extensions_page_offers_search_filters_and_mcp_editor` 会因开发机全局 MCP 配置当天新增服务器而多出卡片行，把 Skills 折叠按钮挤出裁剪区导致测试稳定失败（与业务改动无关）。不改用户配置、不设全局 HOME 环境变量（并发测试不安全），在测试夹具预折叠上方无关 `extensions` 卡片区块即可稳定通过（MCP section 保持展开使后续 `ext-mcp-add` 可点）。

### 255. 跳行链接「打开了文件但停在首行」与 `path #254` 行号独立在外（已修）
- **现象**：点击回复里的 `` `docs/pitfalls.md` #254 ``（或反引号内 `` `docs/pitfalls.md #254` ``）打开了 `docs/pitfalls.md`，但画面停在首行，`#254` 看着独立在链接外，没跳到第 254 行。
- **根因（两个叠加）**：
  1. **行号后缀没解析出来**：`split_path_lines` 只认 `:254` / `:L254`（`#L254`），不认 ` #254`（空格+井号）或 `#254`，也没认 `: 254`；此外行号写在反引号外面（`` `foo.md` #254 ``）时，反引号链接的 key 只是 `foo.md`，自然丢了外部行号。
  2. **即便行号传进去了，查看器也不会滚**：
     - 代码查看器 `CodeEditor` 配置了 `.internal_scroll(false)`，外层是独立 `.scroll` 容器（key `file-code-scroll`），`TextEdit::set_selection` 只改字节选区**不移动外层滚动位置**（`reveal_caret_on_focus` 只在焦点发生 `moved` 时触发一次）；
     - **Markdown 文件默认 `preview = true`**，走 `Kind::Markdown if view.preview` 分支，其滚动容器是 `file-md-scroll` 且内容是渲染后段落布局，源码行号根本对不上（所以若滚动代码容器 key 也对不上 `file-md-scroll`，留在首行）。
- **修法**：
  - `split_path_lines` 补支持 `#254`、` #254`（含 `# 254`）、`: 254`（冒号后空格），同时 `trailing_line_hints` 扫描反引号外紧贴的 `#254` / `:254`（**直接按 `&[u8]` 字节窗口扫描 ASCII 数字，绝不按 `j+12` 字节切 `&str`，否则遇到中文字符内部直接 panic**）存入 `line_hints`，`resolve` 在自身无行号时取该 hint。
  - 带行号打开文件时参照 `file_find` 把 Markdown/CSV 的 `view.preview` 置 `false` 切回源码视图，行号精确对应源码行；同时显式 `tx.scroll_to_instant("file-code-scroll", 0.0, reveal_scroll_y_for_line(l))` 滚外层容器，并设 `state.viewer_scroll_retry = Some((l, 8))` 由 `pi::poll` 连续补发 8 帧（带 `wake_after(20ms)` 保证自驱动）防首帧容器未 mount 或初始 scroll 归零覆盖。远端 `poll_remote_file` 跳行同样设 `viewer_scroll_retry` 复用该重试并在 `pi::poll` 里滚动 `file-code-scroll`。
- **守卫测试**：`opening_file_at_line_scrolls_outer_viewer_container_not_stays_at_top`（真实 Runtime 打开 300 行文件跳 `long.md #150`，断言选区在第 150 行起点 **且 `view.scroll_y.get() > 500` 真实滚离首行**）；`split_path_lines` 与 `trailing_line_hints` 新增后缀用例（含中文紧邻字节安全）。

### 256. 代码引用跳转性能/内存治理、编辑器焦点框被滚动视口裁剪与选择弹窗美化、Rust 1.101 升级
- **工具链 1.99 → 1.101.0**：`rust-toolchain.toml`（1.101.0）、`Cargo.toml` `rust-version = "1.101"`、`ci.yml`/`release.yml` 工具链（含交叉编译 `--toolchain 1.101.0`）同步升级。1.101 clippy 新增 `unnecessary_lazy_evaluations` / `needless_bool` 等既有代码告警（`apply.rs`/`keys.rs`/`subagents.rs`/`usage.rs`/`project_search.rs`/`view.rs` 共 7 处）已等价改写通过 `-D warnings`。注意本机 mise 接管 PATH 后 `cargo` 默认走 1.101.0，与 pin 一致。
- **焦点高亮边框不完整 + 行号边框缺失的根因**：`CodeEditor` 非 `plain` 时经 `field_shell` 画 `outline`（CSS 外扩描边，画在 border box 外侧），而它放在外层滚动容器 `file-code-scroll`（`.scroll(...)`）**里面**，外扩的左/上/下 outline 被滚动视口裁掉，只剩右侧一条竖线露在滚动条间隙里；行号 gutter 的分隔线用 `border_muted` 极淡，行号区左外框也无完整包围。修法：给 `CodeEditor` 加 `.plain()` 关闭其外部 outline，在 `file-code-scroll` **外面**（不滚动层）套 `file-code-frame` 容器画完整四边内嵌 border（`.border(1, color).border_layout().radius(6)`，编辑器 `edit.focused` 时用 `kit.c.border_focus` 高亮色、平时 `p.border`），完整包住行号 gutter 与代码区；同时把 `kit.c.border_muted` 调整为 `p.border` 使行号分隔线清晰可见。
- **性能与内存优化**（针对 `code_ref_links`）：
  - 消除每次调用深拷贝整个 `FileIndex`（原 `clone_index` 每次复制全部文件 Vec/HashSet/HashMap）：改在锁内直接查询只返回匹配的几条路径字符串；远端列表匹配改纯 slice 函数 `match_small_list`（不建临时 HashMap/HashSet）。
  - 主线程专属 `thread_local! RefCell<MemoMap>` 缓存 `code_links` 结果（`Rc<HashMap>` 不能放跨线程 static Mutex 里，且主线程读 memo 免锁）：key 含 `(scope, FNV-1a(body) 零分配哈希, files_stamp, worker_epoch)`，稳态命中 O(1) 克隆 `Rc` 指针，零 HashMap/零字符串分配；容量 64 条满则 clear（key 含 epoch 旧键本就不会再命中，无脏读）。
  - `extract_inline_codes` 去掉整篇回复 `String` 拷贝，按行扫描行 slice（inline code 本就不跨行，跳过 fenced 块）。
  - 缓存硬上限防长跑增长：`syms` >2000 清、`remote_lookup` >128 清、`line_hints` >256 清、`memo` >64 清、失败冷却表定期清理过期项；多候选列表改存 `State.code_choice_modal`，关闭弹窗即 `take()` 释放，不再残留静态候选数组。
  - `scan_workspace` 每行匹配候选 `Vec` 移到循环外复用 `clear()`，不再每行 malloc；跳过 >16KB 的压缩/minified 超长行。
  - 跳行滚动重试智能早停（当前 `scroll_y` 距目标 <12pt 或 line≤1 立即清 retry，最多 4 帧），且 retry 不再强制 `changed=true` 触发全树 view 重建（`scroll_to_instant` 自身驱动滚动 present，`wake_after(24ms)` 只调度下一次检查）。
- **选择弹窗重做**：从纯文本 `opencode_ui::popup` 菜单改为状态驱动卡片弹窗（`State.code_choice_modal` + `modal_layer` 挂入 `view.rs`）：半透明遮罩点击关闭，卡片含标题+数量胶囊+快捷键提示+关闭按钮，列表限高可滚；每条候选两行布局——首行文件名（亮色 `UI_MED` 不压缩）+ 目录路径（弱色可收缩截断）+ 右侧 `L行号` accent 胶囊，次行等宽 `CODE` 代码预览单行截断；选中项 accent 浅底与边框高亮；支持鼠标点行、Esc、↑/↓ 循环选择、Enter 打开（键盘在 `keys::on_capture` 拦截，关闭后释放）。
- **守卫测试**：`code_choice_modal_keyboard_navigation_opens_selected_definition`（↓+Enter 打开第二候选并选中符号 token）、`code_choice_modal_renders_styled_card_with_paths_code_and_line_pills`（Runtime 断言弹窗卡片/行/代码行/行号胶囊渲染及 `file-code-frame` 外框存在）、`Rc::ptr_eq` memo 复用断言，1.101.0 clippy `-D warnings` 与全工作区 703 测试全过。

### 258. M4-A 进程内插件模型工具与工具拦截的关键契约（PsychoScript 与 pi 侧实测坑）
- **`host_capabilities` 不能塞进外部 `opencode_plugin_spec::Capability`**：该枚举由外部 spec crate 封闭定义，直接写进 `capabilities` 会导致 `Manifest` serde 解析失败拒载。解法：TOML 解析成 JSON map 后**先用 `extract_from_toml_json` 剥离 `host_capabilities`/`fs_scope`/`fs_write_scope`/`net_hosts` 四个自定义键**，再 `serde_json::from_value` 解析原 `Manifest`，完全兼容且不动外部依赖。
- **PsychoScript 运行时没有 `globalThis`/`module` 全局**：`HostCtx::eval_module` 在运行期上下文里执行**无 `module` 变量**（即使写 `module.exports` 也报 `Unknown identifier 'module'`，原 `CreateSignal` 代码用 `.ok()` 静默吞掉了错误），模块顶层脚本也没有 `globalThis`。不要依赖 `eval_module` 注入运行时 JS helper——改用引擎原生双向转换 **`Data::from_val(ctx, val).to_json()` 与 `Data::from_json(&v).to_val(ctx)`**，Promise 链直接在 Rust 里通过 `c.call_fn_val` 调 `.then`（回调用 `ctx.new_once_local_fn` 由 VM GC 管理生命周期），模块入口走标准 `require("@pi-rune/m4")` 和 `ctx` 参数传递。
- **VM 非 Send 与异步 Promise 桥**：`Script`/`JsFn` 为 `Rc`（`!Send`）只能在 UI 主线程调用。跨进程工具桥用「IPC 后台线程入队 + `mpsc` 等待 → UI 线程 `poll` 调 `execute` → Promise 非原生值直接结算、Promise 对象挂 `then` 后回调 sender」；`execute` 同步抛错或超时都会回传错误文本给模型不挂起 agent。
- **pi 的 `tool_call` 真实返回契约**：只消费 `block`/`reason`/`terminate`（不支持改写 `input`）；**`handler` 抛出未捕获异常会被 pi 视为 `Extension failed, blocking execution`（fail-closed 阻断）**，所以 `pi-rune-bridge.js` shim 必须 `try/catch` 所有 fetch/超时错误并按插件声明的 `failClosed` 策略显式返回 `{block:true}` 或 `undefined`，绝不把异常抛给 pi。
- **缓存容量导致的脆弱测试断言**：memo 缓存有容量上限清理设计，测试不应断言两次调用返回同一个 `Rc` 指针（`Rc::ptr_eq`）——并行测试穿插触发容量清理属正常行为，应断言返回内容相等。

### 259. Markdown 文件预览首次打开卡顿 1~2s：`Markdown::windowed` 默认是 false
- **根因**：`rune-kit-core` 的 `Markdown` 默认 `windowed = false`，且 `render` 只构建惰性描述树（0.17 ms 返回），真正的解析、代码块高亮与块构建发生在**首帧 layout**。用 headless `rune::Runtime` 实测 375 KB `pitfalls.md`：`windowed=false` 首帧耗时 **863 ms、挂载 6109 个元素**；开启 `.windowed(true)` 后首帧 **36.6 ms、只挂载 77 个元素**。
- **修复**：文件 Markdown 预览 `markdown_body` 放在垂直 `scroller("file-md-scroll")` 内，显式加 `.windowed(true)`（>32 块时通过 `El::virtual_rows_erased` 只挂载视口内块 + overscan，且保留跨未挂载块的全文选择/复制与表头固定）。
- **注意缓存条件**：`Markdown` 的外层 `rune::memo` 要求 `base_can_cache`（自定义 `.images(...)` 闭包、`selectable` 与 `copy_html` 组合等会关闭外层 memo）；即便有缓存未命中，`windowed(true)` 也能把单次冷打开的布局量控制在可见窗口内。

### 260. 终端关闭确认弹窗的进程树清理与捕获阶段键盘优先级
- **捕获阶段（`keys::on_capture`）先于 `on_key`**：终端聚焦时 `on_capture` 里的终端键盘处理排在共享确认卡片 `project_ui::confirm_keys`（原本在 `on_key` 中）之前，会把弹窗上的 Enter 直接发给 PTY shell 执行命令、把 Escape 变成取消终端焦点。修复：在 `on_capture` 顶部（仅次于原生窗口关闭确认 `close_prompt`）就让 `state.confirm` 优先回答 Enter/Escape。
- **关闭非 tmux PTY 只 `child.kill()` 会留下孤儿进程**：交互式 shell（job control）下前台命令在独立进程组，强杀 bash（`SIGKILL`）不会替子进程触发退出清理。`Pty::terminate_tree` 必须在 `Pty` drop 之前做 `ps` 子孙 PID 快照（父进程一死子进程被 reparent 到 PID 1 就按 `ppid` 查不到了），先发 `SIGTERM`、后台线程 150ms 后补 `SIGKILL`（UI 线程零 sleep），直接子进程 shell 由既有 `Drop` 幂等回收。
- **关闭目标按稳定 `tab.id` 而非 index 解析**：确认卡片打开期间若其它 tab 被移除导致 index 偏移，在确认执行那一刻把 `id` 集合映射回当前 `index` 集合，保证关的是用户点选的那个终端。

### 261. Rune + opencode 必须配对升级：锁定位置与配对验证组合
- **耦合机制**：pi-client 以源码 path 依赖 `../opencode/packages/desktop/crates`，其 `packages/desktop/Cargo.toml` 的 Rune `rev` 就是 client 必须使用的 Rune rev（`scripts/check-pins.py` 强制 6 处 client Rune git 依赖与上游一致）。**不能只升 client 的 Rune rev 而不升 opencode**：两个不同 git rev 的 `rune` 会编译成两份 crate，`El`/`Kit` 类型互不兼容直接编译失败；反过来升 `opencode` 也必须同步切本地 `../opencode` checkout。
- **升级必改清单（全仓搜索旧 SHA 一把替换）**：6 处 `Cargo.toml` 的 `rune*` `rev`（根 3 处 + `apps/desktop` 3 处）、`.github/workflows/ci.yml` 和 `.github/workflows/release.yml` 的 `OPENCODE_REF`、`deploy/selfhost/Dockerfile` 的 `ARG OPENCODE_REF`、中英文 README 中的 pin 说明，以及本地 `../opencode` checkout。改完跑 `python3 scripts/check-pins.py`、`python3 scripts/check-selfhost-deploy.py` 验证。
- **验证通过的配对组合（2026-12-28）**：`opencode` `e654298e` → `a8fe768419b218adf18861efc1f11dd5c4de6dad`，Rune `591bc516` → `1b03928e806150bd57155a6361e612a6f43629d9`（上游 opencode `a8fe7684` 的官方 pin）。Rune 裸 HEAD 当时已到 `298ede16`（+1001 commits，opencode 尚未跟进），选裸 HEAD 会导致 opencode-ui API 不匹配，故务必选 opencode 当前 pin 对应的 Rune rev。
- **Feature 检查**：client 用 `rune` `default-features = true`，确认 `crates/rune/Cargo.toml` 的 `default` 包含 `virtual-list`（`Markdown::windowed(true)` 在 release 下依赖它）。

### 262. 将 OpenCode UI 依赖闭包内化进 `vendor/opencode/`（彻底解耦外部仓库与 CI 拉取）
- **范围**：传递闭包（跨所有 `target` cfg 段与 dev/build 依赖）共 15 个 crate（含 Linux 闭包不含的跨平台 `ureq-web`），约 30 万行 Rust，位于 `vendor/opencode/crates/<name>/`。
- **目录层级镜像布局的威力**：保持 `vendor/opencode/` 镜像上游 `packages/desktop/` 目录层级（`crates/` 同级、`apps/desktop/assets/`、`plugins/`），使 crate 间 `path = "../..."` 相对依赖、`opencode-plugin-spec` 的 5 处 `include_str!("../../../plugins/...")` 和 `opencode-ui/build.rs` 的 `../../apps/desktop/assets/{theme,themes}.json` **零修改**原路径命中；只需额外拷入这 2 个 theme json 和 5 个 plugins 类型文件。
- **Cargo workspace 继承展开**：上游 crate 里 `{ workspace = true }`、`foo.workspace = true` 和 `[lints] workspace = true` 用 `tomllib` 解析合并后**就地展开成字面量**（保留上游版本如 `base64 = "0.23"`，features 取并集；`[lints]` 内联上游配置而非继承本仓 `unsafe_code = "forbid"`/`todo = "deny"`）。
- **用 `workspace.exclude` 而不是 `members` 保持依赖语义**：把 15 个 crate 放进 `exclude`（manifest 已无任何 `workspace = true`），Cargo 将它们视作外部 path 依赖——编译时自动 cap lints，`cargo clippy --workspace -D warnings` 只严格检查自研代码，`cargo test --workspace` 仍跑自研的 718 个测试（与内化前 16 套件完全一致）。若放进 `members`，上游 `warn` 级 lint（如 `unwrap_used`）会被命令行 `-D warnings` 放大成 error。
- **Rune rev 单仓单点管理**：全仓（根、`apps/desktop`、`vendor/opencode/crates/*`）所有 `git = "https://github.com/anomalyco/rune"` 的 `rev` 保持一致，`scripts/check-pins.py` 改为扫描全仓验证单一 rev 即可——以后升 Rune 只需全仓替换这一处 rev 字符串，不再需要同步 opencode 仓库、CI `OPENCODE_REF` 或 Dockerfile checkout。

### 263. 内化后独立升级 Rune 最新版的方法与实测（`1b03928e` → `ad92e9e2`）
- **前提**：15 个 opencode crate 已 vendor 进本仓 `vendor/opencode/` 且 manifest 的 `workspace = true` 全部展开成字面值，因此不存在外部仓库把 Rune rev 锁在别处的问题。
- **做法**：全仓所有 `Cargo.toml`（含 `Cargo.lock` 由 cargo 自动更新）里把旧 Rune rev 字符串全局替换为目标 rev，跑 `python3 scripts/check-pins.py` 确认全仓 39 处 `git = "https://github.com/anomalyco/rune"` 的 rev 唯一即可。
- **实测记录**：`1b03928e` → `ad92e9e2bace0ca360e2dbce0d112f35efc8668a`（差 50 个提交）仅改 14 个 `Cargo.toml` 中的 39 处 rev，`cargo check`、clippy `--all-targets -D warnings`、718 全量测试和 `--selftest` 零 Rust 源码改动一次全绿。若未来遇到跨大版本 API 断裂，vendored crate 源码也在本仓内可直接适配。

### 264. 添加/删除项目会话列表卡顿 1~2 秒且不连贯：EOF 全读 + 重复全扫 + 下标 key
- **三个叠加根因**：
  1. `sessions::read_head` 用 `BufReader::lines()` 无 break 读到文件末尾只为找最后的 `session_info` 改名——本机 53 个会话文件一次全扫就要读 **377.5 MB**（Python 模拟 577ms）；且 `switch_project` 每次同步 `refresh_all_sessions` 扫所有项目，而 `delete_sessions_in` 内部扫一次、`delete_project_sessions`/`delete_project_completely` 外层又各扫一次（一次删除主线程读 ~750 MB、卡约 1 秒）。
  2. `switch_project` → `ensure_workspace` 在主线程同步执行 `files::index`（BFS 最多 4,000 目录 + 4,000 文件并逐目录排序）。
  3. 侧栏项目行 key 用 `project-{project_index}` 数组下标——中间插入/删除一个项目导致后面所有项目行及其展开的全部会话行的完整 key 路径改变，Rune 销毁重建后半截整棵列表子树（丢失排版缓存、hover 与过渡状态），表现为闪烁跳变。
- **修复原则**：
  - `read_head` 改为**定界 64 KiB 块读取**（头部拿 `id`/首条非空 user `title`；尾部从 EOF 按 64 KiB 窗口逆序回扫找最后一个非空 `session_info`，4 KiB 窗口重叠防跨界断行，空 `name` 跳过逻辑与旧实现一致），并加 `(path, mtime, len)` 为 key 的有界缓存（2048 条）；纯字节切片解析无逐行 String 分配。
  - **删除/隐藏/从列表移除改纯内存更新**：`delete_sessions_in` 与 `hide_sessions_in` 直接在 `project_sessions` 中按路径 `retain` 剔除后 `mirror_active_sessions`，不再全扫盘；外层去掉重复的 `refresh_all_sessions`。`switch_project` 只对**尚未缓存的新项目**单目录扫描（`scan_one_project_into`），已缓存项目直接用缓存。`ensure_workspace` 保留工作区缓存的 `files` 列表并后台 `files::start_refresh` 异步刷新。
  - **侧栏 key 位置无关**：新增公开 `view::project_sidebar_tag(path)`（路径 FNV 哈希，`unassigned` 特例），项目行、`project-toggle-*`、`project-name-*`、`project-new-*` 全部改用稳定哈希 tag；会话首字母块 `lead` key 去掉易变的 `title`。更新 `tests/session.rs` 中硬编码 `project-0` 的测试改按项目路径 tag 定位（注意 grep 搜测试 key 时小心被无关同名前缀输出 `head` 截断漏看）。

### 265. 删除当前打开的新项目后卡在「打开项目」空态，点击其它会话也不加载
- **症状链**：主视图只在 `state.projects.active.is_some()` 时渲染会话区（`view.rs` 判 `projects.active.is_none()` 显示 `no_project_session_view`）。打开新项目 A（无文件 Draft，`supervisor = None`）后未切换直接删除 A：`delete_project_completely` 先 `projects.forget` 并把 `projects.active = None`，随后把 `state.cwd` 和 `state.active_session` 改成了剩余项目 B，**却漏改 `projects.active`**。结果 `projects.active` 永远停在 `None`。
- **为什么点其它会话救不回来**：点击会话行调 `open_session_key` → `ensure_workspace(state, &project)`。由于 `state.cwd` 已被提前改成 B，`ensure_workspace` 第一行 `if current == project { return }` **早退**跳过了里面设置 `projects.active = Some(project)` 的语句，而 `open_session_key` 自身也不给 `projects.active` 赋值，于是主视图永远卡在「打开项目」页。
- **修法**：
  1. `open_session_key` 在 `ensure_workspace` 之后显式补 `state.projects.active = Some(project)`，任何路径打开会话都保证激活项目标记存在；
  2. `delete_project_completely` 改为「先判 `deleting_current` → 空闲时先卸载当前会话（清 `active_session`/`identity.session_file` 并停 supervisor，避免 `is_active_path` 保护旧文件删不掉）→ 删文件 → `projects.forget` → 统一一致回落（有剩余项目走 `new_session_in_project(rem)` 标准路径完整设置 `projects.active`/`cwd`/干净 Draft，无剩余则 `reset_for_project` 并清 `cwd`/`projects.active`/`active_session` 到一致的 `None`）」；删除非当前项目绝不动当前视图状态。正在 streaming 的当前会话不强杀保护。
  3. `forget_project`（仅从列表移除）若移除的是当前项目，保留 `projects.active` 继续显示当前正在看的会话，不再把视图强行切到「打开项目」空态盖住会话。
- **测试坑**：给不带 `mod tests` 包裹的顶层测试文件追加测试时，禁止用 `s[:-1]` 切掉最后一个 `}` 再拼（会删掉上一个函数的闭合括号导致新测试变成函数内部 item，报 `unnameable_test_items`）。按行定位上一个函数末尾 `drop(guard);` 后补齐 `}` 再追加顶层函数。

### 266. Vendored 代码与 Rune 的跟踪 commit 记录防漂移
- **单一事实源**：`vendor/UPSTREAM.json` 记录 `opencode.commit`（vendored 上游 `packages/desktop` commit、15 个 crate 列表、extra_files）与 `rune.commit`（当前 Rune rev）。手维护静态文件最容易出现的坑是改了 `Cargo.toml` 的 Rune rev 却忘了更新 JSON。
- **自动强制一致**：CI 已在跑的 `scripts/check-pins.py` 现在同时校验：全仓 Rune `rev` 唯一、等于 `UPSTREAM.json` 的 `rune.commit`、`vendor/opencode/README.md` 的 `Upstream commit` 等于 `opencode.commit`、`vendor/opencode/crates/` 目录集合等于 `crates` 列表、`extra_files` 实际存在——任一不符 CI 报错并提示运行 `--set-rune` 同步。
- **升级与合并工具**：升 Rune 一律用 `python3 scripts/check-pins.py --set-rune <sha>`（支持短 sha/分支/tag 自动解析，一次更新全部 Cargo.toml rev 和 JSON 再自校验）；查看上游新增提交用 `python3 scripts/upstream-changes.py`（按路径分页拉 commits 避免 compare API 的 250 提交/300 文件截断漏提交）。合并上游 OpenCode 源码时直接覆盖 `.rs` 源码（vendored 时未改源码只改了 manifest），手动合 Cargo.toml 依赖变动时切勿把 `workspace = true` 带回来（vendored crate 在 `workspace.exclude` 中）。详见 `vendor/README.md`。

### 267. 客户端启动早于模型配置落盘导致模型列表为空（pi 只启动时读 `models.json` + `unknown` 占位模型）
- **现象**：新装系统/pi-rune 首次启动（10:23）时 `~/.pi/agent/auth.json` 还是 `{}`、`models.json` 尚未由 magpie 写入（实际 10:43 才落盘），客户端模型下拉 0 项；之后即便磁盘上 `models.json` 已写好、pi CLI 能看到模型，客户端里原会话依然空，直到重启客户端/另起新 pi 子进程才恢复。
- **根因（实测 Pi 1.12 RPC 复现）**：
  1. pi 只在进程启动时把 `models.json` 读进内存模型注册表，**之后外部写入/修改 `models.json` 不会触发文件监听**——同一进程再发 `get_available_models` 仍返回 `[]`；必须 `ctx.reload()`（客户端内置 `/pi-rune-reload`）后才重新读到（0 → 2）。
  2. `/pi-rune-reload` 的 `prompt` 响应立即返回 `disposition:"handled"`（~0.01s），但 `ctx.reload()` 异步在后台继续跑——实测响应到达瞬间 `get_available_models` 还是 0，约 0.4s 后才有模型。原来 `reload_refresh_at` 固定 600ms 只拉一次列表可能拉空。
  3. pi 无模型时 `get_state.model` 不是 `null` 而是桩对象 `{id:"unknown", provider:"unknown"}`，`ctx.reload()` 后仍保持 `"unknown"`（必须在 reload 完成后显式发 `set_model` 才切到真实模型）。原来客户端会把 `"unknown"` 当真实 `current_model` 并写进 `last_model_by_scope`，污染后续草稿的模型预选。
- **修法**：
  - 本地会话新增 `ModelsAutoSync`（`pi.rs`）：子进程 spawn 时记录 `models.json`/`auth.json`/`settings.json` 内容签名，每 1.5s 节流复查；签名变化经 1.2s 写盘防抖后自动发 `/pi-rune-reload`（按签名去重防循环），空模型列表额外按 3s/15s/60s 有限退避重试 3 次。
  - reload 后进入最长 8s 的轮询窗口（每 500ms 发 `GetAvailableModels`）直到拿到非空目录，不再依赖固定 600ms 单拉。
  - `apply.rs` 把 `"unknown"/"unknown"` 桩模型当作无模型处理（不覆盖已有 `current_model`、不进 `last_model_by_scope`），并在 `pi_model_unknown` 为真且目录非空时自动给 pi 会话补发 `set_model`（优先保留已在目录里的 chip 模型，其次 `settings.json` 的 `defaultProvider/defaultModel`，再兜底 picker fallback/首个可见模型），同时清理自动重载轮询状态。
- **守卫测试**（`model_empty_tests.rs`）：`unknown_stub_model_is_not_remembered_and_binds_real_model_when_models_arrive`（真实 `sh` 子进程 stdin 断言收到正确的 `set_model`）、`auto_reload_decision_debounces_config_and_bounds_empty_retries`。
- **构建环境坑（本机代理）**：cargo 走 libgit2 直连/拉未通告 SHA 在国内网络下会无限卡住（且中断后留下浅拉+过滤混合裸库导致后续 checkout 缺 blob `object not found`）。对策：`CARGO_NET_GIT_FETCH_WITH_CLI=true`、`https_proxy=http://127.0.0.1:7897`、`CARGO_HTTP_MULTIPLEXING=false`；若裸库已被浅拉/过滤污染，最干净的做法是用 `curl -x 代理` 下载对应 commit 的 codeload tarball（注意补齐 `.gitattributes` 里 `export-ignore` 的两个 demo 媒体文件并 `git add -f`），用临时 `GIT_INDEX_FILE` `git add -f -A` + `git write-tree` 写进 `~/.cargo/git/db/<rune-db>` 并核对根 tree 哈希与 `commit^{tree}` 一致后，cargo 即可 `--offline` 检出。
