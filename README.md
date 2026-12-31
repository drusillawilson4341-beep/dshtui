# dshTUI（Rust）

用 Rust、ratatui 和 crossterm 在终端查看 dsho 任务并与 dsh 多轮对话。请先确保 `dsho` 和 `dsh` 在 PATH 中，且已配置 `orchestra`。

```bash
git clone https://github.com/drusillawilson4341-beep/dshtui.git
cd dshtui
./chat

# 也可以直接构建并启动独立会话
cargo build --release --locked
./target/release/dshtui
```

启动后直接进入新会话，输入消息并按 **Enter** 发送。按 **Ctrl+O** 恢复历史对话。按 **Esc** 进入任务列表，在列表中按 **o** 返回当前聊天，按 **n** 创建任务，按 **q** 退出。

## 复制聊天中的部分文字

先用滚轮或 PgUp/PgDn 找到目标内容，按 **F2** 固定当前画面，再用鼠标拖选字段，按 **Ctrl+Shift+C**（macOS 用 **Cmd+C**）或使用终端的复制菜单。按 **Esc** 或 **F2** 返回聊天并恢复滚轮。回复在后台继续生成。调整窗口大小会退出复制模式。

支持 Shift 绕过鼠标捕获的终端也可直接按住 **Shift** 拖选。

## 聊天流渲染

聊天窗口自动用 PATH 中的 mmm 后台渲染助手回复。新文字先即时显示列表和强调样式，mmm 渲染完成后补全格式。回复结束时渲染全文，恢复历史时从最新回复开始处理。缺少 mmm、渲染失败或单条超过 2 MiB 时使用内置的基础格式。用户输入和工具日志保持原样。

## 用 mmm 预览 Markdown

在聊天中输入 `/mmm README.md`，或用简写 `/md README.md`。相对路径从当前会话的工作目录解析。支持绝对路径、`~/` 和带空格的文件名，例如 `/md "文档/项目 说明.md"`。本地预览不调用模型。

- 输入 `/mmm` 或在 Ctrl+P 命令面板选择 Markdown，直接输入关键词筛选文件。列表中也可选择最近一条助手回复。↑↓ 选择，Enter 打开，Esc 返回。输入 `/mmm docs/` 可以从指定目录开始浏览。
- 在任务列表按 **f** 查看产出文件，选中 Markdown 文件并按 Enter。查看任务结果时按 **m** 可预览整段结果。
- 按 **v** 切换渲染和源码，**r** 重新读取，↑↓、j/k、滚轮滚动，PgUp/PgDn 翻页，g/G 跳到首尾，Esc 或 q 关闭文档。

格式化预览使用 PATH 中的 Mixed Media Markdown（本机测试版本为 mmm 1.1.1）。支持 UTF-8 的 .md、.markdown 和 .mdx 文件，大小上限为 2 MiB。渲染时先显示源码，缺少 mmm、超时或渲染失败时仍能阅读源码。支持彩色标题、列表、表格和代码高亮，终端设置 NO_COLOR 时不强制着色。图片显示为文字，Mermaid 保留代码形式，不执行 MDX 组件。

## 恢复会话

1. 在聊天输入 `/sessions` 或 `/resume`，也可以按 Ctrl+X 再按 L。
2. 输入标题、目录、会话 ID 中的关键词，空格可组合多个条件。默认搜索全部目录。Ctrl+A 在全部目录和当前目录之间切换。
3. 用 ↑↓ 选择，Enter 恢复，Esc 返回。会话列表显示首条用户消息摘要、目录、ID 前缀和最近更新时间。选中项的完整目录和 ID 显示在底部。
4. 恢复后确认顶部显示的工作目录，再输入下一条消息。新消息会在原目录中运行。目录不存在、会话不可读或属于子代理时，程序保留当前对话并显示错误。

也可以输入 `/resume <ID>`。支持完整 ID 和唯一前缀，例如 `/resume abc123`。Tab 补全命令，在 `/resume ` 后反复按 Tab 可轮换 ID。前缀匹配到多个会话时不会自动选中第一项。

列表按修改时间排序。后台线程从 `$DSH_HOME/sessions`（默认 `~/.dsh/sessions`）扫描本地记录。每份预览最多读取 64 KiB 解压数据，显示最多 100 个字符。首条消息过长时可能显示无标题，仍可通过目录或 ID 查找。选中会话后才读取完整的 v4 转录，恢复用户和助手的文本并排除内部上下文。历史思考和工具明细不从转录重建。

### 续聊时的后台作业与工具提示

每轮对话使用一个新的 dsh 进程。恢复会话可以继续使用原有消息，但上轮的后台作业及其输出缓冲区不能跨进程恢复。如果上轮的转录明确记录了进程退出时终止的作业，恢复时会列出提示。

- `JOB_NOT_FOUND` 表示当前进程找不到该作业。输入 `/recover` 可起草一条消息，请助手先核对当前作业和已保存的结果。可以编辑后按 Enter 发送。此命令不会自动执行操作或重跑旧任务。
- `SANDBOX_ESCALATION_UNAVAILABLE` 表示该操作需要审批，当前 headless 模式无法响应审批请求。dshTUI 保留已有权限策略。

单次工具调用失败显示为黄色警告，可用 `/details` 查看工具记录。运行期间顶部会显示当前工具名。整轮失败会另行显示红色错误，工具警告不会覆盖它。

## 快捷键

| 场景 | 操作 |
|---|---|
| 任务列表 | ↑↓ 或 j/k 选择，Enter 详情，l/r/f 日志、结果、文件，c 取消任务，R 刷新，t 自动刷新，q 退出 |
| 详情、日志、结果 | ↑↓ 或 PgUp/PgDn 滚动，g/G 首尾，Esc 返回 |
| 命令 | Ctrl+P 搜索命令，或在聊天输入 `/` 筛选，↑↓ 选择，Enter 执行，Esc 关闭 |
| 新对话 | `/new` 或 Ctrl+X 再按 N，在启动目录开始 |
| 编辑 | ←→ 移动，Ctrl+A/E 行首和行尾，Ctrl+U/K 删除到行首和行尾，Ctrl+W 删除前一个词 |
| 多行 | Ctrl+J 换行，Enter 提交。支持独立上报组合键的终端还可用 Shift/Alt/Ctrl+Enter 换行 |
| 输入历史 | ↑↓ 在多行内移动，到边界后浏览本会话的用户消息，回到末尾恢复草稿 |
| 浏览回复 | PgUp/PgDn 或滚轮滚动；滚回底部、Ctrl+End 或 `/bottom` 恢复跟随 |
| 输出中 | Ctrl+C 或 Esc 中断。按 Enter 追加任务，输入 `/queue` 查看队列 |
| 思考 | Ctrl+T 展开或收起当前聊天中的思考内容，输出中也可用，工具记录保持原状态 |
| 其他 | `/details` 切换本次运行的思考与工具记录，`/help` 查看帮助，Esc 返回任务列表 |

支持终端括号粘贴，粘贴整段代码后可编辑再发送。已有会话 ID 的草稿在进程内分开保存，切回原会话时恢复，退出程序后清空。尚未发送过消息的新会话没有可恢复的 ID。

## 设计依据

参考 [OpenCode v2.7.0](https://github.com/anomalyco/opencode/releases/tag/v2.7.0) 的 [TUI 交互](https://opencode.ai/docs/cli/tui/) 和 [快捷键](https://opencode.ai/docs/cli/keybinds/)。OpenCode [默认使用共享后台服务](https://opencode.ai/docs/cli/#background-service)。dshTUI 保留 dsho 任务管理与 dsh 已有的会话存储，每轮以 `dsh --profile orchestra --json` 运行，续聊时传入原始 `--session-id` 并单独设置子进程工作目录。无需安装 OpenCode 或启动额外服务。

| 社区讨论 | 对应实现 |
|---|---|
| [浏览全部会话 #68038](https://github.com/anomalyco/opencode/issues/68038) | 取消列表前 50 条和直接查找前 200 条限制，ID 补全只扫描文件名 |
| [按会话保存草稿 #41614](https://github.com/anomalyco/opencode/issues/41614) | 切换时缓存编辑内容和光标，Ctrl+P 的查询与草稿分离 |
| [手动滚回底部恢复跟随 #29992](https://github.com/anomalyco/opencode/issues/29992) | 阅读历史时输出结束不会强制跳转，回到底部后继续自动滚动 |

## 验证

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
uv run tests/terminal.py
```

终端集成测试需要 Unix 和 uv。测试在临时目录创建 zstd 会话、模拟 dsh、dsho 和 mmm，使用伪终端操作 release 程序。首次执行 uv 会安装测试脚本依赖。测试不会请求模型或修改个人会话。

## 上下文占用

聊天顶部用最近一步的 totalTokens 和模型窗口大小估算占用率。达到 75% 时显示黄色，达到 90% 时显示红色。窄屏只显示比例。尚无用量时显示 `--`，窗口大小未知时只显示 token 数。工具结果和新输入要等下一步完成才会反映在估算中，重试可能使估算偏高。

## 聊天任务队列

回复期间按 Enter 将消息加入当前会话的队列。输入框上方显示等待数量和下一条任务。每轮成功结束后自动按顺序发送下一条，保留正在编辑的草稿。

- `/queue` 查看等待任务，`/queue 2` 移除当前排在第 2 的任务。
- `/queue clear` 清空等待任务，正在执行的任务继续运行。
- Ctrl+C 或 Esc 中断当前任务。中断、报错或未取得会话 ID 时队列暂停。暂停期间按 Enter 仍可追加任务，输入 `/queue run` 继续。

队列仅存于内存。切换会话时，已有会话 ID 的队列随草稿保留，恢复该会话后可手动继续。退出程序会丢弃等待任务。

## 项目会话与权限

在克隆的仓库中运行 `./chat`，首次收到会话 ID 时将其写入 Git 本地目录的 `dshtui-chat` 文件。下次启动自动恢复。使用 `/new` 或 Ctrl+O 临时切换。运行 `git rev-parse --git-path dshtui-chat` 找到记录文件，将其移走即可重新指定主会话。项目会话要求工作目录与原会话一致。

需要支持 Rust 2024 的近期稳定版 Rust、Git 和 POSIX shell。请先用 `dsh --help`、`dsho --help` 确认外部命令可用，并在本机配置 orchestra。模型凭据由 dsh 管理。启动脚本沿用 dsh 的权限设置，如已设置 DSH_PERMISSION_MODE 则传入该值。仅在可信工作目录中运行。

## 开发与许可

运行 `cargo test --locked` 执行单元测试。Unix 上执行 `cargo build --release --locked` 后可用 `uv run tests/terminal.py` 运行模拟终端测试。

本项目从 [ARTEX](https://github.com/Autumn-27/ARTEX) 的 Rust 聊天工具独立整理，调整了启动路径、会话文件名和默认权限行为。采用 [GNU AGPL v3.0](LICENSE)。
