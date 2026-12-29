# Dot · Linux x86_64

解压 [GitHub Releases](https://github.com/pygojrc/codex/releases) 中的 Linux x64 压缩包。程序需要 glibc 和 OpenSSL 3。Graphviz 也有名为 dot 的命令，请先用 `./dot` 确认启动的是本程序。

```sh
./dot
./dot --id 'Dot ID'
./dot dot-server
./dot -h
./dot dot-server -h
```

终端直接查询主 Dot，使用 [OpenAI Codex cfbdbdc](https://github.com/openai/codex/tree/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/dot) 的原生界面、登录、目录和房间状态、历史、WebSocket 订阅、重连、已读和图片处理。没有主 Dot 时可用 F6 或指定 ID。F5 重试启动目标，F7 打开主 Dot，Ctrl+Q 退出。旧版自定义斜杠命令已移除。详见 [终端帮助](docs/dot.txt)。

## 账号和服务

终端沿用官方本地 ChatGPT 登录，使用嵌入式账号服务。文件登录默认位于 `~/.codex/auth.json`，可由 `CODEX_HOME` 改变。非空 `DOT_ACCESS_TOKEN` 通过内存登录覆盖，保留账号和成员校验，过期后需自行更换。账号必须具备 Dot 权限。不要共享凭据。

`./dot dot-server` 在另一个终端启动独立的 Streamable HTTP MCP 服务，沿用本项目的轻量 HTTP 适配器和 10 个工具。它读取同一文件登录或覆盖值，同账号文件更新时重读，续期由 Codex 管理。MCP 的 dot_wait 使用轮询。普通文件和图片均可通过 MCP 发送。详细参数、上传目录、下载限制和 JSON 示例见 [MCP 帮助](docs/dot-server.txt)。

**只监听 127.0.0.1，免认证**。默认地址为 `http://127.0.0.1:8787/mcp`。其他本机进程可读写你的 Dot，请勿转发端口。按 Ctrl+C 关闭。仅启动 TUI 不会开启 MCP 监听。

## 构建与验证

在 Git 工作区使用 Linux x64、Rust 1.101.0、git、patch、C/C++、cmake、pkg-config、libssl-dev、libclang-dev、Python 3.11+ 和足够的磁盘空间。使用官方工作区的锁文件及 [小范围补丁](scripts/official.patch)。首次构建会拉取固定提交和依赖，运行时无需安装 Codex。

```sh
bash scripts/build.sh test
python3 tests/native_tui.py target/release/dot
python3 -m venv target/venv
target/venv/bin/pip install mcp==2.4.1
target/venv/bin/python tests/e2e.py
./target/release/dot --version
```

脚本只构建 dot 目标，使用去调试信息的 dev 配置并剥离符号。test 参数额外执行上游 Dot 模块与界面状态测试。分支仅保留启动器、补丁、MCP 和测试。官方 TUI 依赖共享渲染、配置、账号和 app-server/core 组件，构建时仍会编译这些依赖。启动时不创建编程线程，嵌入式请求层拒绝启动编程线程、模型回合及独立命令执行。没有打包通用 Codex CLI。这不是隔离沙箱。

该项目是第三方构建。测试使用模拟服务和本机输入，不代表已对真实账号和所有终端进行验证。
