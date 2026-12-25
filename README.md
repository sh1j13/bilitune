# BiliTune (`bilitune`)

基于 Rust 构建的 Linux / GNOME 原生哔哩哔哩终端音乐播放器。

采用 **后台守护进程（`bilituned`）+ 终端交互客户端（`bilitune`）** 分离架构：关闭终端窗口后音乐继续在后台流畅播放，原生接入 PipeWire / GStreamer 音频管线、GNOME 顶栏媒体控制（MPRIS 2.2）以及 GNOME Keyring 凭证安全存储。

---

## 核心特性

- **后台常驻播放（Daemon + Client）**
  - `bilituned` 作为用户级 D-Bus / systemd 服务在后台运行，终端关闭不中断播放；随时重新打开 `bilitune` 或通过 GNOME 顶栏点击封面即可无感恢复界面。
  - 原生 GStreamer (`playbin3`) + PipeWire 音频输出，支持 DASH 高品 / 无损 / 杜比音质选择、实时进度拖拽、断流自动断点恢复，以及无法播放曲目自动跳过至下一首。
- **6 款 16-bit 像素唱机与零字体依赖图标**
  - 首页中央内置 6 款 16-bit 独立游戏风格像素唱机：**小电视 / 糖豆人 / 吃豆人 / 黑胶唱片 / 复古磁带 / 镭射 CD**（`v`/`V` 键即时切换），随主题自动换色，播放时灵动演出、暂停时定格。
  - 全应用图标（小电视 Logo、顶栏导航、音量、播放列表、5 款像素头像）全部采用程序内置像素图形渲染，**彻底摆脱 Nerd Font 字体依赖**；非 Kitty 终端自动回退为标准 Unicode 符号。
  - 顶栏采用动态胶囊导航（当前页展开标签、其余极简纯图标），支持 `o` 键或底栏按钮随时唤出悬浮播放列表。
- **逐字卡拉 OK 歌词**
  - 多源歌词引擎（网易云逐字 YRC / LRC、B 站 CC 字幕等），支持逐字染色扫过、`↑`/`↓` + 回车选句跳转播放、双语翻译开关（`t`）、`±200ms` 歌词偏移微调（`[`/`]`）及本地缓存。
- **完整曲库、合集与个人中心**
  - **搜索**：支持 B 站视频音乐、UP 主合集/多 P 歌单二级展开、直接输入 `BV` 号直达，以及覆盖全部音乐库（我喜欢的 / 全部本地歌单 / 收藏合集 / B 站收藏夹 / 最近播放）的本地检索。
  - **发现与漫游**：内置热歌榜、音乐区推荐以及基于当前歌曲的无限漫游（`R`）。
  - **音乐库**：基于 SQLite 的本地「我喜欢的」、自建本地歌单（支持任意页面 `N` 新建、`E` 重命名、`M` 跨歌单移歌）、收藏合集、最近播放与登录后的 B 站收藏夹转存。
  - **个人中心（`5`）**：内置 5 款像素头像（耳机笑脸 / 赛博小猫 / 像素幽灵 / 复古机器人 / 黑胶唱片），真实统计满 30 秒有效听歌记录，展示累计听歌时长、近 7 日活跃度、时段分布、自动生成的听歌年度标签以及 **最近一周 Top 10 / 所有时间 Top 100** 听歌排行。
- **安全登录与桌面集成**
  - 支持 **B 站 App 扫码登录** 与 **短信验证码登录**，Cookie 加密存储于 GNOME Keyring（`oo7`），并支持登录态自动刷新。
  - 完整实现 MPRIS 2.2（支持 GNOME 顶栏媒体卡片 / `Media Controls` 扩展显示封面、切歌、拖拽进度条与点击封面唤起终端）。
  - 内置 6 套配色主题（苹果玫瑰、摩卡紫粉、北欧极光、复古琥珀、赛博霓虹、终端原生），支持设置页实时主题与唱机预览。

---

## 架构概览

```text
bilitune
├── crates/core     # B 站 WBI/Web API、扫码/短信鉴权、Keyring、歌词引擎、SQLite 曲库与听歌统计
├── crates/daemon   # bilituned：GStreamer/PipeWire 播放引擎、MPRIS 2.2、Session D-Bus 控制面
├── crates/tui      # bilitune：ratatui 界面、16-bit 像素唱机、内置像素图标库与 Kitty 图形渲染
├── packaging/      # Fedora RPM spec、systemd 用户服务、.desktop 与 Catppuccin 小电视 SVG 图标
└── scripts/        # 本地安装脚本与离线可复现 RPM 构建脚本
```

---

## 安装

### 方式一：Fedora RPM 包安装（推荐）

前往 [Releases](https://github.com/sh1j13/bilitune/releases) 下载 `bilitune-1.0.0-1.fc45.x86_64.rpm`，执行：

```bash
sudo dnf install ./bilitune-1.0.0-1.fc45.x86_64.rpm
```

推荐使用 **Kitty** 终端以获得最锐利的 16-bit 像素唱机、内置像素图标与高清圆角封面体验：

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
git clone https://github.com/sh1j13/bilitune.git
cd bilitune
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

直接启动终端界面（若后台 `bilituned` 未运行会自动拉起）：

```bash
bilitune
```

常用 CLI 快捷控制命令（适合绑定桌面快捷键或脚本调用）：

```bash
bilitune toggle   # 播放 / 暂停
bilitune next     # 下一首
bilitune prev     # 上一首
bilitune status   # 查看当前播放状态
bilitune quit     # 停止后台守护进程
bilitune --multi  # 允许同时开启多个 TUI 窗口
```

---

## 常用快捷键

| 按键 | 功能 |
| --- | --- |
| `1` ~ `4` / `Tab` | 切换主页面（首页 / 搜索 / 音乐库 / 设置） |
| `5` | 打开个人中心（账号、听歌总览、年度标签、周榜/总榜排行） |
| `l` / `o` | 全屏歌词页 / 弹出或关闭悬浮播放列表 |
| `空格` | 播放 / 暂停 |
| `n` / `p` | 下一首 / 上一首 |
| `←` / `→` | 快退 / 快进 5 秒（设置页中用于切换选项） |
| `+` / `-` / `m` | 音量增减 5% / 静音 |
| `s` | 切换播放模式（顺序 / 列表循环 / 单曲循环 / 随机） |
| `v` / `V` | 切换 6 款 16-bit 像素唱机 |
| `c` | 循环切换 6 套界面主题 |
| `/` | 聚焦搜索框（支持视频音乐、UP 主合集、我的歌单与 `BV` 号） |
| `j` / `k` / `回车` | 上下移动 / 播放当前列表或打开合集 |
| `f` / `F` | 喜欢单曲 / 收藏合集 |
| `b` / `B` | 选中歌曲加歌单 / 当前播放加歌单 |
| `N` / `E` / `M` | 新建本地歌单 / 重命名歌单 / 移歌到其他歌单 |
| `P` / `R` / `i` | 打开多 P 分集 / 开启无限漫游 / 转存 B 站收藏夹 |
| `t` / `[` `]` | 切换双语歌词翻译 / 切换子页签（歌词页微调偏移 ±200ms） |
| `u` / `S` / `L` / `a` | 扫码登录 / 个人中心短信登录 / 退出登录 / 切换像素头像 |
| `?` / `q` / `Q` | 快捷键帮助 / 关闭界面后台播放 / 彻底退出服务 |

同时全面支持鼠标操作：顶栏导航、点击像素头像换肤、首页歌词标题直达全屏歌词、列表双击播放、滚轮滚动、进度条点击与拖拽。

---

## 配置与数据目录

遵循 XDG 规范：

- 配置文件：`~/.config/bilitune/config.toml`
- 曲库、歌单与听歌统计数据库：`~/.local/share/bilitune/bilitune.db`
- 封面与歌词缓存：`~/.cache/bilitune/`

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
