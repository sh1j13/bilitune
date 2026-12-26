<div align="center">

<img src="packaging/icons/bilitune.svg" alt="BiliTune Logo" width="104" height="104" />

# BiliTune

**基于 Rust 打造的 Linux / GNOME 原生哔哩哔哩终端音乐播放器**

*16-bit 像素唱机 · 后台常驻播放 · 逐字卡拉 OK 歌词 · 个人听歌排行 · 零字体依赖*

[![Release](https://img.shields.io/github/v/release/sh1j13/bilitune?style=flat-square&color=f38ba8&label=Release)](https://github.com/sh1j13/bilitune/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2021-fab387?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Linux%20%2F%20GNOME-89b4fa?style=flat-square&logo=linux&logoColor=white)](#快速安装)
[![License](https://img.shields.io/github/license/sh1j13/bilitune?style=flat-square&color=a6e3a1&label=License)](LICENSE)
[![Stars](https://img.shields.io/github/stars/sh1j13/bilitune?style=flat-square&color=cba6f7)](https://github.com/sh1j13/bilitune/stargazers)

[核心亮点](#核心亮点) · [界面预览](#界面预览) · [快速安装](#快速安装) · [快速上手](#快速上手) · [快捷键](#快捷键与鼠标操作) · [项目架构](#项目架构) · [免责声明](#免责声明)

</div>

> [!IMPORTANT]
> **非官方声明**：BiliTune 是一个由个人独立开发的**非官方第三方开源项目**，基于哔哩哔哩（Bilibili）公开网页接口构建，**与哔哩哔哩官方无任何隶属、合作或背书关系**。本项目仅供个人学习与交流使用，请尊重创作者与音乐版权。

<p align="center">
  <img src="assets/screenshots/home-bilitv.png" alt="BiliTune 首页 — 16-bit 小电视像素唱机与逐字歌词" width="100%" />
</p>

---

## 为什么选择 BiliTune？

许多宝藏翻唱、现场 Live、高解析度无损混音与长歌单合集都藏在 B 站，但打开浏览器听歌既占内存、又容易被信息流打断。

**BiliTune** 将 B 站音乐体验原汁原味地带进你的 Linux 终端：采用 **后台守护进程（`bilituned`）+ 终端交互客户端（`bilitune`）** 分离架构，关掉终端窗口音乐依然在后台稳定播放，同时无缝接入 **PipeWire / GStreamer**、**GNOME 顶栏媒体控制（MPRIS 2.2）** 与 **GNOME Keyring**。

---

## 核心亮点

- 🎮 **6 款 16-bit 独立游戏风像素唱机**
  - 首页中央内置 **小电视 / 糖豆人 / 吃豆人 / 黑胶唱片 / 复古磁带 / 镭射 CD** 6 款动画像素唱机（`v` / `V` 键即时切换），播放时灵动演出、暂停时定格归位，并随主题配色自动联动换色。
- 🧩 **零字体依赖内置像素图标**
  - 小电视 Logo、顶栏动态胶囊导航、音量条、播放队列与 5 款像素头像全部由程序内置 Kitty RGBA32 像素引擎渲染，**无需安装 Nerd Font**，更换任何终端字体都不会乱码；非 Kitty 终端自动优雅回退为标准 Unicode 符号。
- 🎧 **后台常驻 + 原生桌面集成**
  - `bilituned` 作为用户级 D-Bus / systemd 服务常驻后台，终端关闭不中断音乐；随时重新运行 `bilitune` 或点击 GNOME 顶栏媒体卡片封面即可无感恢复窗口。
  - 原生 GStreamer (`playbin3`) + PipeWire 音频管线，支持 DASH 高品 / 无损 / 杜比音质、断流自动断点恢复以及无法播放曲目自动跳至下一首。
- 🎤 **逐字卡拉 OK 歌词与选句跳转**
  - 多源歌词引擎（网易云逐字 YRC / LRC、B 站 CC 字幕等），支持逐字染色扫过、`↑`/`↓` + 回车精准选句跳转、双语翻译开关（`t`）与 `±200ms` 偏移微调（`[` / `]`）。
- 📊 **个人中心、听歌排行与年度标签**
  - 按 `5` 或点击右上角头像进入个人中心：内置 **5 款像素头像**（耳机笑脸 / 赛博小猫 / 像素幽灵 / 复古机器人 / 黑胶唱片），真实统计满 30 秒有效听歌记录，自动生成 **累计听歌时长、近 7 日活跃度、时段分布、听歌年度标签** 以及 **最近一周 Top 10 / 所有时间 Top 100** 双榜单排行。
- 📚 **全曲库检索、合集展开与歌单管理**
  - 搜索覆盖 B 站视频音乐、UP 主合集/多 P 歌单二级展开、`BV` 号直达，以及覆盖全部本地曲库（我喜欢的 / 自建本地歌单 / 收藏合集 / B 站收藏夹 / 最近播放）的分色溯源搜索。
  - 支持任意页面 `N` 新建本地歌单、`E` 重命名、`M` 跨歌单移歌、`o` 一键唤出悬浮播放列表，以及热歌榜、音乐区与无限漫游（`R`）。
- 🎨 **6 套精致主题 + 设置页实时预览**
  - 内置 **苹果玫瑰、摩卡紫粉、北欧极光、复古琥珀、赛博霓虹、终端原生** 6 套配色主题（`c` 键全局瞬切），设置页右侧提供主题色板、像素唱机与歌词样式的实时预览。
- 🔐 **安全登录与纯净技术栈**
  - 支持 **B 站 App 扫码登录** 与 **短信验证码登录**，Cookie 经 GNOME Keyring（`oo7`）加密托管并自动刷新；纯 Rust `rustls` 网络栈，零 OpenSSL 依赖，原生兼容 Fedora 45+ 等现代 Linux 发行版。

---

## 界面预览

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/home-pacman.png" alt="吃豆人像素唱机与苹果玫瑰主题" />
      <br />
      <sub><b>首页 · 吃豆人像素唱机（苹果玫瑰主题）</b><br />左侧封面与热歌榜、中央街机迷宫演出、右侧实时歌词</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/personal-center.png" alt="个人中心与听歌排行" />
      <br />
      <sub><b>个人中心 · 听歌总览、年度标签与排行（赛博霓虹主题）</b><br />内置像素头像、近 7 日活跃度、时段分布与周榜/总榜 Top 100</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/settings-vinyl.png" alt="设置页与黑胶唱片实时预览" />
      <br />
      <sub><b>偏好设置 · 主题与黑胶唱机实时预览（赛博霓虹主题）</b><br />所见即所得切换 6 套主题、6 款像素唱机与 5 款像素头像</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/lyrics.png" alt="全屏逐字歌词与选句跳转" />
      <br />
      <sub><b>全屏歌词 · 逐字卡拉 OK 与方向键选句跳转（摩卡紫粉主题）</b><br />支持 ↑/↓ 光标选句回车直达、双语翻译与 ±200ms 偏移微调</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/search.png" alt="全曲库搜索" />
      <br />
      <sub><b>音乐搜索 · 视频音乐 / UP 主合集 / 我的歌单三端检索</b><br />支持关键词、BV 号直达与合集二级曲目展开</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/library-queue.png" alt="音乐库与悬浮播放列表" />
      <br />
      <sub><b>音乐库与悬浮播放列表（复古琥珀主题）</b><br />任意界面按 o 唤出悬浮播放队列，支持队列排序与歌单管理</sub>
    </td>
  </tr>
</table>

---

## 快速安装

> [!TIP]
> 推荐使用支持 Kitty Graphics Protocol 的终端（如 **[Kitty](https://sw.kovidgoyal.net/kitty/)**、Ghostty、WezTerm）以解锁完整的 16-bit 像素唱机、内置像素图标与高清圆角专辑封面体验。

### 方式一：Fedora RPM 一键安装（推荐）

前往 [GitHub Releases](https://github.com/sh1j13/bilitune/releases/latest) 下载最新的 `bilitune-*.x86_64.rpm`，执行：

```bash
sudo dnf install ./bilitune-1.0.1-1.fc45.x86_64.rpm
```

安装完成后会同时注册 `bilitune`、`bilituned`、应用菜单图标与 systemd 用户服务。如需安装 Kitty 终端：

```bash
sudo dnf install kitty
```

### 方式二：从源码编译安装

**1. 安装系统依赖（Fedora 示例）**

```bash
sudo dnf install cargo rust gcc pkgconf-pkg-config \
  gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-good gstreamer1-plugins-bad-free pipewire-gstreamer
```

**2. 编译并安装到 `~/.local/bin`**

```bash
git clone https://github.com/sh1j13/bilitune.git
cd bilitune
cargo build --release --workspace
./scripts/install-local.sh
```

### 方式三：自行构建离线可复现 RPM 包

```bash
sudo dnf install rpm-build desktop-file-utils systemd-rpm-macros
./scripts/build-rpm.sh
```

构建产物将生成于 `~/rpmbuild/RPMS/x86_64/` 与 `~/rpmbuild/SRPMS/`。

---

## 快速上手

在终端中直接运行 `bilitune` 即可启动（若后台守护进程 `bilituned` 未运行会自动拉起）：

```bash
bilitune
```

常用命令行控制（适合绑定 GNOME 全局快捷键或状态栏脚本）：

```bash
bilitune toggle   # 播放 / 暂停
bilitune next     # 下一首
bilitune prev     # 上一首
bilitune status   # 查看当前播放状态
bilitune quit     # 停止后台守护进程
bilitune --multi  # 允许同时开启多个 TUI 窗口
```

---

## 快捷键与鼠标操作

| 分类 | 按键 | 功能说明 |
| :--- | :--- | :--- |
| **页面导航** | `1` ~ `4` / `Tab` | 切换首页 / 搜索 / 音乐库 / 设置 |
| | `5` | 打开个人中心（听歌总览、年度标签、周榜/总榜排行） |
| | `l` / `o` | 全屏歌词页 / 弹出或关闭悬浮播放列表 |
| | `[` `]` / `<` `>` | 切换子页签（歌词页微调偏移 ±200ms）/ 列表翻页 |
| **播放控制** | `空格` | 播放 / 暂停 |
| | `n` / `p` | 下一首 / 上一首 |
| | `←` / `→` | 快退 / 快进 5 秒（设置页中用于切换选项） |
| | `+` / `-` / `m` | 音量增减 5% / 静音 |
| | `s` | 切换播放模式（顺序 / 列表循环 / 单曲循环 / 随机） |
| **曲库与歌单** | `/` | 聚焦搜索框（支持关键词与 `BV` 号直达） |
| | `j` `k` / `↑` `↓` / `回车` | 上下移动 / 播放当前列表或进入合集 |
| | `f` / `F` | 喜欢单曲 / 收藏合集 |
| | `b` / `B` | 选中歌曲加歌单 / 当前播放歌曲加歌单 |
| | `N` / `E` / `M` | 新建本地歌单 / 重命名歌单 / 移歌到其他歌单 |
| | `P` / `R` / `i` | 打开多 P 分集 / 开启无限漫游 / 转存 B 站收藏夹 |
| **视觉与账号** | `v` / `V` | 切换 6 款 16-bit 像素唱机 |
| | `c` | 循环切换 6 套全局主题 |
| | `t` | 切换双语歌词翻译 |
| | `u` / `S` / `L` / `a` | 扫码登录 / 短信登录 / 退出登录 / 切换像素头像 |
| | `?` / `q` / `Q` | 快捷键帮助 / 隐藏窗口后台播放 / 彻底退出服务 |

> 全面支持鼠标交互：顶栏点击切页、点击头像换肤、首页歌词栏直达全屏歌词、列表滚轮与双击播放、进度条点击与拖拽。

---

## 项目架构

```text
bilitune
├── crates/core       # B 站 WBI/Web 公开接口、扫码/短信鉴权、Keyring、歌词引擎、SQLite 曲库与听歌统计
├── crates/daemon     # bilituned：GStreamer/PipeWire 播放引擎、MPRIS 2.2、Session D-Bus 控制面
├── crates/tui        # bilitune：ratatui 界面、6 款 16-bit 像素唱机、内置像素图标库与 Kitty 图形协议
├── assets/           # 文档展示截图资源
├── packaging/        # Fedora RPM spec、systemd 用户服务、.desktop 与小电视 SVG 应用图标
└── scripts/          # 本地安装脚本与离线可复现 RPM 构建脚本
```

### 配置与数据目录（XDG 规范）

- **配置文件**：`~/.config/bilitune/config.toml`
- **本地曲库、歌单与听歌统计**：`~/.local/share/bilitune/bilitune.db`
- **专辑封面与歌词缓存**：`~/.cache/bilitune/`

---

## 免责声明

1. **非官方项目**：BiliTune 是由个人独立开发与维护的第三方开源终端客户端，基于哔哩哔哩（Bilibili）公开网页接口实现，与哔哩哔哩（上海宽娱数码科技有限公司）无任何官方关联、授权或合作关系。
2. **版权与合规**：本项目不存储、不分发任何音视频内容，所有媒体流均直接来自原平台公开接口。请尊重音乐人及 UP 主的合法版权，严禁将本项目用于任何商业用途或违反平台服务条款的行为。
3. **接口变动说明**：由于依赖第三方公开网页接口，如遇接口调整导致部分功能暂时不可用，欢迎提交 Issue 反馈。

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。如果 BiliTune 为你的终端时光增添了一点乐趣，欢迎点个 **Star ⭐** 支持！
