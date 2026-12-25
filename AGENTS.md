# AGENTS.md

本仓库是 `mybrowser`：Rust 重写的反检测浏览器 CLI + Server（参考 redf0x1/camofox-browser，原生 Juggler 驱动 Camoucat 引擎）。面向 Agent 的协作规则如下。

## ⛔ 硬性约束：push / 发布前必须取得用户明确授权

**未经用户明确同意，禁止执行 `git push`（任何分支、任何 tag、`--force-with-lease`、删除远程分支等），也禁止触发/修改 GitHub Release 或手动触发 Release 工作流。**

- 每一次 push 之前都必须先向用户说明：**要推哪个仓库、哪个分支/标签、哪些提交、会产生什么影响**，并得到明确的「可以 / 同意」。
- **上一次同意不默认延续到下一次**：换了提交、换了分支、换了 tag、加了新改动后再次 push，都要重新确认。
- 推送 tag（如 `v0.1.0`）会触发 `.github/workflows/release.yml` 创建 GitHub Release，属于对外发布动作，同样必须单独确认。
- 以下本地操作**不需要**授权：`cargo build/test/clippy/fmt`、`git add/commit`、本地修改、只读的 `git status/log/diff`。
- 严禁把密钥、token、cookie、真实账号密码写入仓库、提交信息或日志。

## 项目结构

```
crates/mybrowser-core/     # 配置、引擎安装/启动、会话池、标签页操作、快照/refs、cookie 规范化
crates/mybrowser-server/   # axum REST 服务、鉴权、空闲清理
crates/mybrowser-cli/      # clap CLI、server 自启动/守护进程、流水线、cookie/session 文件
vendor/camoufox-rust/      # 分叉自 Pedrvisk/camoufox-rust（MPL-2.0），已改名为 mybrowser
.github/workflows/         # ci.yml（fmt/clippy/test）、release.yml（tag 发布 Linux x86_64）
```

## 构建、检查与测试

提交前必须通过（CI 同样执行这些步骤）：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --locked -p mybrowser-core -p mybrowser-server -p mybrowser-cli -p camoufox-pkgman
```

Release 构建冒烟：

```bash
cargo build --release --locked -p mybrowser-cli
./target/release/mybrowser --version
```

真实浏览器集成验证（可选，需要下载约 1.3GB 引擎）：

```bash
MYBROWSER_ENGINE_ZIP=/path/to/camoucat-...zip ./target/debug/mybrowser install
./target/debug/mybrowser server start --background
./target/debug/mybrowser open http://127.0.0.1:8000/
./target/debug/mybrowser snapshot
```

## 编码约定

- Rust edition 2021，`rustfmt` 格式化；Clippy 禁止 warnings（`-D warnings`），不要用 `unwrap()` 处理可失败输入（测试/示例除外）。
- `mybrowser-core` 用 `thiserror` 的 `Error` 枚举，HTTP 状态码由 `Error::status()` 决定；server 通过 `ApiError` 输出 `{"error": "..."}`。
- CLI 用 `anyhow` 组织错误；对外输出支持 `--format json|text|plain`，`json` 输出必须可被脚本解析。
- 日志用 `tracing`，不要用 `println!` 打调试信息（CLI 正常输出除外）。
- 不新增不必要的依赖；升级/新增依赖必须同步更新 `Cargo.lock` 并跑全量检查。
- 面向用户的行为/命令/接口/环境变量变更需同步更新 `README.md`。

## 引擎改名约束（重要）

- 只改**进程可见**的名字：Linux `camoucat-bin` → `mybrowser`（并清理同名 `camoucat` 重复/包装文件）；macOS `Camoucat.app` → `MyBrowser.app`、主/helper 可执行文件改名并 ad-hoc 重签；Windows `camoucat.exe` → `mybrowser.exe`。
- **不要递归改资源文件名**：`camoucat.cfg` 被 `omni.ja` 中的 `general.config.filename` 引用，改名会导致引擎启动挂起；`addons/UBO/camoucat-seed` 同理。它们不是进程，不会出现在 `ps` / `/proc` 中。
- 改完安装逻辑后必须跑 `camoufox-pkgman` 的 brand 测试；如升级 Camoucat 版本，要先用真实归档验证目录结构、启动与进程扫描无 `camoucat` / `camoufox`。
- 并发分片下载必须每个任务独立打开目标文件（不要 `try_clone`，Unix 下共享文件偏移会写坏归档），并保留本地分片下载完整性单测。

## Cookie / 会话约定

- Cookie 导入遵循 Playwright JSON 形状，也支持 Netscape 文件；单次最多 500 条。
- `expires` 缺省或 `-1` 表示会话 cookie（不要向 Firefox 传负过期时间）；超过 400 天的过期时间截断为 399 天（Firefox 159 会静默丢弃）。
- 会话文件位于 `~/.mybrowser/sessions/<name>.json`，权限 0600，保持 v1 兼容格式；会话名只允许 `[A-Za-z0-9._-]+`。

## 提交与 PR

- 使用 Conventional Commits：`feat:`、`fix:`、`docs:`、`ci:`、`chore:`、`refactor:`、`test:`。
- 每次提交只做单一逻辑改动；格式化改动与功能改动能分开就分开。
- 提交信息用中文或英文均可，说明变更动机与影响。
- 版本号位于根 `Cargo.toml` 的 `[workspace.package] version`（各 crate 使用 `workspace = true`）；发版需同步更新版本并提交。

## 发版流程

1. 更新 `Cargo.toml` 的 `workspace.package.version` 并提交。
2. **征得用户明确同意后**再打 tag 并推送：
   ```bash
   git tag v0.1.0
   git push origin v0.1.0
   ```
3. `release.yml` 会先运行 CI，再在 `ubuntu-22.04` 构建 `x86_64-unknown-linux-gnu` release，发布：
   - `mybrowser-<version>-linux-x86_64.tar.gz`
   - `mybrowser-<version>-linux-x86_64.tar.gz.sha256`
4. 也可在 Actions 页面手动触发 Release 并填写 tag（同样属于对外发布，需用户确认）。

## 已知限制（改动时注意）

- Camoucat 159 字体分组（`fonts/groups.json`）与启动 prefs（`CAMOU_PREFS_*`）尚未与旧 Rust 驱动的字体/fingerprint 逻辑完全对齐；Linux 依赖系统 fontconfig 回退。
- Linux 下 `FONTCONFIG_PATH=<install_dir>/fontconfig/<target_os>` 的 `fonts.conf` 用 `<dir prefix="cwd">fonts</dir>`；启动浏览器必须把 cwd 设为引擎安装目录（`PreparedLaunch::working_dir()`），并且 fontconfig 子目录名要用 `windows/macos/linux`（`OsName::fontconfig_dir_name()`，不是 `win/mac/lin`），否则找不到 `fonts/`、中文显示为方块。
- 会话文件目前只保存 cookie，不保存 localStorage / sessionStorage。
- `MYBROWSER_HEADLESS=false`（或 `--headed`）在 Linux 上需要可用 X display：默认从 `/etc/cm-tigervnc/{display,port}` 或继承的 `$DISPLAY` 自动发现，也可用 `--display :N` / `--vnc-port 5900+N` 显式指定，并用 `MYBROWSER_XAUTHORITY` 提供需要的 X11 cookie；无 X11 时可用 `--virtual` 走 Xvfb，或保持默认 headless。
