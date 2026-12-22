<p align="center">
  <img src="../../assets/logo.svg" width="112" height="112" alt="RustWTM">
</p>

<h1 align="center">RustWTM</h1>

<p align="center"><b>能回看过去、并让电脑保持流畅的 Windows 任务管理器。</b></p>

<p align="center"><a href="../../README.md">English</a> · <a href="../../docs/readme/README.tr.md">Türkçe</a> · <b>简体中文</b></p>

<p align="center">
  <a href="https://github.com/rustwtm/rustwtm/releases/latest"><img src="https://img.shields.io/github/v/release/rustwtm/rustwtm" alt="Latest release"></a>
  <a href="https://github.com/rustwtm/rustwtm/releases"><img src="https://img.shields.io/github/downloads/rustwtm/rustwtm/total" alt="Downloads"></a>
  <a href="https://github.com/rustwtm/rustwtm/actions/workflows/ci.yml"><img src="https://github.com/rustwtm/rustwtm/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT"></a>
</p>

<p align="center">
  <a href="https://github.com/rustwtm/rustwtm/releases/latest"><b>下载</b></a> ·
  <a href="https://rustwtm.com">官网</a> ·
  <a href="../../CHANGELOG.md">更新日志</a> ·
  <a href="../../docs/screenshots.md">截图</a>
</p>

![RustWTM 概览页：CPU、内存、GPU、磁盘与网络，下方为最忙的应用](../../screenshots/overview.png)

查看电脑此刻在做什么，回到变慢的那一刻，找出是哪个程序占用了文件或端口。
需要时，RustWTM 还能限制拖慢电脑的程序；在您开启之前，它只监视、不干预。

免费、开源，使用 Rust 编写。没有广告，也没有使用遥测。

## 功能

<table>
<tr>
<td width="50%" valign="top"><a href="../../docs/media/processes.webp"><img src="../../docs/media/processes.webp" alt="以列表、进程树或按应用分组查看。可按名称、PID、路径或命令行搜索，并检查线程、句柄、模块与等待链。"></a><br><b>进程</b><br>以列表、进程树或按应用分组查看。可按名称、PID、路径或命令行搜索，并检查线程、句柄、模块与等待链。</td>
<td width="50%" valign="top"><a href="../../docs/media/incidents.webp"><img src="../../docs/media/incidents.webp" alt="单击曲线上的某一时刻，查看当时最忙的程序。RustWTM 服务最多保留 7 天。"></a><br><b>回到过去</b><br>单击曲线上的某一时刻，查看当时最忙的程序。RustWTM 服务最多保留 7 天。</td>
</tr>
<tr>
<td width="50%" valign="top"><a href="../../docs/media/file-owners.webp"><img src="../../docs/media/file-owners.webp" alt="将文件或文件夹拖入窗口，列出占用它的程序。"></a><br><b>谁在占用这个文件？</b><br>将文件或文件夹拖入窗口，列出占用它的程序。</td>
<td width="50%" valign="top"><a href="../../docs/media/ports.webp"><img src="../../docs/media/ports.webp" alt="找到端口背后的程序，查看谁能访问它，并释放端口。"></a><br><b>3000 端口上是什么？</b><br>找到端口背后的程序，查看谁能访问它，并释放端口。</td>
</tr>
<tr>
<td width="50%" valign="top"><a href="../../docs/media/performance.webp"><img src="../../docs/media/performance.webp" alt="每个核心的 CPU、内存、GPU 引擎、各磁盘与网络适配器，共用一条时间轴。"></a><br><b>性能</b><br>每个核心的 CPU、内存、GPU 引擎、各磁盘与网络适配器，共用一条时间轴。</td>
<td width="50%" valign="top"><b>此外还有</b>

- [按应用限制](../../docs/configuration.md)：CPU 与内存预算，以及规则
- [核心分配](../../docs/core-placement.md)与[应用电源计划](../../docs/app-power.md)
- 在受支持的硬件上读取[温度、风扇并设置风扇曲线](../../docs/hardware.md)
- [Docker 容器](../../docs/docker.md)监控与提醒
- [启动项、服务、已安装的应用](../../docs/inventory-app-management.md)、磁盘占用与清理
- 桌面监视器与托盘数字图标
- [Ctrl+Shift+Esc](../../docs/task-manager.md) 可打开 RustWTM
- [命令行、供 AI 客户端使用的 MCP 服务器](../../docs/usage.md#cli)与 [Telegram 报告](../../docs/telegram.md)
- [27 种语言](../../docs/localization.md)

</td>
</tr>
</table>

<sub>动画展示的是真实界面，数据为虚构。链接的文档为英文。</sub>

## 与 Windows 任务管理器对比

| | RustWTM | Windows 任务管理器 |
|---|---|---|
| 过去的占用 | 过去各时刻最忙的程序，最多 7 天；默认保留 30 天的应用历史 | 曲线显示最近 60 秒 |
| 文件占用 | 列出占用文件或文件夹的程序 | — |
| 端口与连接 | 按程序列出；可关闭 IPv4 TCP 连接 | — |
| 磁盘健康 | 磁盘提供时显示 SMART 与 NVMe 健康状况 | — |
| CPU 温度 | 支持，需要 [PawnIO 驱动](../../docs/hardware.md)与受支持的硬件 | — |
| 限制 | 按应用设置 CPU 与内存预算、规则、核心分配 | 手动设置优先级、相关性与效率模式 |
| 查找泄漏 | 报告内存、句柄或线程持续增长的应用 | — |
| Windows 自带 | 否，需另行下载 | 是 |

## 安装

支持 64 位 Windows 10 1809 及以上版本与 Windows 11。可从
[GitHub Releases](https://github.com/rustwtm/rustwtm/releases/latest) 选择：

- **MSI**：安装应用，以及负责记录历史并执行限制的服务。需要管理员批准。
- **ZIP**：解压后打开 `rustwtm.exe`，无需安装。

发布文件尚未进行代码签名，Windows SmartScreen 可能会发出警告。
[校验下载与卸载](../../docs/installation.md) · [使用说明](../../docs/usage.md) ·
[安全策略](../../SECURITY.md) · [参与贡献](../../CONTRIBUTING.md)

## 许可证

[MIT](../../LICENSE)。由爱沙尼亚 [OXOGNET OÜ](https://oxog.net) 维护。
