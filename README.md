# Jellyfin Console

Jellyfin Console 是用来管理本机 Jellyfin 服务的 Windows 桌面应用，可在同一窗口查看服务状态、启动服务和打开网页后台，采用 Material You 风格界面。

- 选择并记住所连接的本机 Jellyfin 服务，在控制台内查看状态、启动和正常停止。
- 在窗口中打开网页后台。首次登录后，由 WebView2 保留登录会话。
- 打开片库目录，按需查看本机加密保存的管理员和手机账号。
- 切换深浅主题、最小化到托盘，并为当前部署开启 Windows 登录后自启动。

这是一个独立项目。Jellyfin 服务端及其网页和播放器由 [Jellyfin 项目](https://github.com/jellyfin/jellyfin)提供。

<img src="assets/readme/service-overview.jpg" alt="Jellyfin Console 的服务概览，显示服务状态和启动、停止按钮" width="760">

*Jellyfin Console 服务概览，当前尚未连接本机服务端。*

## 快速开始

需要 Windows x64（Windows 10 1809 或更新版本）和 WebView2 Runtime。如果还没有 Jellyfin 服务端，请先[准备本机服务端](#准备本机服务端)。

1. 下载 [Jellyfin Console v1.2.0 安装包](https://github.com/LimitKnow/jellyfin-console/releases/download/v1.2.0/JellyfinConsole-1.2.0-windows-x64-setup.exe)及同版的 [SHA-256 校验文件](https://github.com/LimitKnow/jellyfin-console/releases/download/v1.2.0/SHA256SUMS.txt)。安装包未签名。可在下载目录运行 `Get-FileHash .\JellyfinConsole-1.2.0-windows-x64-setup.exe -Algorithm SHA256`，再与校验文件对照。
2. 运行安装程序。默认按当前用户安装，可勾选创建桌面快捷方式。在 **Jellyfin server directory** 可选中已有的服务端目录，也可以稍后在控制台中选择。如果缺少 WebView2，安装向导结束页会提供 [Microsoft 官方运行时下载](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)。
3. 从开始菜单打开 **Jellyfin Console**。如果还没有选定服务端，打开 **设置 → 服务端 → 选择目录**，选择已有的服务端根目录或 `jellyfin.exe` 所在目录。
4. 在 **服务概览** 查看服务状态。使用可由控制台启动的部署时，可在此点击 **启动**。进入 **网页管理** 登录 Jellyfin。若状态是「等待初始设置」，在同一页面完成 Jellyfin 的首次设置。

## 安装位置与卸载

控制台默认安装到 `%LOCALAPPDATA%\Programs\JellyfinConsole`，界面设置和网页会话位于 `%LOCALAPPDATA%\JellyfinRustConsole`。覆盖安装时，可在向导中更换服务端目录。

可在 Windows「已安装的应用」卸载控制台。交互式卸载会询问是否一并清理控制台设置、网页登录会话和 WebView2 缓存，默认保留。静默卸载保留这些数据。

## 准备本机服务端

已有 Jellyfin 时可直接选中服务端根目录或 `jellyfin.exe` 所在目录。识别同层的 `jellyfin.exe`，以及 `app\jellyfin`、`system`、`jellyfin` 和 `Server` 子目录。控制台会从数据目录的 `config\network.xml` 读取本机 HTTP 端口和 Base URL，修改网络配置后重新选择目录即可刷新。内嵌管理连接本机 IPv4 HTTP 地址。

从 [Jellyfin 官网](https://jellyfin.org/downloads/server/)下载 Windows x64 ZIP 后，也可以采用以下布局。

```text
%LOCALAPPDATA%\JellyfinLAN\
  app\jellyfin\jellyfin.exe
  data\
  media\
  credentials\
```

打开控制台后，可在 **设置 → 服务端** 查看它实际使用的数据目录。控制台会识别便携布局的 `data`、包含 `config` 的根目录、官方安装记录和 Windows 服务参数。直接解压运行过的 Jellyfin 若在 `%LOCALAPPDATA%\jellyfin` 已有配置，选择直接包含 `jellyfin.exe` 的文件夹时会复用该数据。使用其他位置时，可以在启动控制台前设置 `JELLYFIN_DATA_DIR` 或 `JELLYFIN_CONFIG_DIR`。

新部署可点击「启动」，再在内嵌网页完成 Jellyfin 首次设置。若部署目录下存在 `media`，控制台可直接打开该目录。其他媒体库路径可在 Jellyfin 网页后台查看。

控制台按界面保存的选择、`JELLYFIN_DEPLOY_DIR`、程序旁的 `deployment-dir.txt`、`%LOCALAPPDATA%\JellyfinLAN` 的顺序查找部署。安装向导写入程序旁的路径文件，并同步更新现有的控制台保存值。使用便携版时也可手动创建路径文件，写入一行 UTF-8 编码的绝对路径。

### 可选功能所需配置

| 功能 | 所需配置 |
| --- | --- |
| 正常停止服务、查看管理员密码 | `credentials\lan-admin.xml` 保存已有的 Jellyfin 管理员账号 |
| 查看手机账号 | `credentials\phone.xml` 保存已有的 Jellyfin 播放账号 |
| 开启登录自启动 | 当前部署可由控制台启动。开关会为当前 Windows 用户登记登录启动项 |

在运行控制台的 Windows 用户下执行以下命令。凭据由 PowerShell 通过 Windows DPAPI 加密，只能由保存凭据的账号在这台电脑上解密。提示框中填写 Jellyfin 实际账号和密码。只需生成要使用的那一份。

```powershell
# 这里应与安装向导中选择的服务端部署目录一致。
$deployment = Join-Path $env:LOCALAPPDATA 'JellyfinLAN'
$credentialDir = Join-Path $deployment 'credentials'
New-Item -ItemType Directory -Path $credentialDir -Force | Out-Null
Get-Credential -Message 'Jellyfin 管理员' |
    Export-Clixml -LiteralPath (Join-Path $credentialDir 'lan-admin.xml')
Get-Credential -Message 'Jellyfin 手机播放账号' |
    Export-Clixml -LiteralPath (Join-Path $credentialDir 'phone.xml')
```

点击「显示」时才会向界面载入密码。点击「复制」后，控制台请求 Windows 将本次内容排除在剪贴板历史和设备同步之外，并在 30 秒后仅清除该次复制写入的内容。

「开机自启动」会在登录 Windows 时后台启动当前选择的 Jellyfin。控制台也能读取关联的旧计划任务，并在使用开关时迁移该启动项。

通过 Windows 服务托管的 Jellyfin 可以在本机 HTTP 界面管理。系统服务的启动和恢复策略在 Windows 服务管理器中配置。

## 编译与打包

需要 Windows x64、Rust 1.100 或更新的 MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK。发布构建使用 PowerShell 7 和 Inno Setup 6.7.4，已编译的控制台只依赖 Windows 和 WebView2。

```powershell
cargo build --locked --release --target x86_64-pc-windows-msvc
```

发布前使用以下脚本进行可复核的构建。脚本会把源码和工具链路径重映射为通用位置，并在 `dist\` 生成安装程序、源码 ZIP、SHA-256 校验文件及第三方声明。仓库的 **Build Windows release files** 工作流也使用该脚本。[Inno Setup](https://jrsoftware.org/inno-setup/downloads)

```powershell
.\scripts\Build-Installer.ps1 -Iscc 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
```

## 项目维护

查看[版本记录](CHANGELOG.md)、[贡献指南](CONTRIBUTING.md)和[安全问题报告方式](SECURITY.md)。所有发布版本见 [GitHub Releases](https://github.com/LimitKnow/jellyfin-console/releases)。

## 许可证

控制台源码以 [MIT 许可证](LICENSE)发布。依赖随各自的许可证分发，安装程序附带第三方声明。Jellyfin 服务端请参阅其 [项目许可证](https://github.com/jellyfin/jellyfin/blob/master/LICENSE)。
