# 在 Android 上使用 GitHubTurbo

Android 10 及以上可用。通用 APK 包含 `arm64-v8a`、`armeabi-v7a` 和 `x86_64` 三个架构。应用包名为 `io.github.candytek.turbo`，界面为中文。手机端直接运行 Rust 核心，使用时不需要电脑、ADB 或 Root。

## 从哪里开始

| 想做的事 | 手机上的操作 | 使用范围 |
| --- | --- | --- |
| 给 GitHub 客户端或其他 App 加速 | 选择「应用 VPN」，选应用并授权，重新打开目标 App | 在本机转发所选应用连接指定 GitHub 域名的 TCP 443 流量，无需证书 |
| 下载源码 ZIP | 在「下载」页粘贴公开仓库首页地址并点「开始下载」 | 默认分支 HEAD 的快照，不含 Git 历史 |
| 下载 Release 附件 | 在 Release 页面复制某个附件的下载链接，粘贴到「下载」页 | 公开的 HTTPS 文件，不接收登录 Cookie |
| 用 Termux 克隆 | 在「加速」页选择「本机代理」，点「开启加速」后进入「用法」 | 命令内指定代理的 Git HTTPS 请求 |
| 给其他应用优化 GitHub 解析 | 在「加速」页选择「智能 DNS」，阅读提示并由自己确认 VPN | 能使用系统 DNS 的应用，同时保留本机代理 |

### GitHub 官方客户端和其他 App

1. 在「加速」页选 **应用 VPN**。升级会保留以前明确选择的接入方式，旧用户可能需要手动切换一次。
2. 点「选择应用」，按名称或包名搜索。已安装的 GitHub 官方客户端（`com.github.android`）会排在前面。若链接转交给浏览器或独立下载器，也勾选实际发起访问的应用。点「保存」。
3. 点上方开关，核对范围后确认 [Android VPN 授权](https://developer.android.com/develop/connectivity/vpn)。同一用户通常只能保留一个 VPN，开启可能断开原 VPN。返回首页先看到「VPN 已连接」。
4. 点「打开应用」切到已选 App，刷新仓库，或访问一个公开的源码包。若一直没有命中，退出并重新打开目标 App。回到 GitHubTurbo，看首页是否显示 **已转发**，查看「设置 → 应用 VPN」里的独立计数。点首页开关可停止，停止后再修改所选应用。

<p>
  <img src="android-vpn-home.png" width="278" alt="应用 VPN 首页已转发一条连接，接收总量 4.3 KiB，当前连接已归零">
  <img src="android-vpn-stats.png" width="278" alt="设置页显示 DNS 命中 6 次、转发 1 次，未发现慢速或连接异常">
</p>

图中选择的是独立测试应用 `Turbo VPN Check`。短下载已经结束，所以「当前连接」为 0。「已转发」和累计接收量仍保留。DNS 查询次数包含不同记录类型，并不等于文件请求次数。日常使用时选择你自己的客户端即可。

无需设 Wi-Fi 代理、导入 CA 或关闭证书校验。客户端继续与 GitHub 协商 HTTPS。面向 API 24 及以上的 Android 应用默认只信任系统 CA，详见 [Android 网络安全配置](https://developer.android.com/privacy-and-security/security-config)。安装一份用户证书不能保证某个第三方客户端会信任它。

| 看到的现象 | 如何判断 |
| --- | --- |
| 只有 VPN 图标，DNS 命中为 0 | 核对应用和所处用户，确认外部链接由谁打开。旧连接、缓存的公网 IP、应用自带的加密 DNS、强制私人 DNS 或应用内代理都可能绕过分流。 |
| DNS 有命中，接收量为 0 | 应用可能只预查域名，或者未使用 TCP 443。等旧连接结束后重新访问。 |
| 已转发，当前连接又变成 0 | 已收到上游字节，短连接结束后当前数可归零。转发量含 TLS 握手和协议开销，不能据此推断请求一定成功或速度一定提高。 |
| 很快连上，但经常握手失败 | 可试「预先验证线路」。它只影响应用 VPN 的新连接。若没有改善就关掉，减少额外握手。 |
| 已转发，列表仍加载慢 | 远端计算、应用渲染和限流仍会影响用时。VPN 无法读取请求路径，不会重放 API 查询。下载公开大文件可直接分享链接到「下载」页。 |

默认先用 Android 原网络解析并连接，已有有效的已验证路线时优先复用其地址。首选约 160 毫秒仍未建立 TCP 或提前失败时，再尝试另一条路径。仅一条连接会拿到应用发送的数据。开启「预先验证线路」后优先使用加密 DNS 和内置候选地址，通过独立的 TLS 握手验证域名后再连接，首次可能更慢。探测不向 GitHub 发 HTTP 请求，不占用 REST API 查询额度。

#### 分流范围和限制

GitHubTurbo 使用 [Android 按应用名单](https://developer.android.com/reference/android/net/VpnService.Builder#addAllowedApplication(java.lang.String))，只展示当前用户下有启动入口的应用，不申请全量应用清单权限。Android 按 UID 分流，共享 UID 的应用可能一起生效。未选应用继续使用原网络。应用 VPN 与本机代理互斥，VPN 不监听 18080 端口。配置在本机保存所选包名，不记录浏览历史或请求正文。

- 只为虚拟 DNS `198.18.0.2/32` 和固定映射网段 `198.18.1.0/24` 添加分流路由，无 IPv4 或 IPv6 默认路由。所选应用通过系统 DNS 查询指定域名时，A 记录返回固定虚拟地址，TTL 为 10 秒。AAAA、HTTPS 和 SVCB 查询返回空答案，避免根据其他地址提示绕过映射。要求 DNSSEC 的查询和其他域名交还原网络解析。
- 映射覆盖 `github.com`、`api.github.com`、`codeload.github.com`、Release 附件、Raw、头像、部分静态资源和文件域名，完整名单见 [Rust 映射表](../src/vpn.rs)。任意 GitHub Pages 网站不在范围内。Rust 上游使用公开地址。
- 转发只支持 TCP 443，UDP/QUIC 客户端需要支持回退到 TCP。在所选应用中使用映射域名的 SSH、明文 HTTP 和其他端口可能失败。需要这些协议时请取消勾选对应应用。停止 VPN 后若目标 App 仍缓存虚拟地址，请等缓存到期或重新打开。
- Rust 使用 [smoltcp](https://docs.rs/smoltcp/0.14.0/smoltcp/) 管理本地 TCP 状态，同时最多 64 条连接。加密数据在 Rust 和虚拟网卡间直接收发，DNS 报文通过私有数据报套接字交给 Android 处理。无远程 VPN 网关。

### 文件下载

内置下载可以独立使用。支持浏览器分享纯文本链接，分享只填入地址，需要点击按钮才开始传输。以下示例中的 `OWNER`、`REPO`、`TAG` 和文件名请换成实际值。

- `https://github.com/OWNER/REPO` 或相同地址加 `.git`，直接请求 codeload 的 HEAD 归档。
- `https://github.com/OWNER/REPO/archive/refs/heads/main.zip`，下载指定分支。标签归档、codeload 的 ZIP 和 tar.gz 直链也可以使用。
- `https://github.com/OWNER/REPO/releases/download/TAG/file.zip` 或 `https://github.com/OWNER/REPO/releases/latest/download/file.zip`。Release 介绍页没有指定具体文件，无法直接下载。
- `https://raw.githubusercontent.com/OWNER/REPO/main/README.md`，下载公开 Raw 文件。

一次下载一个文件。文件保存到系统的 `Download/GitHubTurbo/`。下载中使用 [MediaStore 的待完成条目](https://developer.android.com/training/data-storage/shared/media)，完成后才发布。重名时保留原文件，记录使用系统实际分配的新文件名。取消会清除当前未完成的文件，重新下载会从头开始。应用进程异常退出时，下次启动服务会检查并清理自己留下的未完成条目。

点击「最近保存」可打开文件、复制 SHA-256、查看首字节耗时或清除记录。清除记录不删除文件。SHA-256 是应用对收到的数据计算的结果，需要和发布者公布的可信摘要核对。应用不会自动安装下载的 APK。

### 在 Termux 中使用 Git

先开启「本机代理」。默认客户端与 GitHub 直接进行 TLS 验证，Rust 负责挑选目标地址并转发加密数据。建议使用单次命令，避免影响其他仓库。

```sh
git -c http.https://github.com.proxy=http://127.0.0.1:18080 clone https://github.com/OWNER/REPO.git
```

本机仅开放 `127.0.0.1:18080`，可供同一设备上的其他应用连接。该端口只接受指定 GitHub 域名的 HTTPS CONNECT，不提供桌面管理页面、全局 HTTP 转发或 SSH。请勿把它设为整台手机的系统代理。停止加速后，使用普通 Git 命令即可。

### 智能 DNS 的边界

此模式使用 [Android VpnService](https://developer.android.com/develop/connectivity/vpn)。仅为虚拟 DNS 地址 `198.18.0.2/32` 添加路由，没有 IPv4 或 IPv6 默认路由。Rust 只处理允许范围内的 GitHub A 或 AAAA 查询。适用的成功答复保留查询 ID，TTL 为 30 秒。其他域名、要求 DNSSEC 的请求、没有合适结果或选路超时的请求交回原网络的 Android 解析器。应用自己的 UID 排除在隧道外。

启用后会占用系统 VPN 位置，可能使正在使用的 VPN 断开。当前只处理虚拟接口上的 IPv4 UDP DNS 包，特殊网络、强制私人 DNS、应用内 DoH、DNS 缓存和自带代理都可能使效果不同。网页、Git 和文件正文仍由原应用直接传输。只开启智能 DNS 不能触发需要读取 HTTPS 请求的四项优化。切换接入方式前请先停止加速。

## 文件和网页优化

在「设置」页点击项目左侧可查看详细说明，右侧开关用于启停。四项默认关闭，按症状单独测试。切换后优先影响新请求。

| 开关 | 何时考虑开启 | 条件、成本与限制 |
| --- | --- | --- |
| Release 大文件 | 大附件单连接一直很慢 | 内置下载和增强代理可用。常规慢速救援默认已开。本项在等待上游约 600 毫秒、低于 4 MiB/s 且余量足够时提前并行。要求官方附件域名、明确长度、强 ETag、至少 4 MiB 和未额外压缩。先增加最多 4 条辅助连接。内置下载在剩余超过 8 MiB、最初和随后约 3 秒总体都很慢时，才可能补到 8 条辅助连接。新增工作只分配未被领取的区间，缓存窗口仍为 8 MiB。 |
| 源码 ZIP 与 tar.gz | 归档开始时卡住或前几 MiB 经常停顿 | 内置下载和增强代理可用。普通 codeload 归档约 900 毫秒仍慢时比较备用连接。稳定传输会跳过。早期中断时最多核对已发送的前 8 MiB，分支变化或内容不一致会拒绝切换。 |
| Git 克隆慢速切换 | 公开仓库取对象时长时间不动 | 需要增强代理。匿名 HTTPS 的 `git-upload-pack` 约 850 毫秒仍慢时比较两路。不会改变克隆深度，跳过 push、SSH、授权头和 Cookie。重新打包可能导致不能接手。 |
| 提交信息与 Release 列表 | 页面已出现，文件旁的提交信息或 Release 附件仍是占位条 | 需要显式使用增强代理并单独信任本机 CA 的网页客户端。仅针对 `tree-commit-info`、`latest-commit` 和 `releases/expanded_assets` 等符合条件的读取，约 650 毫秒仍慢时最多再读一次。不会解决浏览器自身渲染或脚本执行缓慢。 |

**应用 VPN 中的两个下载开关**只对下一条加密连接选路。打开「Release 大文件」后观察 `release-assets.githubusercontent.com` 与 `objects.githubusercontent.com`，打开「源码 ZIP 与 tar.gz」后观察 `codeload.github.com`。连续接收至少 4 秒、累计至少 128 KiB 且均速低于 512 KiB/s，就为该域名临时记下一次慢地址。极慢的连接会继续累积到 128 KiB。数据间隔超过 1 秒会重新计时，避免把闲置连接当成慢下载。换网、调整设置或结束 VPN 会使记录失效。

每个文件域名 3 分钟内最多触发一轮后台验证。Rust 最多用 4 秒验证另外两个候选地址，额外开销为 DNS 查询和 TLS 握手。新连接有已验证的候选就优先试一次，没有就立即照常连接。候选地址在约 160 毫秒内没有连通时，常规选路也会启动。应用复用旧连接时不会换址。当前传输不会被中断、拆分或重放。

在「设置 → 应用 VPN」里可查看下面四个累计数。换址成功只表示连通，实际速度仍取决于网络、远端限速和应用读取速度。

| 计数 | 触发条件 |
| --- | --- |
| 慢速记录 | 检测到持续慢速，开始本轮验证。同一域名在本轮内不反复验证。 |
| 另选地址 | 本次新连接实际接入候选地址。 |
| 达标留用 | 候选连接连续接收至少 2 MiB，均速达到 512 KiB/s。在本轮剩余时间内，它可被同域名的后续 VPN 连接优先使用。短响应或仅 TCP 建连成功不会留用。 |
| 停止优选 | 候选地址建连失败、常规线路先连通、传输报错或持续慢速时，本轮不再优先使用它。后续请求恢复常规选路。 |

试用地址只保存在本次应用 VPN 的内存里，不写入内置下载的共享线路缓存。公开大文件若仍慢，可把链接分享至「下载」，让内置下载器按文件内容决定是否分段或切换。

分段、备用和核对都可能增加实际流量及普通 GitHub 请求数。先在 Wi-Fi 上试用，结合总耗时、分段贡献和备用胜出次数判断是否保留。手机端关闭站点预热、远程 hosts 源和通过 GitHub REST API 查附件的回退。不会为了加速自行消耗 REST API 查询额度。客户端自己发起的 API 请求仍会计入额度。

### 什么时候需要增强代理

只有想让显式配置本机代理的客户端使用 HTTP 层优化时才需要。启用后，**代理可以读取经过它的请求、响应、登录 Cookie 和令牌**。建议仅用于公开内容。避免在登录环境使用。不要把它安装为系统根证书，不要关掉 Git 的证书校验。

1. 先停止加速并等待当前下载结束。在「设置」中阅读说明并开启「增强代理」。
2. 回到首页选择「本机代理」，启动一次代理。应用在自己的私有目录中生成本机 CA 和站点证书。回到「设置」，选择「导出本机 CA 公钥证书」，通过系统文件选择器保存公钥证书。
3. 将自己刚导出的公钥证书复制到 Termux 的 `$HOME/GitHubTurbo-CA.pem`。保管好文件，避免其他应用替换。私钥不会导出。
4. 使用首页「用法」复制命令。Git 的配置只对本次命令访问 `https://github.com` 生效。

```sh
git -c http.https://github.com.proxy=http://127.0.0.1:18080 \
    -c http.https://github.com.sslCAInfo="$HOME/GitHubTurbo-CA.pem" \
    clone https://github.com/OWNER/REPO.git
```

不支持指定 CA、强制证书锁定或不允许为单个站点配置代理的应用，建议使用应用 VPN。停用增强代理后使用不带 `sslCAInfo` 的命令。卸载或清除数据会移除私钥，重新启用后需要重新导出证书。APK 安装签名与此处的本机 CA 用途不同。

## 运行和隐私

- 应用按需启动[前台服务](https://developer.android.com/develop/background-work/services/fgs/service-types)。下载无须先开启主页的加速开关。停止加速时独立下载可以继续，通知中的「全部停止」同时停止两者。最后一项结束后释放服务，不会自动开机接管网络。
- Android 13 及以上可在「设置 → 前台服务通知」主动允许通知。首次打开不会自动请求通知或 VPN 权限。后台限制、电量管理和系统的长时传输限制可能中断任务。
- 备用选路、预验证与内置下载可使用内置地址和 Cloudflare、Google、阿里、腾讯公共加密 DNS 查询目标域名。切换网络时会清理连接和解析缓存。仅保留最近一个成功下载的本地记录，不保存源链接到下载历史。
- 内置下载统计中的接收量针对核心交付的数据，不包括所有失败尝试、协议开销和智能 DNS 模式下由其他应用直接传输的正文。分段贡献只计首次补齐的字节，不能当作节省的带宽。

## 0.7.0-beta.4 验证记录

本版调整文件地址的留用规则。下方 beta.3 记录中有一次换址仅用 62 毫秒建连，下载却用了近 164 秒。因此新版只把换址视为试用。候选实际传输速度达标后才能在应用 VPN 中留用，试用地址不会进入内置下载的线路缓存。

签名版在 Android 13 真机和 Android 10、15 模拟器上从 beta.3 覆盖升级并启动，设备端 APK 的 SHA-256 均与本地产物一致。真机 ARM64、ARM32 和两套模拟器的 x86-64 调试包各通过 12 项设备测试。调试和发布构建的 4 项 JVM 测试、Lint、原生库和签名检查通过。

两个模拟器的独立客户端都验证了按应用分流和停止后路由清理。Android 15 上签名版转发了独立客户端的 HTTPS 连接。公开的 343 字节示例 ZIP 返回 HTTP 200，2 个条目与 SHA-256 校验通过。真机没有安装 GitHub 官方客户端，未在真机上代为开启 VPN，也未安装用户 CA。

离线测试使用两个本地 TCP 监听地址模拟原线路和候选线路。已验证后台检查不阻塞原线路、候选变慢后回到原地址、达标后可留用、再次变慢或报错后停止优选、网络切换与过期结果失效。每秒约 16 KiB 的持续慢流也能累积到检测门槛。Rust 常规测试 108 项、慢速对照 2 项、Python 测试 16 项以及 Windows 本地套接字集成测试通过。

为排查下方公网数据的波动，在 Android 15 的隔离模拟器上，用基于 beta.3 的临时测试构建将上游固定到本机 TCP 服务。让独立 UID 的客户端分别直连和经 VPN 收包。32 MiB 连续发送时，VPN 两轮为 49.8 和 70.3 MiB/s。每 2 毫秒发送 16 KiB、合计 8 MiB 时，直连为 4.2 和 4.4 MiB/s，VPN 两轮均为 4.3 MiB/s。所有文件长度与 CRC 校验通过。此实验只测本机数据转发，不包含公网和 GitHub，临时上游配置没有进入签名 APK。

## 0.7.0-beta.3 验证记录

| 环境 | 验证结果 |
| --- | --- |
| Android 13 真机 | 从 beta.2 覆盖升级，ARM64 签名版启动成功，设备 APK 与发布包的 SHA-256 一致。使用独立调试包，ARM64 和 ARM32 各通过 11 项设备测试。真机未代为确认系统 VPN 授权。 |
| Android 10 与 15 模拟器 | x86-64 各通过 11 项设备测试，签名版保留已选应用。通过「打开应用」启动其他 UID 的测试客户端，GitHub 域名命中分流，普通域名经原网络解析。两套系统均无 VPN 默认路由。 |
| 构建和本地验证 | Rust 常规测试 106 项、慢速对照 2 项、Python 测试 16 项、Windows 本地套接字集成测试通过。调试版和发布版分别通过 4 项 Android JVM 测试及 Lint 检查。签名包的 3 个原生库均核对了 JNI 入口和 16 KiB 对齐。 |

Android 10 的独立客户端用系统默认 HTTPS 校验获取 `octocat/Hello-World` ZIP，解压 2 个条目，SHA-256 与本地参考一致。Android 15 中未勾选的进程仍解析到 codeload 的公网地址。测试未安装 CA，也未向 GitHub REST 或 GraphQL API 发请求。这些结果验证了分流和转发，未在 GitHub 官方客户端中测量速度。

在 Android 15 上用同一个测试客户端下载固定提交的 curl 源码包，成功的各轮均收到 6,240,620 字节，解压 4,072 个条目，SHA-256 与 `bench/cases.json` 一致。首次切回首页看统计时连接中断，未计入用时。复测全程保持客户端在前台。

| 先后顺序 | 连接方式 | 耗时 |
| --- | --- | ---: |
| 1 | 应用 VPN，源码选项开启，已换址 | 163.96 秒 |
| 2 | 关闭 VPN 后直连 | 7.32 秒 |
| 3 | 应用 VPN，源码选项关闭 | 41.26 秒 |
| 4 | 关闭 VPN 后直连 | 78.75 秒 |

不同轮次的公网地址和带宽发生变化。第 1 轮的备用地址 TCP 建连仅用 62 毫秒，持续吞吐仍很低。这个例子说明连接建立快不能保证大文件传输快，表中用时不能作为加速倍率。

## 0.7.0-beta.1 验证记录

| 环境 | 验证结果 |
| --- | --- |
| Android 13 真机 | 签名版以 ARM64 运行，覆盖安装后设备 APK 的 SHA-256 与打包文件一致。独立调试包分别使用 ARM64 和 ARM32，每种架构均通过 9 项设备测试。 |
| Android 10 和 15 模拟器 | x86-64 签名版均可启动。两套系统各通过 9 项设备测试。临时模拟器验证了 VPN 授权、无默认路由、手动停止后路由消失。Android 15 的独立解析客户端成功查询 GitHub 及普通域名，只有 GitHub 查询计入 Rust 命中。 |
| 离线检查 | Rust 94 项常规测试、2 项慢速对照、Windows 本地套接字集成测试及 4 项 Android JVM 测试通过。调试版和发布版 Android Lint 均未发现问题。 |

真机用公开的 `octocat/Hello-World` 验证下载和 Git 代理。仓库 ZIP 用时约 1.30 秒，CRC 和 SHA-256 核对通过。电脑上的 Git 通过 ADB 转发到手机代理，完整克隆且不检出工作区用时约 4.14 秒，`git fsck --full` 通过。HEAD 与 ZIP 中记录的提交一致。真机上没有安装 Termux，也没有启用 VPN。

同一台手机用 `gh_2.103.3_linux_arm64.tar.gz` 测试 Release 下载，大小 13,661,485 字节。两轮都打开了「Release 大文件」，初版用时 92.15 秒，加入 TLS 复用和慢速增补连接后的测试用时 56.75 秒。后者复用 2 次握手，增补 4 条连接，发出 22 次分段请求。两份文件拉回电脑后均与仓库已有的校验值一致。

```text
ee32df2323c8847f5fac6cb6b4b69ca75828e9329a8f22f677021f7b3306ce63
```

这是开发期间两次独立下载，包含网络波动和计时采样差异。两轮均使用调试界面和 Release 模式编译的 Rust 核心，未测无代理直连的基准。结果只能说明这两轮的实际用时。

## 从源码构建

构建需要 JDK 17 或 21、Android SDK 35、Build Tools 35.0.0、NDK 27.0.12077973、Rust 1.91 或更高版本、Python 3 和仓库内的 Gradle 8.13 Wrapper。设置好 `JAVA_HOME`、`ANDROID_HOME`，确保能在命令行使用 `cargo`、`rustup` 和 `python`。在仓库根目录执行。

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android

# 首次生成本地安装签名并打包
.\scripts\build-android.ps1 -CreateKey

# 以后复用原密钥。依赖已经缓存时可以加 -Offline
.\scripts\build-android.ps1 -Offline

# 只构建 ARM64 时仅需 aarch64-linux-android 这个 Rust 目标
.\scripts\build-android.ps1 -Abi arm64-v8a
```

默认输出 `packages/GitHubTurbo-<版本>-android-universal.apk` 和 `.apk.sha256`。脚本会执行 Android 单元测试、Lint、签名验证、16 KiB 对齐检查，并将 APK 中每份原生库与本次 Cargo 产物逐字节比对。版本来自 `Cargo.toml`。

本地签名保存在 `%USERPROFILE%\.android\GitHubTurbo\release.p12`，密码文件 `release.dpapi` 由当前 Windows 用户保护。请妥善备份密钥和可恢复的密码，避免把它们放入仓库。DPAPI 文件依赖原用户环境。覆盖升级要使用相同签名。已有签名时可以在构建进程中同时设置 `TURBO_SIGN_STORE` 和 `TURBO_SIGN_PASSWORD`，密钥别名需为 `githubturbo`。

### 开发与离线验证

```powershell
cargo test --locked --target x86_64-pc-windows-msvc
.\android\gradlew.bat -p android :app:assembleDebug :app:testDebugUnitTest :app:lintDebug :app:assembleDebugAndroidTest
adb -s SERIAL install -r -t android/app/build/outputs/apk/debug/app-debug.apk
adb -s SERIAL install -r -t android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb -s SERIAL shell am instrument -w io.github.candytek.turbo.dev.test/androidx.test.runner.AndroidJUnitRunner
```

将 `SERIAL` 换成要测试的设备。调试包名带 `.dev`，不会覆盖签名版。测试前请停止两版的代理，避免端口竞争。设备测试使用本机套接字、临时证书、模拟 DNS 描述符和应用自己创建的临时下载，不要求授予系统 VPN 权限。实际 VPN 授权、其他应用的 DNS 路径及不同厂商的后台策略需在用户允许的设备环境中另行验证。

独立的 `Turbo VPN Check` 位于设备测试 APK 中，发布版不包含这个入口。在干净的测试模拟器上安装测试 APK 和 GitHubTurbo，在应用 VPN 中只勾选 `Turbo VPN Check`。该入口单独启动时具有独立 UID。手动点 `DNS only` 检查分流，点 `GET public ZIP` 可用默认 HTTPS 校验请求公开的示例 ZIP，检查 ZIP 及 SHA-256。`GET fixed curl ZIP` 对照基准套件里的固定提交测试约 6 MiB 的源码包，并检查本地参考摘要。无需登录，不向 API 域名发送 HTTP 请求。

Android Studio 可直接打开 `android/`。Gradle 默认构建 ARM64。通过 `-PturboAbis=arm64-v8a,armeabi-v7a,x86_64` 选择多个架构。生产代码没有 Java 网络代理依赖。共享引擎在 `src/lib.rs`，Android 生命周期和文件描述符桥接在 `src/android.rs` 与 `src/android/`，HTTP 下载与 DNS 协议边界在 `src/mobile.rs`，分流和 TCP 转发在 `src/vpn.rs` 与 `src/vpn/`。
