# GitHubTurbo 0.7.0-beta.3

适用于 Windows、Linux 和 Android 的 GitHub 本地加速器测试版。桌面版默认独立运行，通过本地 DNS、IP 优选、HTTPS 反代和 SNI 兼容策略改善 GitHub 网页、Raw、静态资源、Release、源码压缩包及 Git HTTPS 访问。额外 HTTP 代理是可选项，默认 `upstream: null`。

## Android 10 及以上

安装单独的 Android APK，支持 ARM64、ARM32 与 x86-64。打开「下载」，粘贴公开仓库地址保存源码 ZIP，或粘贴 Release 附件直链。无需 Root，也无需先打开代理。在「应用 VPN」中勾选 GitHub 客户端或其他 App，授权后重新打开所选应用，查看首页的转发计数。应用仍自行校验证书，无需安装 CA。Termux 也可显式配置本机 HTTP 代理。

[Android 使用和构建说明](docs/android.md)介绍应用分流、慢速优化、证书范围、流量开销与签名升级。以下系统接入说明适用于桌面版。

## 普通用户使用

解压发行包到固定目录，双击 **Start.cmd**（或 github-turbo.exe），接受 Windows 管理员提权后启用。启用过程会安装本机专属 CA、配置 GitHub 域名接入规则和当前用户 Git/SSH 的证书及转发设置。完成后继续使用原来的 GitHub 地址，不需要给每次 clone 加代理参数。

本地状态面板：<http://127.0.0.1:18080/>。

- **Stop.cmd**：停止引擎，恢复 hosts、Git/SSH 配置，移除本程序创建的域名规则、证书信任和恢复任务。
- **Recover.cmd**：启动失败、异常中断后的独立恢复入口。
- **系统托盘**：双击打开面板，右键可停止加速并恢复设置；关闭面板不停止加速。
- **管理面板**：实时切换 HTTP/2、公共资源缓存、分段下载、内置 IP 候选；查看连接复用、线路冷却与事件，导出诊断。
- 引擎意外退出时，原生守护进程自动执行恢复。断电/重启后，在同一用户下次登录时执行恢复任务。当前不会自动开机启用加速。

启用期间保留整个目录，尤其是 `state/session.json`。该目录保存恢复记录及本机私钥，不应发布、同步或与他人共享。发行包不包含它。

## 0.7.0 的四个慢请求选项

打开 [本地面板](http://127.0.0.1:18080/) 的「慢请求加速」，按症状打开对应开关。四项默认关闭，保存后从新请求开始生效。旧配置会保留已经选择的 `git_race` 值。这些功能依赖系统接入和经过证书校验的直连。单命令隧道、SSH 和实际走上游代理的连接不能使用这些功能。

| 等待的位置 | 开关 | 何时介入与代价 |
| --- | --- | --- |
| `git clone`、fetch 或 pull 接收对象很慢 | `git_race` | 匿名 HTTPS 取对象时先复用原连接。850 毫秒后仍然缓慢时启用一条备用连接。服务器可能要重复打包。 |
| Release 附件下载有速度但上不去 | `download_boost` | 依赖 `flow_rescue`，需关闭 `segmented_downloads`。单连接在约 600 毫秒的上游等待中低于 4 MiB/s 且还剩至少 1 MiB 时，最多增加四条连接。分段请求与重叠数据可能增加流量。 |
| Download ZIP 或源码 tar.gz 进度很慢 | `archive_race` | 仅识别 `codeload.github.com` 的标准归档路径。主连接先用 900 毫秒，进度慢时再比较另一份回复。重新生成的归档可能不同。 |
| 文件行提交消息、最新提交或 Release 附件列表长时间显示占位条 | `repo_boost` | 优先用现成的 HTTP/2 连接。仅对三个只读路径中的慢请求在 650 毫秒后多试一次，优先使用空闲连接。网页脚本、普通页面和 API 不参加。 |

Git 和源码包主要比较前 1 MiB，网页信息比较前 256 KiB。较短的完整成功回复可以立即胜出。Git 或源码包在首次等待结束时已稳定传入至少 512 KiB 就跳过初次备用请求。两路速度拉开时可提前结束比较。首次成功响应头到达后最多再比较 5 秒，网页信息为 3 秒。比较期间客户端可能暂时看不到进度。主连接为 HTTP/2 时，Git 和归档的第一条备用连接尝试 HTTP/1.1。若所有连接都慢、服务器本身在计算或者慢在浏览器执行脚本，收益可能很小。

Git 和源码包同一时刻最多两路，前后合计最多额外尝试两次。匿名响应在开头传完后出现停顿、明显低速或中断时，若仍有机会且已交付不超过 8 MiB，可从头再取一次。仅当响应头匹配、已交付的每个字节都相同、备用连接已领先时才切换。最多追赶 60 秒。超过上限或内容变化时，原连接断开仍需重试。

开启后观察面板的额外请求、备用胜出、核对接手和分段贡献。如果很少胜出或经常限流，可单独关闭对应选项。四项本身均不调用 GitHub REST API。基础设置中的 `release_api_fallback` 沿用旧版默认开启，仅在公开附件入口遇到服务器错误或错误节点时尝试官方 API，每次最多两次查询。限额紧张时可单独关闭。详见[适用条件、实测和验证方法](docs/slow-transfers.md)。

## Linux

Linux 版是单个静态可执行文件，分 x86_64（`linux-x64`）和 64 位 ARM（`linux-arm64`）两种，不依赖发行版自带的 OpenSSL 或 glibc。把 `GitHubTurbo-<版本>-linux-<架构>.tar.gz` 解压到固定目录后运行：

```sh
sudo ./github-turbo enable     # 启用；普通用户运行时会自动请求 sudo
sudo ./github-turbo disable    # 停止并恢复全部设置
sudo ./github-turbo recover    # 启动失败或异常退出后恢复
./github-turbo git clone ...   # 单条 git 命令走加速引擎，无需 root，不改系统设置
```

`enable` 会做以下改动，每一项在改之前都先记入 `state/session.json`：

- 把本机 CA 加入系统信任库（Debian/Ubuntu/openSUSE 用 `update-ca-certificates`，Fedora/RHEL/Arch 用 `update-ca-trust`）。git、curl、wget、Python `urllib` 等大多数程序会读取它。自带证书包的程序需单独设置，例如 `NODE_EXTRA_CA_CERTS=/usr/local/share/ca-certificates/github-turbo.crt`，Python `requests` 用 `REQUESTS_CA_BUNDLE=/etc/ssl/certs/ca-certificates.crt`。
- Firefox 在 Linux 上不读取系统信任库，因此会在 `/etc/firefox/policies` 写入企业策略，让它信任本机 CA（已有的 `policies.json` 会合并而不是覆盖；支持 Snap 与 deb 版，不支持 Flatpak）。`enable` 后需重启 Firefox。
- 在 `/etc/hosts` 中把常用 GitHub 域名指向 127.0.0.1。原有的 GitHub 条目会被注释，停止后放回。
- 在执行 sudo 的用户的 `~/.ssh/config` 中为 github.com 加入 `ProxyCommand`。
- 引擎和守护进程在独立会话中运行，关闭终端或退出 SSH 不影响加速。引擎意外退出时，守护进程会恢复全部设置。
- 在 systemd 系统上，若启用期间机器断电或重启，`github-turbo-recover.service` 会在下次开机时恢复设置；正常停止时该服务会被删除。

`disable` 还原所有文件后会销毁本机 CA 的私钥，下次 `enable` 会生成一个名称不同的新 CA。Firefox 即使在策略移除后也会保留曾被要求信任的 CA 记录，销毁私钥使这类残留信任无法被利用。手动指向 CA 文件的程序（如 `NODE_EXTRA_CA_CERTS`）路径不变，会自动用上新 CA。

127.0.0.1 的 443 端口必须空闲。若 80 端口已被 Web 服务占用、53 端口已被本地解析器占用，引擎会跳过这两个监听并给出提示，此时只是 `http://` 形式的 GitHub 链接不再自动跳转。Linux 没有像 Windows 那样安全的按域名整体分流 DNS 的系统机制，因此只加速列出的域名（github.com、api、raw、codeload、Release 资源、头像等），其他 GitHub 域名照常直连。Docker 容器使用自己的 `/etc/hosts` 和证书库，不受影响。

## 默认做了什么

| 层面 | 实现 |
| --- | --- |
| 系统接入 | Windows NRPT 为 GitHub 域名及子域名指定本地 DNS；常见域名与既有冲突 hosts 条目做可恢复映射 |
| 独立解析 | Cloudflare、Google、阿里、DNSPod DoH 并发获取 IPv4/IPv6，阿里 DoH 额外采样不同 EDNS 子网；固定解析器启动地址，保留 TLS 校验，避开被接管的系统解析 |
| IP 优选 | 实时 DoH 优先，hosts 与内置候选延迟兜底，每组最多探测 8 个分散候选；验证原域名证书；标准 SNI 优先，无 SNI 延后竞争 |
| 线路健康 | 按域名及线路记录延迟、完整大响应吞吐与失败冷却；421、429、5xx 和连接错误分别处理；限流不触发重放；网页线路短期落盘，下载每次启动重新学习 |
| 本地 HTTPS | 每台机器独立 CA；客户端到本机、到真实 GitHub 两段 TLS；上游始终校验证书链与原始主机名 |
| HTTP 转发 | 前后端 HTTP/2，复用已验证的 TLS 探测连接，跨客户端复用同域名上游连接；不支持时使用 HTTP/1.1；流式请求/响应、Range、Cookie、认证头与独立 HTTP/1.1 WebSocket 升级；强制 Host 与 TLS 目标一致 |
| 连接与缓存上限 | 最多 96 条共享上游连接、64 个池；网页池最多 6 条连接，下载/Git 池最多 4 条；网页请求会分散：每条连接同时承载 4 个请求，更多的请求并行新开连接（最多等待 2 秒），6 条都已打开后才继续共用；主机在使用期间保留 1 条空闲连接备用。当速度按连接受限时这很重要：一个页面通过单条连接请求上百个脚本，全部只能分享这一条连接的速度；网页连接闲置 300 秒回收，下载连接闲置 90 秒回收；公共静态缓存最多 16 MiB、128 项、单项 2 MiB，不缓存带 Cookie/认证/签名参数的请求或账号网页 |
| 失败回退 | 无正文的 GET/HEAD 遇到 5xx 或错误节点会有限尝试其他线路。默认不重发 POST。只有手动开启 Git 克隆与拉取加速后，合格的匿名取对象请求才可能重复发送。 |
| Release | 先走原下载。慢连接救援默认开启，提前并行和主动分段试探默认关闭。分段核对强 ETag、Content-Range 和长度。公开附件入口出错时可使用官方 API 回退。 |
| Git | 普通 HTTPS clone/pull/push 走本地反代；当前用户 OpenSSH 为 github.com/ssh.github.com 设置专用 ProxyCommand，连接官方 SSH 443 入口 |
| 可选上游 | 配置本机 HTTP CONNECT 出口后，与直连共同参与选路；上游故障不影响未指定 proxy 模式的直连尝试 |
| 恢复 | 持久化会话记录、原生进程守护、登录恢复任务；hosts 无并发变化时按字节恢复，有变化时撤回本程序标记并保留外部编辑 |

HTTP 明文的 GitHub URL 会重定向到 HTTPS。本地 DNS 对 GitHub 域名返回 IPv4 回环，真实上游仍可使用 IPv6，但只在确认 IPv6 可用之后。本地检查不发送任何数据：路由必须使用原生全局地址，Teredo、6to4、唯一本地和链路本地地址都不算。通过后，还需一次 TCP 握手（最多 1.5 秒，每 30 分钟重复）连通公共 IPv6 解析器；在此之前只使用 IPv4。连续三次 IPv6 连接失败会停用 IPv6 十分钟。停用期间不发 AAAA 查询，也不尝试任何 IPv6 地址（包括缓存中的）。面板底部和 `/status` 的 `ipv6` 字段显示当前状态。HTTP/2 开关控制上游协商，前端同时支持 HTTP/2 和 HTTP/1.1。

## 回顾 0.6.0 的更新

- **慢连接救援**（`flow_rescue`，默认开启）：大文件下载卡住时，从中断处改用新连接继续。见下文“慢连接救援与缓存”。
- **连接预热**（`prewarm`，默认开启）：启动时预先连接常用 GitHub 域名，使用期间保持一条连接就绪。
- **Git 克隆竞速**（`git_race`，默认关闭）：实验功能，见下文。
- **`github-turbo.exe git <参数>`**：不启用系统接入，单独让一条 git 命令走加速引擎。
- **IPv6 检测**：只有确认本机网络 IPv6 可用后才使用，连续失败会暂停。没有 IPv6 的电脑不再发 AAAA 查询，也不再尝试 IPv6 连接。
- **DoH 更快**：超时更短，失败的解析服务跳过 60 秒，结果在后台刷新。
- **面板**：新增“开源许可与致谢”面板（默认折叠，页脚有入口），页脚显示 IPv6 状态。
- 发行包现在包含 `README_zh.md`，每个打包的依赖都附带许可证文本。

0.5.0 的配置文件可以继续使用，新选项取默认值。

## 0.5.0 选路调整

实时 DoH 优先开始连接，400 ms 后才启动 hosts 与内置候选兜底；拿到可用解析后立即连接，慢解析服务在后台继续补全。候选分散取样，避免表中前一段 IP 挤掉后面的地址。

后台每小时更新 [jianboy/github-host](https://github.com/jianboy/github-host)、[GitHub520](https://github.com/521xueweihan/GitHub520)、[maxiaof/github-hosts](https://github.com/maxiaof/github-hosts)。只采纳 GitHub 范围内的公网地址，成功数据最多保留 24 小时；来源表不直接写入系统 hosts，连接仍校验 GitHub 原域名证书。

网页按连接延迟选路；Release、objects、codeload 和 Git 使用独立连接池与线路缓存。下载先尝试 DNS 首选地址，其他地址每个延后 150 ms 接替，避免微小握手差异决定下载出口。只采纳完整且不少于 4 MiB 的 200 响应学习吞吐，忽略短片段和 206；下一次请求避开已观察到的慢线；传输变慢时可改用新连接继续（见下文）。0.4 的旧线路缓存自动失效，下载每次启动重新学习；网页线路只短期落盘。

新增 `host_sources`、`adaptive_routing` 开关，默认开启。学习结果反映当前文件和下游读取速度下的实际端到端吞吐，不代表 IP 的固定带宽。历史仅保留在进程内六小时，不保存 Cookie、Token 或下载签名 URL；更换网络后可点“重新选路”清除。

旧的静态 GitHub hosts 表可能固定到过期线路。停止其他加速器后，可用管理员 PowerShell 执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\hosts.ps1 -Action clean
```

完整备份与 SHA256 记录保存在 `state/hosts-backups`，其余 hosts 条目保留。恢复使用同一脚本的 `-Action restore -Backup 完整的备份.json路径`；若清理后又有编辑则拒绝覆盖。此清理与启停时临时接入、恢复 hosts 分开。

## 慢连接救援与缓存

默认开启的 `flow_rescue` 只在需要时加开连接。完整 GET 至少 4 MiB、强 ETag、长度明确且内容未压缩时，等待上游约一秒后低于 512 KiB/s 且剩余至少 1 MiB，或者连接中断，就从当前偏移请求缺失区间。末尾即使只剩几十 KiB，连续两秒无数据也可触发。客户端消费慢的时间不计入速度判断。

救援期间最多同时使用四条分段连接。参考本次传输中其他连接的实际速度，优先协助卡住或明显落后的分段。各条都慢但稳定时尽量保留。原流保留到新连接实际领先，乱序数据窗口最多 8 MiB。每个 206 回复都要与原始强 ETag、绝对字节范围与总长度一致。服务器忽略 Range 或版本不符时停止发起新分段。启用 `download_boost` 后还支持指定起点、读取到文件末尾的单个 `Range: bytes=N-`，要求应答为匹配的 206，剩余至少 4 MiB。客户端指定了终点、多段区间或不匹配的条件时不介入。

DoH 超时已缩短（连接 800 ms，单次查询 1.5 秒），出错的解析服务跳过 60 秒，解析结果保留更久并在后台刷新。详情、测量结果和局限见 `docs/flow-rescue.md`。

## 连接预热

新增 `prewarm` 开关，默认开启：引擎启动时连接 `github.com`、`api.github.com`、`github.githubassets.com`、`avatars.githubusercontent.com` 和 `raw.githubusercontent.com`，这些连接上不发送任何请求。其中最近一小时用过的站点会保持一条可用连接，不再使用后停止。“重新选路”会取消以上全部操作。本机没有路由的地址（例如没有 IPv6 的网络上的 IPv6 地址）不再查询和探测。设计理由与测量结果见 `docs/dev-sidecar-review.md`。

## Git 克隆竞速（实验）

`git_race` 先复用查询引用时的连接，识别带或不带 `.git` 的 HTTPS 克隆地址。只有匿名 `git-upload-pack` POST 中能读到请求对象的 `want` 才允许另试连接。普通和 gzip 请求体的声明大小和解压后大小都需在 1 MiB 内。带认证头、Cookie、查询参数、未知长度或非预期编码的请求按原样发送。不会重复 push、SSH 和引用列表请求。Git 始终只收到一份回复。重试的 pack 若含不同的进度消息或数据，会放弃此次接手。旧版两路同时请求的历史实验见 [0.6.0 记录](docs/git-race.md)。

## 免配置执行单条 Git 命令

不启用系统接管时，也可以让单条 git 命令经过 GitHubTurbo（思路来自 fgit）：

```powershell
.\github-turbo.exe git clone https://github.com/OWNER/REPO.git
.\github-turbo.exe git push origin main
```

无需管理员权限，不修改任何设置：不改 `hosts`、NRPT、证书或 git 配置。程序在随机本地回环端口启动一个私有引擎，并以单次命令参数 `-c http.https://github.com/.proxy=...` 运行 git，git 启动的子进程会继承该参数。引擎只负责选择 GitHub 地址并原样转发加密数据，git 仍校验 GitHub 自己的证书，push 和私有库照常可用。若系统接管已在运行，git 将原样执行。返回 git 的退出码；设置 `GITHUB_TURBO_DEBUG=1` 可查看引擎日志。仅作用于 `https://github.com/` 远程（不含 SSH 和 Git LFS 对象域名），反向代理类功能（HTTP/2 复用、救援、竞速、缓存）不适用。对 curl/curl 浅克隆的四组对比中，速度差异不可靠。详情及与 fgit 的对比见 `docs/fgit-review.md`。

## 可选配置

编辑 exe 旁的 `config.json`，重新启用生效。例如已有本地代理时：

```json
"upstream": "127.0.0.1:10808"
```

全局 `mode` 可选 `auto`、`direct`、`proxy`，`proxy` 必须配置上游。`host_modes` 为精确主机名覆盖，例如 `{"raw.githubusercontent.com":"proxy"}`。默认没有强制代理域名。

`ip_overrides` 可给指定域名提供临时候选公网 IP；不要长期保留过期 CDN 地址。默认先用实时 DoH，内置清单与三个 hosts 来源提供延迟启动的兜底候选；每次上游 TLS 连接仍验证原始主机名。

`optimization` 中默认开启 `http2`、`public_cache`、`seed_routes`、`probe_reuse`、`range_memo`、`adaptive_split`、`host_sources`、`adaptive_routing`、`flow_rescue`、`release_api_fallback` 和 `prewarm`。默认关闭 `segmented_downloads`、`range_pipeline`、`git_race`、`archive_race`、`repo_boost` 和 `download_boost`。面板修改会写回当前配置。切换慢请求加速开关会保留已有连接和线路，正在传输的请求继续完成。

只需要显式代理时，可在独立配置中设置 `transparent.enabled: false` 后运行 `github-turbo.exe serve <配置路径>`；此时不修改系统、不终止客户端 TLS，也不具备改写客户端 SNI 的能力。

## Release 与克隆

启用后可直接用浏览器下载 Release，或执行普通 `git clone https://github.com/OWNER/REPO.git`。自动接管改善网络路径，不改变仓库历史与文件语义。

下载脚本支持 curl 续传和可选 aria2 四路分段：

```powershell
.\scripts\download.ps1 -Url '实际的 Release HTTPS 地址' -Output '.\package.zip'
.\scripts\download.ps1 -Url '实际的 Release HTTPS 地址' -Output '.\package.zip' -Aria2 'C:\Tools\aria2\aria2c.exe'
```

高级设置里的 `segmented_downloads` 是独立的主动分段实验。最多同时处理两个下载，每段 256 KiB。先比较单流和四路分段的首批 1 MiB，单流先完成、分段验证失败或三秒内未完成时继续原流。它会暂停慢连接救援与提前并行，且不处理客户端已指定的 Range。分段的一致性检查无法代替发布者的文件校验值。

Git 传输保持原始仓库语义。只需要当前代码时可以自行使用 `git clone --depth=1`；大型仓库可按需求采用 `--filter=blob:none --sparse`，这些选项不强制开启。

## 构建与验证

环境：Windows x64、Rust/MSVC。发行构建静态链接 MSVC CRT。运行无需 Python、Go、Node、BoringSSL 或另装 .NET。PowerShell 用于启停时的 Windows 设置变更；正常运行只有引擎和带托盘的原生守护进程，无 WebView 常驻进程。aria2 路径示例需替换为本机实际位置。

```powershell
cargo test --locked --target x86_64-pc-windows-msvc
cargo clippy --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
.\scripts\build.ps1
python .\scripts\integration.py
```

制作候选版（RC）：运行 `.\scripts\package-rc.ps1`（加 `-NetworkSmoke` 可同时测试经 GitHub 的 `git ls-remote`）。要求工作区无未提交改动，且 `Cargo.toml` 中的版本尚无正式包。脚本依次运行 rustfmt、clippy 和测试，生成 `packages\rc\GitHubTurbo-<版本>-rc.<n>-windows-x64.zip`、`.sha256` 文件及记录提交和逐文件哈希的清单，并运行一次包内程序确认能启动。RC 编号自动递增，已有包不会被覆盖。

Linux 构建（在 Linux 上进行，需要对应架构的 musl 目标、perl、make 和 python3；本机架构构建需 `musl-tools`，交叉构建需 `cargo-zigbuild` 和 zig）：`./scripts/package-linux.sh [--arch x64|arm64]` 会运行测试、构建静态程序，并生成 `packages/GitHubTurbo-<版本>-linux-<架构>.tar.gz`、`.sha256` 文件，以及全部 crate 和静态链接的 OpenSSL、musl 的许可证文本。

默认命令是 `enable`；其他命令为 `disable`、`recover`、`serve`、`diagnose`、`pac`、`git <参数>`。`init-ca` 和 `watch` 是内部管理命令。exe 旁配置优先；手动 serve 可指定配置文件。

## 当前边界

这是 Windows 首个系统接入版本，尚未完成跨机器兼容、长期运行和安装器验收。它覆盖遵循 Windows 解析规则的 GitHub 域名及常见显式 hosts 映射；自带 DoH、固定 IP、远程代理、自带证书库/证书固定、另一个用户或服务账户的程序，可能绕过接管或需要独立配置信任。Firefox 自定义证书库、非 OpenSSH 的 SSH 客户端需要单独验证。

对 GitHub Pages 自定义域名不自动接管；不代理与 GitHub 无关的网站。端口 80/443/53 被其他本地服务占用时，启用会失败并恢复已做改动。SSH 使用 ProxyCommand，不占用本机 SSH 服务端口。

IP/TLS 优选不等于持续吞吐最优；实际请求回退不能保证所有线路故障都可恢复。常规下载仅在满足慢连接救援条件时支持分段续传。匿名 Git 和源码包另有前 8 MiB 的有限接手能力，其余中断由客户端处理。当前没有 Release 文件磁盘缓存和后台下载队列。官方 API 回退仅适用于可匿名查询的公开 Release，也受 API 限额约束。

即使独立直连优化全部失败，纯本地软件也不能创造新的远端出口；此时可配置可选上游。Web 面板显示运行状态，不等价于所有目标都已验证可达。

开发资料留在源码目录：历史选型 `docs/research.md`，本次参考吸收与验证 `docs/gitport-integration.md`；旧版报告保留。便携包只包含程序、配置、使用说明和依赖许可，不包含开发机诊断资料或 state 目录。内置候选数据的 GitPort Apache-2.0 许可与来源说明位于 `third-party/gitport`。

## 真实测速平台

双击源码目录或独立测速平台包内的 `bench/Start.cmd` 打开本机测速实验室（默认端口 18190）。它使用独立端口与私有 CA 对照冻结旧版、当前构建、独立 DNS 直连和可用的 GitPort，支持真实网页、Raw、Release、Git 克隆与内容校验，输出实时统计和离线报告。测试平台需要 Python 3.8+、Git、curl；日常加速器不增加运行时依赖。

测量方法、命令和流量预算见 `bench/README.md`；本轮逐项实验与取舍见 `docs/validation-0.4.md`。默认不开启没有稳定公网收益的分段流水线。

0.4.1 修正 Release 回归：固定同一组 IP 的四轮测试中，启用分段比关闭时更慢且出现一次超时，因此默认停止分段试探。TLS 复用与 IP 优选继续启用，详见 `docs/release-regression-0.4.1.md`。
