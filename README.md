# BiliMusic (`bilimusic-tui`)

基于 Rust 构建的 Linux / GNOME 原生哔哩哔哩终端音乐播放器。

采用 **后台守护进程（`bilimusicd`）+ 终端交互客户端（`bilimusic`）** 分离架构：关闭终端窗口后音乐继续在后台流畅播放，原生接入 PipeWire / GStreamer 音频管线、GNOME 顶栏媒体控制（MPRIS 2.2）以及 GNOME Keyring 凭证安全存储。

---

## 核心特性

- **后台常驻播放（Daemon + Client）**
  - `bilimusicd` 作为用户级 D-Bus / systemd 服务在后台运行，终端关闭不中断播放；随时重新打开 `bilimusic` 或通过 GNOME 顶栏点击封面即可无感恢复界面。
  - 原生 GStreamer (`playbin3`) + PipeWire 音频输出，支持 DASH 高品 / 无损 / 杜比音质选择、实时进度拖拽、断流自动断点恢复。
- **16-bit 像素唱机（Kitty Graphics Protocol）**
  - 首页中央内置 16-bit 独立游戏风格像素唱机，提供 **黑胶唱片 / 复古磁带 / 镭射 CD** 三种模式（`v`/`V` 键或鼠标点击即时切换）。
  - 播放时按离散节拍旋转并飘动像素音符，暂停时定格、黑胶唱臂自动抬起归位并亮起 `PAUSE` 像素牌；在 Kitty / Ghostty / WezTerm 下以 4× 整数倍锐利输出，在普通终端自动回退半块字符渲染。
  - 通过 `TIOCGWINSZ` 自动适配终端真实像素宽高比，专辑封面圆角渲染零变形。
- **逐字卡拉 OK 歌词**
  - 多源歌词引擎（网易云逐字 YRC / LRC、B 站 CC 字幕等），支持逐字染色扫过、双语翻译开关（`t`）、`±200ms` 歌词偏移微调（`[`/`]`）及本地缓存。
- **完整曲库与发现体验**
  - **搜索**：支持 B 站视频音乐（42 条/页）、歌单/合集、直接输入 `BV` 号直达，以及本地歌单检索；支持多 P 视频分集浏览与入队。
  - **发现与漫游**：内置热歌榜、音乐区推荐以及基于当前歌曲的无限漫游（`R`）。
  - **音乐库**：基于 SQLite 的本地「我喜欢的」、自建本地歌单、最近播放历史、队列持久化，以及登录后的 B 站收藏夹浏览与一键转存。
- **安全登录与桌面集成**
  - 支持 **B 站 App 扫码登录** 与 **短信验证码登录**，Cookie 加密存储于 GNOME Keyring（`oo7`），并支持登录态自动刷新。
  - 完整实现 MPRIS 2.2（支持 GNOME 顶栏媒体卡片 / `Media Controls` 扩展显示封面、切歌、拖拽进度条与点击封面唤起终端）。
  - 内置 6 套配色主题（苹果玫瑰、摩卡紫粉、北欧极光、复古琥珀、赛博霓虹、终端原生），像素唱机色板随主题自动联动。

---

## 架构概览

```text
bilimusic-tui
├── crates/core     # B 站 WBI/Web API、扫码/短信鉴权、Keyring、歌词引擎、SQLite 曲库与配置
├── crates/daemon   # bilimusicd：GStreamer/PipeWire 播放引擎、MPRIS 2.2、Session D-Bus 控制面
├── crates/tui      # bilimusic：ratatui 界面、16-bit 像素唱机、Kitty 图形协议渲染与 CLI 子命令
├── packaging/      # Fedora RPM spec、systemd 用户服务、.desktop 与 SVG 图标
└── scripts/        # 本地安装脚本与离线可复现 RPM 构建脚本
```

---

## 安装

### 方式一：Fedora RPM 包安装（推荐）

前往 [Releases](https://github.com/sh1j13/bilimusic-tui/releases) 下载 `bilimusic-0.1.0-1.fc45.x86_64.rpm`，执行：

```bash
sudo dnf install ./bilimusic-0.1.0-1.fc45.x86_64.rpm
```

推荐使用 **Kitty** 终端以获得最锐利的 16-bit 像素唱机与高清圆角封面体验：

```bash
sudo dnf install kitty
```

### 方式二：从源码编译安装

#### 系统依赖（Fedora）

```bash
sudo dnf install cargo rust gcc pkgconf-pkg-config \
  gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-good gstreamer1-plugins-bad-free pipewire-gstreamer
```

#### 编译并安装到 `~/.local/bin`

```bash
git clone https://github.com/sh1j13/bilimusic-tui.git
cd bilimusic-tui
cargo build --release --workspace
./scripts/install-local.sh
```

### 方式三：自行构建 Fedora RPM 包

```bash
sudo dnf install rpm-build desktop-file-utils systemd-rpm-macros
./scripts/build-rpm.sh
```

构建完成后可在 `~/rpmbuild/RPMS/x86_64/` 与 `~/rpmbuild/SRPMS/` 获取二进制 RPM 与 SRPM 包。

---

## 快速使用

直接启动终端界面（若后台 `bilimusicd` 未运行会自动拉起）：

```bash
bilimusic
```

常用 CLI 快捷控制命令（适合绑定桌面快捷键或脚本调用）：

```bash
bilimusic toggle   # 播放 / 暂停
bilimusic next     # 下一首
bilimusic prev     # 上一首
bilimusic status   # 查看当前播放状态
bilimusic quit     # 停止后台守护进程
bilimusic --multi  # 允许同时开启多个 TUI 窗口
```

---

## 常用快捷键

| 按键 | 功能 |
| --- | --- |
| `1` ~ `6` / `Tab` | 切换页面（首页 / 搜索 / 音乐库 / 播放队列 / 歌词 / 设置） |
| `7` / `u` | 账号页 / 弹出 B 站扫码登录 |
| `空格` | 播放 / 暂停 |
| `n` / `p` | 下一首 / 上一首 |
| `←` / `→` | 快退 / 快进 5 秒（设置页中用于切换选项） |
| `+` / `-` / `m` | 音量增减 5% / 静音 |
| `s` | 切换播放模式（顺序 / 列表循环 / 单曲循环 / 随机） |
| `v` / `V` | 切换 16-bit 像素唱机（黑胶唱片 / 复古磁带 / 镭射 CD） |
| `c` | 循环切换 6 套界面主题 |
| `/` | 聚焦搜索框（支持关键词、歌单、本地曲库与 `BV` 号） |
| `j` / `k` / `回车` | 上下移动 / 播放或打开 |
| `a` / `A` | 加入队列 / 全部加入队列 |
| `f` / `b` | 喜欢 / 加入本地歌单 |
| `P` / `R` | 打开多 P 分集 / 开启无限漫游 |
| `l` / `t` / `[` `]` | 歌词页 / 切换翻译 / 切换子页签或微调歌词偏移 |
| `?` / `q` / `Q` | 快捷键帮助 / 关闭界面后台播放 / 彻底退出服务 |

同时全面支持鼠标操作：顶栏标签切换、点击像素唱机标签、列表双击播放、滚轮滚动、进度条点击与拖拽。

---

## 配置与数据目录

遵循 XDG 规范：

- 配置文件：`~/.config/bilimusic/config.toml`
- 曲库与歌单数据库：`~/.local/share/bilimusic/library.db`
- 封面与歌词缓存：`~/.cache/bilimusic/`

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
