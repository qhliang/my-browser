# mybrowser

[![CI](https://github.com/qhliang/my-browser/actions/workflows/ci.yml/badge.svg)](https://github.com/qhliang/my-browser/actions/workflows/ci.yml)
[![Release](https://github.com/qhliang/my-browser/actions/workflows/release.yml/badge.svg)](https://github.com/qhliang/my-browser/actions/workflows/release.yml)
[![License: MPL-2.0](https://img.shields.io/badge/license-MPL--2.0-blue.svg)](LICENSE)

`mybrowser` 是一个 Rust 重写的反检测浏览器 CLI + Server，参考 [redf0x1/camofox-browser](https://github.com/redf0x1/camofox-browser)，底层使用最新 **Camoucat**（原 Camoufox）Firefox 引擎，通过原生 **Juggler** 协议驱动，不依赖 Node.js / Playwright。

## 特性

- **单二进制 CLI + Server**：`mybrowser server` 启动服务；`mybrowser click e5` 等命令自动访问本地服务，未启动时自动拉起后台守护进程
- **引擎改名**：下载 Camoucat 引擎后把 `camoucat` / `camoufox` 命名的可执行文件、macOS App 包与 helper 统一改名为 `mybrowser`；进程遍历只能看到 `mybrowser`，profile/临时目录也不含上游名称
- **原生 Juggler**：纯 Rust 管道驱动，无 Node 进程
- **eN 快照与交互**：无障碍风格 DOM 快照生成 `eN` 引用；页面隔离世界解析元素，真实鼠标/键盘事件操作
- **会话隔离**：每个 `userId + sessionKey` 一个持久化 profile 的浏览器进程，多标签页共享；空闲清理、LRU 驱逐
- **Cookie / 会话**：Playwright JSON 与 Netscape cookie 文件导入导出；本地会话 `save/load/list/delete`
- **安全默认**：默认仅监听 `127.0.0.1`；非回环绑定要求 `MYBROWSER_API_KEY`；非回环默认阻止私有网段/元数据地址
- **多平台**：Linux x86_64 为第一目标（Release 预编译）；macOS x86_64 已验证；Windows 代码路径已预留

## 下载 / 构建

### 预编译（Linux x86_64）

从 [Releases](https://github.com/qhliang/my-browser/releases) 下载：

```bash
TAG=v0.1.2   # 替换为实际 release tag
curl -LO "https://github.com/qhliang/my-browser/releases/download/${TAG}/mybrowser-${TAG#v}-linux-x86_64.tar.gz"
curl -LO "https://github.com/qhliang/my-browser/releases/download/${TAG}/mybrowser-${TAG#v}-linux-x86_64.tar.gz.sha256"
sha256sum -c "mybrowser-${TAG#v}-linux-x86_64.tar.gz.sha256"
tar xzf "mybrowser-${TAG#v}-linux-x86_64.tar.gz"
cd "mybrowser-${TAG#v}-linux-x86_64"
./mybrowser --version
```

> 预编译要求 glibc 2.35+（ubuntu-22.04 构建）。发布包不包含约 1.3GB 的 Camoucat 引擎，首次运行 `./mybrowser install` 下载。

### 从源码构建

```bash
cargo build --release -p mybrowser-cli
# 产物: target/release/mybrowser
```

需要 Rust 1.89+。Linux 无桌面环境运行引擎时通常需要常见 GTK/X11/字体库（Debian/Ubuntu 示例）：

```bash
sudo apt-get install -y libgtk-3-0 libdbus-glib-1-2 libasound2 libx11-xcb1 \
  libxcomposite1 libxdamage1 libxrandr2 libxtst6 libxss1 libgbm1 libnss3 \
  libxfixes3 libxrender1 libxext6 libxkbcommon0 libpango-1.0-0 libcairo2 \
  libatk1.0-0 libatk-bridge2.0-0 libcups2 libdrm2 libxshmfence1 libfontconfig1 libfreetype6
```

## 快速开始

```bash
# 安装引擎（默认取最新稳定 Camoucat release；首次 open 也会自动安装）
mybrowser install

# 启动服务（前台）
mybrowser server
# 或后台守护进程
mybrowser server start --background
mybrowser server status
mybrowser server stop

# CLI（自动探测/拉起本地 server）
mybrowser open https://example.com
mybrowser snapshot
mybrowser click e5
mybrowser type e3 "hello world"
mybrowser fill 'e1=user e2=password'
mybrowser press Enter
mybrowser screenshot --output page.png
mybrowser get-text
mybrowser get-url
mybrowser get-links
mybrowser get-tabs
mybrowser close
```

全局参数：`--user <id>`、`--port <port>`、`--url <base>`、`--format json|text|plain`。

### 显示模式（headless / headed / VNC）

`mybrowser server` 默认以 headless 启动；需要看到浏览器窗口时可选择非 headless 模式（启动时选定，不支持运行时切换）：

```bash
# 默认 headless（无窗口，不依赖 X display）
mybrowser server
mybrowser server start --background

# 非 headless：自动使用节点 TigerVNC 的 display
mybrowser server --headed

# 显式指定 X display（:1 对应 VNC 5901）
mybrowser server --headed --display :1

# 通过 VNC 端口指定，端口 = 5900 + display
mybrowser server --headed --vnc-port 5901   # DISPLAY=:1
mybrowser server --headed --vnc-port 5900   # DISPLAY=:0（系统默认 VNC）
mybrowser server --headed --display default # 等价于 :0

# 显示参数也可放在 server start 之后
mybrowser server start --background --headed --vnc-port 5901

# 保留原 Xvfb 虚拟显示模式（反检测用途，不用于 VNC 观看）
mybrowser server --virtual
```

- `--headed` 未指定 `--display` / `--vnc-port` 时，按顺序查找：`/etc/cm-tigervnc/display` → `/etc/cm-tigervnc/port`（换算为 `5900+N → :N`）→ 环境变量 `DISPLAY`；Linux 上还要求 `/tmp/.X11-unix/X<N>` 存在，否则启动报错。
- `--display/--vnc-port` 只能和 headed 模式搭配（`--headed` 或 `MYBROWSER_HEADLESS=false`），与 headless/virtual 同时使用会报错。
- `--display` / `--vnc-port` 分别对应环境变量 `MYBROWSER_DISPLAY` / `MYBROWSER_VNC_PORT`；若 TigerVNC 需要 X11 cookie，可设置 `MYBROWSER_XAUTHORITY` 指定 `XAUTHORITY` 文件路径。
- `mybrowser server status` 与 `GET /health` 会返回实际生效的 `displayMode`、`display`、`vncPort`。

## CLI 命令

| 命令 | 说明 |
|---|---|
| `open <url>` | 新建标签页打开 URL 并设为当前标签页（支持 `--session-key`、`--viewport WxH`、`--geo`、`--locale`、`--proxy-*`） |
| `close [tabId]` | 关闭标签页（默认当前标签页） |
| `navigate <url>` | 当前标签页导航 |
| `snapshot [--offset N]` | 生成无障碍风格快照与 `eN` refs |
| `click <ref\|selector>` | 点击元素（`--selector` 可显式传 CSS） |
| `type <ref\|selector> <text>` | 清空并输入文本 |
| `fill 'e1=user e2=password'` | 批量填充多个字段 |
| `hover <ref\|selector>` | 悬停 |
| `press <key>` | 按键（如 `Enter`、`Tab`、`Control+a`） |
| `scroll <up\|down\|left\|right> [--amount N]` | 滚动 |
| `select <ref\|selector> <value>` | 选择 `<select>` 选项（value/label/text 匹配） |
| `wait <selector> [--timeout ms] [--state visible]` | 等待元素状态 |
| `eval <expression>` | 在页面执行 JavaScript 表达式 |
| `screenshot [--output file]` | 截图（PNG） |
| `get-url` / `get-text` / `get-links` / `get-tabs` | 读取当前 URL / 正文 / 链接 / 标签页列表 |
| `back` / `forward` / `refresh` | 历史前进后退与刷新 |
| `extract-structured @schema.json` | 按 JSON schema 做确定性结构化提取（不执行任意 JS） |
| `cookie export\|import\|list\|clear` | Cookie 导入导出（见下文） |
| `session save\|load\|list\|delete` | 本地会话管理（见下文） |
| `run <file\|-> [--continue-on-error]` | 执行流水线脚本（每行一条命令） |
| `install` | 下载/更新并改名 Camoucat 引擎 |
| `server [start [--background] [--headed] [--display :N\|default] [--vnc-port P] [--virtual]\|stop\|status]` | 服务生命周期；默认 headless，`--headed` 可选非 headless（见「显示模式」） |
| `health` / `info` / `version` | 诊断信息 |

### 流水线脚本

```bash
cat > flow.txt <<'SCRIPT'
# 注释行会跳过
open https://example.com
snapshot
click e5
type e3 "hello world"
screenshot --output result.png
close
SCRIPT

mybrowser run flow.txt
mybrowser run flow.txt --continue-on-error
echo "get-url" | mybrowser run -
```

## Cookie 导入导出

```bash
# 导出当前标签页 cookie（Playwright JSON 数组）到文件（0600）
mybrowser cookie export --path cookies.json
# 导出为 Netscape cookie 文件（curl / yt-dlp 通用）
mybrowser cookie export --path cookies.txt --file-format netscape
# 直接打印（--format json 输出数组）
mybrowser cookie list --format json

# 导入（自动识别 Playwright JSON 数组 / {cookies:[...]} / Netscape 文本；`-` 读 stdin）
mybrowser cookie import cookies.txt
mybrowser cookie import cookies.json
cat cookies.txt | mybrowser cookie import -

# 清空当前标签页所在浏览器上下文的所有 cookie
mybrowser cookie clear
```

- JSON 字段：`name`、`value`、`domain`（或 `url`）、`path`、`expires`、`httpOnly`、`secure`、`sameSite`
- `expires` 缺省或 `-1` 按会话 cookie 处理；超过 400 天的过期时间截断为 399 天（Firefox 159 会静默丢弃超过 400 天的 cookie）
- 一次最多导入 500 条；`sameSite` 自动归一化（`strict`/`lax`/`no_restriction` 等）
- 导出 JSON 中 `expires` 为秒级 Unix 时间戳，`-1` 表示会话 cookie

## 会话保存 / 加载

会话文件保存在 `~/.mybrowser/sessions/<name>.json`（权限 0600，格式与 camofox-browser v1 兼容）：

```bash
mybrowser session save gmail            # 保存当前标签页 cookie
mybrowser session load gmail            # 把会话 cookie 导入当前标签页
mybrowser session list                  # 列出本地会话（name/size/modified）
mybrowser session delete gmail --force  # 删除（非交互环境必须 --force）
```

文件结构：`version: 1`、`sessionName`、`userId`、`tabId`、`savedAt`、`cookies`（`localStorage`/`sessionStorage` 保留为 null 占位）。也兼容直接读取纯 JSON cookie 数组文件。

## 引擎下载与改名

安装目录默认 `~/.mybrowser/engine`（`MYBROWSER_HOME` 改根目录，`MYBROWSER_INSTALL_DIR` 直接指定引擎目录）。

安装流程（`camoufox-pkgman` 的分叉 `brand` 模块）：

1. 从 `daijro/camoucat` 选择当前平台架构的 `camoucat-<version>-<release>-<os>.<arch>.zip`（兼容旧 `camoufox-*` 资产名）；默认取最新非 prerelease，可用 `MYBROWSER_ENGINE_VERSION=159.0-beta.52` 固定任意版本（允许 prerelease）
2. 16 路并发 HTTP Range 下载（HTTP/1.1、连接不复用、10 次退避重试）；失败自动回退单流下载。`MYBROWSER_GH_PROXY` 可设置镜像前缀
3. 解压到 staging 后只改**进程可见**的名字：
   - Linux：删除 `camoucat` 包装/重复文件，把真实 ELF `camoucat-bin` → `mybrowser`
   - macOS：`Camoucat.app` → `MyBrowser.app`、`Contents/MacOS/camoucat` → `mybrowser`，同步 `Info.plist` 与 helper 可执行文件，随后 ad-hoc 重签
   - Windows：`camoucat.exe` → `mybrowser.exe`
   - **资源文件不改名**：`camoucat.cfg`、addons 的 `camoucat-seed` 等被 `omni.ja` 内部路径直接引用，改名会导致引擎启动挂起；它们不是进程，不会出现在 `ps` / `/proc` 里
4. 写入 `version.json`，原子替换安装目录（保留 `addons/` 与 GeoIP 数据库）

离线/镜像安装：`MYBROWSER_ENGINE_ZIP=/path/to/camoucat-....zip mybrowser install`。

> 引擎读取的指纹环境变量名仍为 `CAMOU_CONFIG_*`（预编译二进制内部固定，仅改文件名无法改变）；同用户进程可读取环境变量，但进程名、命令行、profile 路径都不会出现 `camoufox` / `camoucat`。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `MYBROWSER_HOME` | `~/.mybrowser` | 数据根目录（engine/profiles/sessions/runtime/logs/screenshots） |
| `MYBROWSER_INSTALL_DIR` | `$MYBROWSER_HOME/engine` | 引擎安装目录 |
| `MYBROWSER_HOST` | `127.0.0.1` | 监听地址 |
| `MYBROWSER_PORT` / `PORT` | `9377` | 监听端口 |
| `MYBROWSER_AUTH_MODE` | `auto` | `auto`（回环免鉴权，非回环需要 key）/ `required` / `disabled`（仅回环） |
| `MYBROWSER_API_KEY` | 空 | 受保护接口的 Bearer token |
| `MYBROWSER_ADMIN_KEY` | 空 | 预留（`/stop` 管理接口） |
| `MYBROWSER_ALLOW_PRIVATE_NETWORK` | 回环绑定为 true，否则 false | 是否允许访问 loopback/私有网段/元数据地址 |
| `MYBROWSER_HEADLESS` | `true` | `true`（默认 headless）/ `false`（headed）/ `virtual`（Linux Xvfb） |
| `MYBROWSER_DISPLAY` | 未设置 | headed 模式的 X display，如 `:1`；`default` = `:0` |
| `MYBROWSER_VNC_PORT` | 未设置 | headed 模式按 VNC 端口指定 display（`5900 + N`，如 `5901` → `:1`） |
| `MYBROWSER_XAUTHORITY` | 未设置 | headed 模式传给浏览器的 `XAUTHORITY` 路径（TigerVNC 需要 X11 cookie 时使用） |
| `MYBROWSER_MAX_SESSIONS` | `50` | 最大浏览器进程数 |
| `MYBROWSER_MAX_TABS` | `10` | 每个会话最大标签页数 |
| `MYBROWSER_SESSION_TIMEOUT_SECS` | `1800` | 会话空闲清理秒数（最小 60） |
| `MYBROWSER_MAX_SNAPSHOT_CHARS` | `80000` | 快照最大字符数 |
| `MYBROWSER_MAX_BODY_BYTES` | `524288` | 请求体上限（cookie 批量导入最多 500 条） |
| `MYBROWSER_OS` | 未设置（随机） | 指纹伪装 OS，逗号分隔：`windows,macos,linux` |
| `MYBROWSER_HUMANIZE` | 未设置 | 设置后启用指针轨迹人性化 |
| `MYBROWSER_ENGINE_VERSION` | 最新稳定 | 固定引擎 release（如 `159.0-beta.52`，允许 prerelease） |
| `MYBROWSER_ENGINE_ZIP` | 未设置 | 使用本地已有 zip 安装引擎 |
| `MYBROWSER_GH_PROXY` | 未设置 | GitHub 下载镜像前缀，如 `https://ghfast.top` |
| `MYBROWSER_CLI_USER` | `cli-default` | CLI 默认用户 |
| `MYBROWSER_URL` | 未设置 | CLI 直连的 server base URL |

## HTTP API（核心）

默认地址 `http://127.0.0.1:9377`。需要鉴权时加 `Authorization: Bearer $MYBROWSER_API_KEY`。

- `GET /health`（含 `displayMode` / `display` / `vncPort`）、`GET /api/version`、`GET /presets`
- `POST /tabs` `{userId, sessionKey?, url?, preset?, locale?, proxy?:{host,port,username,password}, proxyProfile?, geoMode?, viewport?:{width,height}}` → `{tabId, targetId, url}`
- `GET /tabs?userId=`、`DELETE /tabs/:tabId?userId=`、`DELETE /sessions/:userId`
- `POST /tabs/:tabId/navigate` `{userId, url}`
- `GET /tabs/:tabId/snapshot?userId=&offset=` → `{url, title, snapshot, refsCount, truncated, totalChars, ...}`
- `POST /tabs/:tabId/click|hover` `{userId, ref?, selector?}`
- `POST /tabs/:tabId/type` `{userId, ref?, selector?, text}`
- `POST /tabs/:tabId/press` `{userId, key}`
- `POST /tabs/:tabId/scroll` `{userId, direction, amount?}`
- `POST /tabs/:tabId/select` `{userId, ref?, selector?, value}`
- `POST /tabs/:tabId/wait` `{userId, selector?, timeout?, state?}`
- `POST /tabs/:tabId/evaluate` `{userId, expression}` → `{ok, result}`
- `GET /tabs/:tabId/screenshot?userId=` → `{ok, format, base64, bytes}`
- `GET /tabs/:tabId/stats?userId=`
- `POST /tabs/:tabId/back|forward|refresh`
- `POST /tabs/:tabId/extract-structured` `{userId, schema}`
- `GET /tabs/:tabId/cookies?userId=` → cookie 数组（Playwright 格式）
- `POST /tabs/:tabId/cookies` / `POST /tabs/:tabId/restore-cookies` `{userId, cookies}` → `{ok, tabId, count}`
- `DELETE /tabs/:tabId/cookies?userId=` → 清空该上下文 cookie
- `POST /sessions/:userId/cookies` `{cookies, tabId?}` → `{ok, userId, tabId, count}`（不传 tabId 时要求该用户恰好只有一个标签页）
- 兼容旧路径：`POST /import-cookies` `{userId, tabId, cookies}`、`POST /export-cookies` `{userId, tabId}`

示例：

```bash
curl -s http://127.0.0.1:9377/health
curl -s -X POST http://127.0.0.1:9377/tabs \
  -H 'Content-Type: application/json' \
  -d '{"userId":"agent1","url":"https://example.com"}'
curl -s 'http://127.0.0.1:9377/tabs/<tabId>/snapshot?userId=agent1'
```

错误响应统一为 `{"error": "..."}`，HTTP 状态码区分 400/401/403/404/409/500/504。

## 数据目录与架构

```
~/.mybrowser/
├── engine/          # Camoucat 引擎（改名 mybrowser）
├── profiles/        # <userId>/<sessionKey>/ 持久化 Firefox profile + .fingerprint.json
├── sessions/        # session save 的 JSON 文件（0600）
├── runtime/         # 守护进程 pid、当前标签页、临时截图
├── logs/            # server-<port>.log
└── screenshots/     # CLI screenshot 默认输出目录
```

```
crates/mybrowser-core/    # 配置、引擎安装/启动、会话池、标签页操作、快照/refs、cookie 规范化
crates/mybrowser-server/  # axum REST 服务、鉴权、空闲清理
crates/mybrowser-cli/     # clap CLI、server 自启动/守护进程、流水线、cookie/session 文件
vendor/camoufox-rust/     # 分叉自 Pedrvisk/camoufox-rust（MPL-2.0），改名为 mybrowser
```

- 每个 `(userId, sessionKey)` 对应一个 Camoucat 进程；同 key 复用 profile，首次会生成并缓存指纹（`.fingerprint.json`）
- 每个标签页一把异步锁，操作串行；`open` 后 CLI 把 active tab 记录在 `~/.mybrowser/runtime/active-tab-<user>`
- 服务默认 30 秒巡检一次，关闭超过 `MYBROWSER_SESSION_TIMEOUT_SECS` 的空闲会话

## 安全

- 默认只绑定 `127.0.0.1`；非回环绑定在 `auto` 模式必须配置 `MYBROWSER_API_KEY`，否则启动失败
- `MYBROWSER_AUTH_MODE=disabled` 只允许回环绑定
- 非回环且未显式设置 `MYBROWSER_ALLOW_PRIVATE_NETWORK=true` 时，拒绝导航到 loopback、私有网段、链路本地与云元数据地址；仅允许 `http`/`https`/`about:blank`
- 默认请求体上限 512KB；cookie 单次导入上限 500 条
- Cookie / 会话文件使用 0600 权限；错误响应不泄露内部堆栈

## CI 与发布

- `.github/workflows/ci.yml`：push 分支 / PR / 手动触发，在 **ubuntu-22.04 与 macos-15-intel** 矩阵上运行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、项目 crate 单元测试，并构建/运行 `mybrowser --version` 冒烟
- `.github/workflows/release.yml`：push tag `v*` 或手动触发（填写 tag），先调用 CI 通过 fmt/clippy/test，再在 `ubuntu-22.04` 上构建 `x86_64-unknown-linux-gnu` release，生成：
  - `mybrowser-<version>-linux-x86_64.tar.gz`（含 `mybrowser` 二进制、README、LICENSE）
  - `mybrowser-<version>-linux-x86_64.tar.gz.sha256`
  - GitHub Release（标题 `mybrowser <version>`）
- 发版：修改 `Cargo.toml` 版本号并提交后 `git tag v0.1.2 && git push origin v0.1.2`；或在 Actions 页面手动触发 Release 并填写 tag
- 发布包不包含 Camoucat 引擎（约 1.3GB）；首次运行 `./mybrowser install` 自动下载并改名，或设置 `MYBROWSER_ENGINE_ZIP` 离线安装

## 当前进度与验证

- [x] P0：引擎下载/离线安装、改名、原生 Juggler 启动验证
- [x] P1：CLI + server、后台守护/自动启动、会话池、快照/refs、核心浏览/交互/内容命令、鉴权、空闲清理、结构化提取、流水线
- [x] Cookie 导入导出（Playwright JSON + Netscape cookie 文件）、本地会话 save/load/list/delete
- [ ] P2：下载/资源提取、搜索宏、GEO/代理会话覆盖（当前支持 locale 与 sessionKey 代理一致）、console/errors、trace、OpenClaw 兼容、auth vault、Camoucat 159 字体分组/启动 prefs 完整对齐

**已实测 macOS x86_64（Camoucat 159.0-beta.48）**：`install` 改名与重签、`server start --background`/`stop`/自动拉起、`open`、`snapshot` 生成 `eN`、`click`/`type`/`fill`/`hover`/`press`/`select`/`scroll`/`wait`/`eval`、`screenshot`、`get-url`/`get-text`/`get-links`/`get-tabs`、`navigate`/`back`/`forward`/`refresh`、`extract-structured`、`run` 流水线、`close` 后浏览器进程退出；`ps` 无 `camoufox`/`camoucat`（仅 `MyBrowser.app/.../mybrowser`）。Cookie 导出/导入（Playwright JSON 与 Netscape，含 HttpOnly、会话 cookie、超长过期时间截断）、`cookie clear`、`session save/load/list/delete`（文件权限 0600）以及 `/sessions/:userId/cookies` 等接口均已用真实浏览器验证。

**已实测 Linux x86_64（Docker Debian bookworm 容器，Camoucat 159.0-beta.48）**：同一归档本地安装路径，`engine/` 根目录仅保留必需的 `camoucat.cfg` 资源文件（被 `omni.ja` 引用），可执行文件只剩 `mybrowser`；`open`（首次 ~1.4–2.8s）、`snapshot`/`click`/`type`/`eval`/`screenshot` 正常；`/proc/<pid>/exe` 与 `/proc/*/cmdline` 扫描无 `camoucat`/`camoufox`，所有浏览器主/子进程均可执行路径 `.../engine/mybrowser`。

**已知限制（P2）**：Camoucat 159 字体分组（`fonts/groups.json`）与启动 prefs（`CAMOU_PREFS_*`）尚未完全对齐旧 Rust 驱动的字体/fingerprint 风格；Linux 目前依赖系统 fontconfig 回退，反检测字体一致性仍待补齐。会话文件暂只保存 cookie（不保存 localStorage/sessionStorage）。

> Linux 字体说明：引擎启动时会设置 `FONTCONFIG_PATH=<install_dir>/fontconfig/<target_os>`（目录名为 `windows` / `macos` / `linux`，不是 `win` / `mac` / `lin`），其 `fonts.conf` 使用 `<dir prefix="cwd">fonts</dir>`。因此浏览器进程的 cwd 必须是引擎安装目录（包含 `fonts/`），否则中文字符会显示为方块；launcher 已在启动时自动设置该工作目录并修正 fontconfig 目录名。

## License 与致谢

- 本项目基于 [MPL-2.0](LICENSE) 许可
- 参考项目：[redf0x1/camofox-browser](https://github.com/redf0x1/camofox-browser)（MIT）
- Rust 驱动分叉自 [Pedrvisk/camoufox-rust](https://github.com/Pedrvisk/camoufox-rust)（MPL-2.0），见 `vendor/camoufox-rust/LICENSE.md`
- 浏览器引擎：[daijro/camoucat](https://github.com/daijro/camoucat)（原 Camoufox，MPL-2.0）
