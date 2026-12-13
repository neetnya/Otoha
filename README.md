# Otoha · 音羽

基于 **Rust + Win32 / Direct2D / DirectWrite + Symphonia + WASAPI** 构建的轻量、便携 Windows 本地音乐播放器，支持按设备反向抵消 Windows 系统音量上限（护耳封顶）与智能响度均衡，且直接复用现有 `data\library.json` 曲库配置。

## 技术栈

- **窗口与系统集成**：原生 Win32（无边框 `WM_NCCALCSIZE` / `WM_NCHITTEST` / `WM_GETMINMAXINFO`、纯 Win32 `Shell_NotifyIconW` 托盘 + `TaskbarCreated` 恢复、全局媒体键 `RegisterHotKey`、命名互斥体 + 命名管道单实例、`IFileOpenDialog` 现代文件/文件夹选择器、`SHFileOperationW` 回收站删除）
- **图形与文本渲染**：Direct2D + DirectWrite（ClearType 清晰中文渲染、PerMonitorV2 高分屏适配、21 枚矢量 SVG 路径图标、O(可见行) 虚拟化列表、原生深色 Win32 `EDIT` 搜索框支持完整中文 IME）
- **桌面歌词**：`UpdateLayeredWindow` 每像素透明分层置顶窗口 + 自定义 COM `IDWriteTextRenderer` 矢量字形轮廓描边（白字黑描边）+ `WS_EX_TRANSPARENT` 鼠标穿透 + 60fps 跑马灯
- **音频引擎**：纯 Rust **Symphonia** 全格式解码（MP3 / FLAC / WAV / AAC / ALAC / OGG / AIFF 等）+ 原生 **WASAPI** 高精度 SRC（`AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`）与 16-tap Blackman-Sinc 抗混叠兜底重采样 + 归一化多声道下混 + 独立无 GC 高优先级音频线程事件回调输出

## 目录结构

```text
Otoha/
├── Cargo.toml
├── build.rs                      # 嵌入 PerMonitorV2 清单与图标资源
├── app.manifest
├── assets/
│   └── otoha.ico                 # 应用图标
└── src/
    ├── main.rs                   # WinMain 入口、DPI/COM 初始化、单实例转发
    ├── core/                     # CLI、兼容旧版 library.json 配置、日志、路径、单实例、媒体键
    ├── models/                   # Track、Group、自然排序与打乱顺序
    ├── audio/                    # Symphonia 解码器、WASAPI 输出与端点音量、DSP 护耳/响度均衡、Player
    ├── media/                    # 递归目录扫描、WAV/FLAC/Symphonia 时长探测、并发元数据补全
    ├── lyrics/                   # BOM/UTF-16/UTF-8/GBK 编码识别、LRC/VTT/SRT/ASS/TXT 解析与查找
    ├── native/                   # Win32 底层封装（DPI、工作区、穿透、回收站、定位资源管理器）
    └── ui/                       # 主题、Direct2D/DirectWrite 引擎、矢量图标、深色自绘菜单/弹窗、
                                  # 主窗口、虚拟化列表、嵌入歌词、底栏、桌面歌词、系统托盘
```

## 构建命令

```powershell
cargo build --release
```
