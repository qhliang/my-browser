# mybrowser

`mybrowser` 是一个 Rust 重写的反检测浏览器 CLI + Server（参考 [redf0x1/camofox-browser](https://github.com/redf0x1/camofox-browser)），底层使用最新的 **Camoucat**（原 Camoufox）Firefox 引擎，通过原生 **Juggler** 协议驱动，不依赖 Node.js / Playwright。

## 核心特性

- **单二进制 CLI + Server**：`mybrowser server` 启动服务，`mybrowser click e5` 等命令自动访问（未启动时自动拉起后台服务）
- **引擎改名**：下载的 Camoucat 引擎在安装时把 `camoucat` / `camoufox` 命名的可执行文件、App 包、目录统一改名为 `mybrowser`，进程遍历只能看到 `mybrowser`
- **原生 Juggler**：纯 Rust 管道驱动（无 Node 进程），启动参数、profile 临时目录都不含上游名称
- **eN 快照与点击**：无障碍风格快照生成 `eN` 引用，页面隔离世界中解析元素并用真实鼠标/键盘事件操作
- **会话隔离**：每个 `userId + sessionKey` 一个持久化 profile 的浏览器进程，多标签页共享，空闲自动清理、LRU 驱逐
- **安全默认**：默认只监听 `127.0.0.1`；非回环绑定要求 `MYBROWSER_API_KEY`；非回环默认阻止私有网段导航

## 安装 / 构建

```bash
cargo build --release -p mybrowser-cli
# 产物: target/release/mybrowser
```

需要 Rust 1.89+。Linux 为第一目标平台（macOS 也可运行）。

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

`mybrowser` 不带子命令时显示帮助。全局参数：`--user <id>`、`--port <port>`、`--url <base>`、`--format json|text|plain`。

### 流水线脚本

```bash
cat > flow.txt <<'SCRIPT'
open https://example.com
snapshot
click e5
screenshot --output result.png
close
SCRIPT
mybrowser run flow.txt
echo "get-url" | mybrowser run -
```

### Cookie 导入导出

```bash
# 导出当前标签页 cookie（Playwright JSON 数组）到文件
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

> 导入时 `expires` 缺省或 `-1` 按会话 cookie 处理（不会把负数过期时间传给 Firefox）；超过 400 天的过期时间会截断为 399 天（Firefox 会静默丢弃超过 400 天的 cookie）。导出 JSON 中 `expires` 为秒级 Unix 时间戳，`-1` 表示会话 cookie。

### 会话保存/加载

会话文件保存在 `~/.mybrowser/sessions/<name>.json`（权限 0600，格式与 camofox-browser v1 兼容：`version/sessionName/userId/tabId/savedAt/cookies`）：

```bash
mybrowser session save gmail           # 保存当前标签页 cookie 到 gmail.json
mybrowser session load gmail           # 把 gmail.json 的 cookie 导入当前标签页
mybrowser session list                 # 列出本地会话（name/size/modified）
mybrowser session delete gmail --force # 删除（非交互环境必须 --force）
```

> 会话文件只保存 cookie（原项目 `localStorage`/`sessionStorage` 字段保留为 null 占位）；登录态通常由 cookie 承载。

## 引擎下载与改名

安装目录默认 `~/.mybrowser/engine`（`MYBROWSER_HOME` 可改根目录，`MYBROWSER_INSTALL_DIR` 直接指定引擎目录）。

安装流程（`camoufox-pkgman` 的分叉 `brand` 模块）：

1. 从 `daijro/camoucat` 选择当前平台架构的 `camoucat-<version>-<release>-<os>.<arch>.zip`（也兼容旧的 `camoufox-*` 资产名）；默认最新非 prerelease，可用 `MYBROWSER_ENGINE_VERSION=159.0-beta.52` 固定任意版本
2. 24 路并发 HTTP Range 下载（GitHub Release 单连接被限速约 100KB/s，多连接快一个数量级）；`MYBROWSER_GH_PROXY` 可设置镜像前缀
3. 解压到 staging，然后只改**进程可见**的名字：
   - Linux：删除 shell 包装脚本 `camoucat`，把真实 ELF `camoucat-bin` → `mybrowser`
   - macOS：`Camoucat.app` → `MyBrowser.app`，`Contents/MacOS/camoucat` → `mybrowser`，同步 `Info.plist`；helper 可执行文件与 `Info.plist` 同步改名；随后 ad-hoc 重签
   - Windows：`camoucat.exe` → `mybrowser.exe`
   - **资源文件不改名**：`camoucat.cfg`、addons 的 `camoucat-seed` 等被 `omni.ja` 内路径直接引用，改名会导致引擎启动挂起；它们不是进程，不会出现在 `ps` / `/proc` 里
4. 写入 `version.json`，原子替换安装目录（保留 `addons/` 与 GeoIP 数据库）

离线/镜像安装：`MYBROWSER_ENGINE_ZIP=/path/to/camoucat-...zip mybrowser install`。

> 说明：引擎读取的指纹环境变量名仍为 `CAMOU_CONFIG_*`（预编译二进制内部固定，仅改文件名无法改变）；同用户进程可读取环境变量，但进程名、命令行、profile 路径都不会出现 `camoufox` / `camoucat`。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `MYBROWSER_HOME` | `~/.mybrowser` | 数据根目录（engine/profiles/downloads/runtime/logs） |
| `MYBROWSER_INSTALL_DIR` | `$MYBROWSER_HOME/engine` | 引擎安装目录 |
| `MYBROWSER_HOST` | `127.0.0.1` | 监听地址 |
| `MYBROWSER_PORT` / `PORT` | `9377` | 监听端口 |
| `MYBROWSER_AUTH_MODE` | `auto` | `auto`（回环免鉴权，非回环需要 key）/ `required` / `disabled`（仅回环） |
| `MYBROWSER_API_KEY` | 空 | 受保护接口的 Bearer token |
| `MYBROWSER_ADMIN_KEY` | 空 | 预留（`/stop` 管理接口） |
| `MYBROWSER_ALLOW_PRIVATE_NETWORK` | 回环绑定为 true，否则 false | 是否允许访问 loopback/私有网段/元数据地址 |
| `MYBROWSER_HEADLESS` | `true` | `true` / `false` / `virtual`（Linux Xvfb） |
| `MYBROWSER_MAX_SESSIONS` | `50` | 最大浏览器进程数 |
| `MYBROWSER_MAX_TABS` | `10` | 每个会话最大标签页数 |
| `MYBROWSER_SESSION_TIMEOUT_SECS` | `1800` | 会话空闲清理秒数 |
| `MYBROWSER_MAX_SNAPSHOT_CHARS` | `80000` | 快照最大字符数 |
| `MYBROWSER_MAX_BODY_BYTES` | `524288` | 请求体上限（cookie 批量导入最多 500 条） |
| `MYBROWSER_OS` | 未设置（随机） | 指纹伪装 OS，逗号分隔：`windows,macos,linux` |
| `MYBROWSER_ENGINE_VERSION` | 最新稳定 | 固定引擎 release（如 `159.0-beta.52`，允许 prerelease） |
| `MYBROWSER_ENGINE_ZIP` | 未设置 | 使用本地已有 zip 安装引擎 |
| `MYBROWSER_GH_PROXY` | 未设置 | GitHub 下载镜像前缀，如 `https://ghfast.top` |
| `MYBROWSER_CLI_USER` | `cli-default` | CLI 默认用户 |
| `MYBROWSER_URL` | 未设置 | CLI 直连的 server base URL |

## HTTP API（核心）

- `GET /health`、`GET /api/version`、`GET /presets`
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

## 工程结构

```
crates/mybrowser-core/    # 配置、引擎安装/启动、会话池、标签页操作、快照/refs
crates/mybrowser-server/  # axum REST 服务、鉴权、空闲清理
crates/mybrowser-cli/     # clap CLI、server 自启动/守护进程、流水线
vendor/camoufox-rust/     # 分叉自 Pedrvisk/camoufox-rust（MPL-2.0），改名为 mybrowser
tests / examples          # P0 引擎安装/启动验证
```

## CI 与发布

- `.github/workflows/ci.yml`：push / PR / 手动触发，运行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、项目 crate 单元测试。
- `.github/workflows/release.yml`：push tag `v*` 或手动触发（填写 tag），先调用 CI 通过 fmt/clippy/test，再在 `ubuntu-22.04` 上交叉目标 `x86_64-unknown-linux-gnu` 构建 release，生成：
  - `mybrowser-<version>-linux-x86_64.tar.gz`（含 `mybrowser` 二进制、README、LICENSE）
  - `mybrowser-<version>-linux-x86_64.tar.gz.sha256`
  - GitHub Release（标题 `mybrowser <version>`）
- 发版：修改 `Cargo.toml` 版本号并提交后 `git tag v0.1.0 && git push origin v0.1.0`；或在 Actions 页面手动触发 Release 并填写 tag。
- 发布包不包含 Camoucat 引擎（约 1.3GB）；首次运行 `./mybrowser install` 自动下载并改名为 `mybrowser`，或设置 `MYBROWSER_ENGINE_ZIP` 离线安装。Linux 预编译要求 glibc 2.35+。

## 当前进度与验证

- [x] P0：引擎下载/离线安装、改名、原生 Juggler 启动验证
- [x] P1：CLI + server、后台守护/自动启动、会话池、快照/refs、核心浏览/交互/内容命令、鉴权、空闲清理、结构化提取、流水线
- [x] Cookie 导入导出（Playwright JSON + Netscape cookie 文件）、本地会话 save/load/list/delete
- [ ] P2：下载/资源提取、搜索宏、GEO/代理会话覆盖（当前支持 locale 与 sessionKey 代理一致）、console/errors、trace、OpenClaw 兼容、auth vault、Camoucat 159 字体分组/启动 prefs 完整对齐

**已实测 macOS x86_64（Camoucat 159.0-beta.48）**：`install` 改名与重签、`server start --background`/`stop`/自动拉起、`open`、`snapshot` 生成 `eN`、`click`/`type`/`fill`/`hover`/`press`/`select`/`scroll`/`wait`/`eval`、`screenshot`、`get-url`/`get-text`/`get-links`/`get-tabs`、`navigate`/`back`/`forward`/`refresh`、`extract-structured`、`run` 流水线、`close` 后浏览器进程退出；`ps` 无 `camoufox`/`camoucat`（仅 `MyBrowser.app/.../mybrowser`）。Cookie 导出/导入（Playwright JSON 与 Netscape，含 HttpOnly、会话 cookie、超长过期时间截断）、`cookie clear`、`session save/load/list/delete`（文件权限 0600）以及 `/sessions/:userId/cookies` 等接口均已用真实浏览器验证。

**已实测 Linux x86_64（Docker Debian bookworm 容器，Camoucat 159.0-beta.48）**：同一归档本地安装路径，`engine/` 根目录仅保留必需的 `camoucat.cfg` 资源文件（被 `omni.ja` 引用），可执行文件只剩 `mybrowser`；`open`（首次 ~1.4–2.8s）、`snapshot`/`click`/`type`/`eval`/`screenshot` 正常；`/proc/<pid>/exe` 与 `/proc/*/cmdline` 扫描无 `camoucat`/`camoufox`，所有浏览器主/子进程均可执行路径 `.../engine/mybrowser`。

**已知待办（P2）**：Camoucat 159 字体分组（`fonts/groups.json`）与启动 prefs（`CAMOU_PREFS_*`）尚未完全对齐旧 Rust 驱动的字体/fingerprint 风格；Linux 目前依赖系统 fontconfig 回退，反检测字体一致性仍待补齐。
