# PxPaste

**简体中文** · [English](README.en.md)

PxPaste 是一款适用于 Windows 和 macOS 的桌面工具，支持截图、标注、OCR 文字识别、滚动长截图、录屏和桌面贴图。应用界面支持简体中文和英文。

## 下载与使用

在 GitHub Releases 下载适合你的系统和处理器的安装包。[下载最新版](https://github.com/billguocs/pxpaste/releases/latest)

| 平台 | 下载文件 |
| --- | --- |
| Windows x64 | 便携版 ZIP、MSI 安装包或 EXE 安装包 |
| macOS Apple Silicon | 文件名含 `aarch64-apple-darwin` 的 DMG |
| macOS Intel | 文件名含 `x86_64-apple-darwin` 的 DMG |

启动后，左键单击托盘图标打开主面板，右键打开操作菜单并查看快捷键。快捷键可在主面板的「设置」中修改。新用户可按「新手引导」试一次截图和粘贴；老用户也可在「概览」随时打开。

## 截图历史与备份

更新和保存设置不会自动删除历史。要清理旧记录，请在「设置 → 截图历史」输入要保留的条数，先预览，再点「备份并清理」。置顶不受影响；「撤销最近移除」可恢复最近一次清理或单条移除，即使应用已重启。也可在「历史 → 最近删除」查看缩略图并逐张恢复。备份位于应用数据目录的 `history-backups`，包括数据库和截图文件；撤销记录也保留在本机，因此这一步不会立即腾出磁盘空间。

## 工作区架构

- **`crates/core`** 负责混合 DPI 多屏坐标映射、负坐标副屏和透明遮罩。提供不可变的 `ImageDocument`、源像素坐标标注、最多 200 步撤销与重做、纯 Rust 软件合成、贴图分组与恢复、SQLite 和原子文件存储、可取消的 AI 任务和按白名单进行的三方配置合并。
- **`crates/media`** 使用 `rxing` 解码 13 种二维码和工业条码格式，提供智能擦除、自动马赛克、横向和纵向长截图拼接及回退裁剪。支持分段录屏、GIF/WebP/MP4 导出、编码预览和 PDF 1.4 分页导出。表格可导出为 CSV 或 XLSX，文档可导出为 Markdown、LaTeX 或 DOCX，公式可转换为 LaTeX、MathML、Typst、AsciiMath 或 Word OMML，也支持翻译回填。
- **`crates/platform`** 提供各平台的原生接口。Windows 使用 DXGI 桌面复制与 GDI 回退、每显示器 DPI v2、DWM 窗口吸附、UI Automation 控件吸附、`PrintWindow` 实时捕获、WinRT OCR 和语音合成、WASAPI 回环录音。macOS 使用 CoreGraphics、Vision 离线 OCR、AppKit 剪贴板和语音合成，以及系统录屏权限。
- **`crates/app`** 提供共享应用状态 `AppState`、在工作线程中运行的截图会话、过期结果丢弃、贴图与分组、工作台、长截图、录屏、AI 服务和命令行入口。
- **`crates/desktop`（`pxpaste`）** 使用 Rust 和 Iced 0.14 实现截图、贴图、悬浮工具栏、主面板、长截图和录屏窗口。提供原生托盘、全局快捷键、文件对话框和中英双语界面，并支持 `--ocr`、`--decode-barcode`、`--capture`、`--pin-clipboard` 和 `--dashboard` 等命令行参数。

## 构建、测试与打包

以下命令适用于 Windows。

```powershell
# 检查环境
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\check-environment.ps1

# 检查格式和 Clippy，并运行工作区测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 启动到托盘，或直接打开主面板
cargo run -p pxpaste
cargo run --release -p pxpaste -- --dashboard

# 打包便携版 ZIP、WiX v4/v5 MSI 和 NSIS 3.x EXE
# 各脚本支持 -SelfSign，用于本地 Authenticode 自签名
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-msi.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1

# 无界面 OCR 和条码识别
.\target\release\pxpaste.exe --ocr sample.png zh-Hans
.\target\release\pxpaste.exe --decode-barcode sample_qr.png
```

Intel 与 Apple Silicon Mac 使用同一条打包命令。

```bash
./scripts/build-macos-bundle.sh
```

## GitHub Actions 发布

`CI` 会在推送到 `main`、提交拉取请求或手动触发时检查格式、运行 Clippy 和工作区测试，再上传以下构建产物。

- `release-windows-x64` 包含便携版 ZIP、MSI、EXE 安装包及各自的 SHA-256 校验文件。
- `release-aarch64-apple-darwin` 包含 Apple Silicon DMG 和对应的校验文件。
- `release-x86_64-apple-darwin` 包含 Intel DMG 和对应的校验文件。

发布时，更新 `Cargo.toml` 中的 `[workspace.package].version` 及 `Cargo.lock`，提交后推送匹配的版本标签。将示例中的 `X.Y.Z` 替换为实际版本号。

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

`Release` 会检查标签是否与工作区版本一致，运行 CI，校验五个发布包的 SHA-256，再使用工作流提供的 `GITHUB_TOKEN` 发布到 GitHub Releases。若需要重试，可以重新运行工作流，或选择已有标签手动触发。

打包脚本从 Cargo 元数据读取版本。Windows 的 CI 安装包未签名。macOS 构建默认采用临时签名，本地打包时可通过 `APPLE_SIGNING_IDENTITY` 指定签名身份。工作流未配置 Apple 公证。
