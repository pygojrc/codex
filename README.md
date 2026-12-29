# Dot

独立的 Rust 终端聊天工具，附带本机 HTTP MCP 服务。两个入口共用同一套 Dot 通信代码。基于 OpenAI Codex 的 [Dot 传输代码](https://github.com/openai/codex/tree/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/dot) 改写，保留 Apache-2.0 许可。界面经过重写，独立于 Codex CLI、App Server、Agent、模型目录、Hook、遥测和自动更新。

## 运行

在 Linux 上编译需要稳定版 Rust、C 编译器、pkg-config 和 OpenSSL 开发包。在本项目目录运行以下命令。

```sh
cargo build --release --locked
./target/release/dot
./target/release/dot dot-server
```

前台 TUI 和 HTTP 服务可在两个终端分别运行。解压二进制包后可直接用 `./dot` 和 `./dot dot-server`。若没有同名程序，可用 `cargo install --path . --locked` 安装到用户的 Cargo bin 目录。Graphviz 也提供 `dot`，先用 `type -a dot` 确认路径。

**账号与权限**

本机 MCP 无需认证。上游要求有 Dot 权限的 ChatGPT 账号。已使用 Codex 文件登录的用户可直接启动。程序优先使用非空的 `DOT_ACCESS_TOKEN`，否则读取 `$CODEX_HOME/auth.json`，默认路径为 `~/.codex/auth.json`。无效覆盖值直接报错。使用 ChatGPT 文件登录时，Dot 只读登录缓存，在请求前重读同账号的更新，续期交给 Codex。更换账号或退出后需要重新登录并重启。程序不支持从系统钥匙串读取、独立登录或使用普通模型 API Key。不要把凭据写入命令行、仓库或聊天框。

运行 `dot -h` 或 `dot --help` 查看完整用法，运行 `dot dot-server -h` 查看 [MCP 参数与可复制示例](docs/dot-server.txt)。帮助命令无需登录，不会启动服务。另见 [TUI 操作](docs/dot.txt)。

| 环境变量 | 作用 |
|---|---|
| DOT_ACCESS_TOKEN | 可选的进程级覆盖值。仅通过受信任的环境注入 |
| CODEX_HOME | Codex 登录文件目录，默认 ~/.codex |
| DOT_PORT | 默认 8787，设为 0 可自动分配空闲端口 |
| DOT_UPLOAD_DIR | 可选。专用待发送文件夹。仅允许直接子文件，拒绝隐藏文件、符号链接和目录。默认不能通过路径读取文件 |
| DOT_MOCK_PORT | 仅供测试。只访问指定的本机模拟端口，忽略上游令牌。正常使用请取消设置 |

## 终端聊天

打开后自动读取主 Dot 和会话房间，无需填写 ID。如果主 Dot 接口未返回资料，只使用目录中唯一标记为主 Dot 的条目。没有明确的主 Dot 时请用 `/dots` 查看并通过 `/use ID` 选择。启动失败时界面保留错误信息，按 F5 重试主 Dot，文本草稿不会自动发送。

Enter 发送，Ctrl+C 或 `/quit` 退出。支持中文输入、粘贴、退格和 PgUp/PgDn 滚动。每 3 秒轮询最新一页，仅在进程内保留所加载的历史。

| 操作 | 命令 |
|---|---|
| 查看帮助 | `/help`，按 Esc 关闭 |
| 列出、选择、返回主 Dot | `/dots`、`/use ID`、`/primary` |
| 历史 | `/older`、`/refresh` |
| 引用、添加附件 | `/reply 消息ID`、`/attach 文件名`，随后输入消息并回车，也可空消息发送附件 |
| 清除待发送的附件和引用 | `/clear` |
| 添加或取消表情 | `/react 消息ID 👍`、`/react 消息ID` |
| 标记最新消息已读 | `/read` |

## HTTP MCP

在客户端选择 Streamable HTTP，地址为 `http://127.0.0.1:8787/mcp`。采用无状态 POST 和 JSON 响应，支持协议版本 2025-11-25、2025-06-18、2025-03-26。无需本机令牌，不提供 SSE 订阅。服务只绑定 IPv4 回环地址，检查 Host、Origin 及请求类型。**本机其他进程也能读写消息并发送指定目录中的文件。** 避免在共享主机运行或使用反向代理、端口转发。只给上传目录放置允许发送的文件。

| 工具 | 说明 |
|---|---|
| dot_list | 枚举 Dot |
| dot_info | 查看房间、已读信息 |
| dot_history | 每页 20 条，支持 before、after 或按 reply_root_message_id 过滤 |
| dot_send | 发送 text、files、file_ids，支持 reply_to、request_id 和 wait_seconds |
| dot_wait | 从 after 开始等新回复，默认 30 秒，最多 120 秒 |
| dot_upload | 上传单个 file，返回同房间可用的 file_id |
| dot_download | 用 file_id 获取附件和 Base64 内容，不写入磁盘 |
| dot_react | 传 message_id 和 emoji，省略 emoji 取消表情 |
| dot_read | 传历史消息的 created_at 作为 last_read_at |
| dot_typing | 发送一次输入状态心跳 |

除 dot_list 外均可用 dot_id 选择目标，省略时使用主 Dot。显式选择共享 Dot 会向上游请求打开私聊房间。dot_wait 和 dot_send 的等待结果表示该房间出现的新消息，并不保证与本次发送一一对应。超时后使用 dot_wait 继续等待，避免重复发送。

示例请求用于已初始化的 MCP 客户端。示例中 report.txt 位于专用上传目录，图片也可通过同样方式添加。传入 Base64 时使用 `{"name":"note.txt","base64":"SGVsbG8="}`。

```json
{
  "jsonrpc": "2.0",
  "id": 5,
  "method": "tools/call",
  "params": {
    "name": "dot_send",
    "arguments": {
      "text": "请总结这份报告",
      "files": [{"name": "report.txt"}],
      "wait_seconds": 30
    }
  }
}
```

发送最多 10 个附件，单次直接上传合计不超过 20 MiB。上传时识别 PNG、JPEG、GIF、WebP、HEIC 和 HEIF 文件头。普通文件也使用同一个 multipart 接口，上游是否接受取决于部署和账号。发送回执不确定时，客户端按原请求 ID 回查最新历史。重试前先查历史，保留相同的 request_id、内容和 file_ids，避免重复上传和发布。

## 验证范围

```sh
cargo fmt --check
cargo clippy --release --all-targets --locked -- -D warnings
cargo test --release --locked
cargo build --release --locked
uv run --with 'mcp==2.4.1' python tests/e2e.py
```

集成测试在 Linux 伪终端运行实际二进制，并用 Python MCP SDK 连接本机 HTTP 服务。模拟后端验证协议、分页、引用、图片和普通文件、回执恢复与错误处理。没有使用真实账号发送消息。此分支没有完整复刻 Codex 的 WebSocket 实时订阅、图片像素预览、自动化卡片与登录刷新。后端接口可能变化。
