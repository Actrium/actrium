# Windows RNW 标签页迁移 TODO

Windows 继续用 WinForms 承载浏览器窗口，普通网页走 WebView2。主进程按 macOS 已运行的链路验包、确认 Publisher 信任、完成 Realm 准入并管理 Service 会话，再把已验证的 `.actr` 交给 RNW Helper。Helper 按验包后得到的 `fingerprint` 分组，每个 Tab 持有独立的视图和 Keel Guest，通过原生子 HWND 嵌入 WinForms 标签页。

## 改动目录与只读参考

| 类别 | 路径与用途 |
| --- | --- |
| 计划改动 | `windows/`。WinForms Tab、RNW Helper、Windows bundle 入口、FFI 适配、身份保护、包缓存、IPC、进程池、测试和本地打包脚本都放在这里。 |
| 可能的小范围改动 | 共享 Keel Host 相关代码，例如 `packages/actrium/src/runtime-host/` 或 `packages/keel/`。先在 `windows/` 做平台适配，确认共享层缺少必要能力后，再针对该缺口调整。 |
| 只读参考或现有依赖 | `macos/` 用于参考 Tab、加载和 Service 流程；`examples/` 用于复用 RNW 示例与测试包；`crates/actrium-core/` 和 `crates/actr-ffi/` 提供现有 FFI；仓库级 `scripts/actrium/` 与 `.github/workflows/` 仅作构建参考。遇到 Windows 绑定或 ABI 缺口时，先列清缺失的调用和影响，再确认是否扩大范围。 |

## 浏览器系统页面

历史和书签沿用 Windows 当前的 `actro://history`、`actro://bookmarks`、数据存储和 WebView2 页面。在拆分 Tab 内容承载时，参考 macOS 的系统页路由与 Tab 行为，检查现有入口、链接打开及关闭重开。ACTR 发现页暂缓；直接输入 `actr://` 所需的 Realm 发现、Profile 和邀请码仍属于加载链路。 [Windows 系统页入口](../../../windows/src/NavigationPolicy.cs#L5) · [Windows 页面实现](../../../windows/src/MainForm.cs#L1608) · [macOS 系统页路由](../../../macos/Actrium/Models/Tab.swift#L60)

## 迁移前基线

- **WinForms** 在 .NET 8 上运行，启用了 PerMonitorV2。`BrowserTab` 固定持有 WebView2，`MainForm` 的激活、关闭和导航直接操作它。会话快照目前记录网页标题、地址和 Tab ID。Windows 需要补 ACTR 入口、RN Tab 承载和可恢复的启动描述。 [项目配置](../../../windows/Actrium.Windows.csproj) · [BrowserTab](../../../windows/src/BrowserTab.cs) · [MainForm](../../../windows/src/MainForm.cs#L1180) · [会话存储](../../../windows/src/BrowserSessionStore.cs)
- **Windows 已有部分所需的 FFI 二进制。** 对工作区的 `windows/native/actrium_core.dll` 用 `dumpbin /exports` 核对，找到了 `parse_actr_uri`、`decode_actr_invite`、`accept_realm_authority`、`accept_realm_profile_update`、`accept_realm_package_publisher`、三种包验证入口和 `stable_content_fingerprint` 对应的 UniFFI 导出。当前 Windows 的 `ActriumCore.cs` 主要绑定浏览器 C ABI。上面的导出已确认存在，.NET 8 能否按正确的签名调用并读回结果在批次 0 验证。 [ActriumCore UniFFI 定义](../../../crates/actrium-core/src/actrium_core.udl) · [Windows P/Invoke](../../../windows/src/ActriumCore.cs)
- **入会与 Service 通信来自另一套 FFI。** macOS 的 `ActrBindings` 来自 `libactr`（`crates/actr-ffi`），其中已有 `RealmMembership`、签名者回调、`verify_realm_front`、Front 元数据和 Actr 节点接口。Windows 现有发布流程只构建、分发 `actrium_core.dll`。`ActrSharp` 当前目标为 .NET 10，现有 C ABI 提供通用 Actor 调用，但没有覆盖这条带 Realm 准入、Front 节点构造与事件回调的完整入口。 [libactr 构建](../../../crates/actr-ffi/Cargo.toml) · [Membership FFI](../../../crates/actr-ffi/src/realm_membership.rs) · [节点 FFI](../../../crates/actr-ffi/src/runtime.rs) · [通用 C ABI](../../../crates/actr-cabi/src/lib.rs) · [ActrSharp](../../../packages/actr-cabi/csharp/ActrSharp/ActrSharp.csproj)
- **RNW 有示例可以起步。** 共享 Actrium 锁 React `19.0.0`、RN `0.79.6`。Windows Keel 示例锁 React `19.1.0`、RN `0.81.5`、RNW `0.81.2`，已有 C++ Win32/Fabric 和 QuickJS JSI。沿用共享运行时的验证组合为 `RN 0.79.6 + RNW 0.79.5`。macOS 的 Guest Host、Windows 平台原生模块和 Release bundle 要一起验证。 [共享依赖](../../../packages/actrium/package.json) · [Windows 示例](../../../examples/keel/windows-demo/package.json) · [共享 Guest Host](../../../packages/actrium/src/runtime-host/StandaloneGuestApp.tsx) · [RNW 0.79.5 依赖](https://raw.githubusercontent.com/microsoft/react-native-windows/react-native-windows_v0.79.5/vnext/package.json)
- **子窗口已有焦点阻塞实测。** 最小 WinForms 实验确认能跨进程挂接 HWND。子窗口持有键盘焦点时，暂停它的 UI 线程 2.6 秒，宿主调用 `SetFocus` 取回焦点约阻塞 2.59 秒。真实 RNW、切 Tab、关页和中文输入纳入下面的验证。 [Win32 SetParent](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setparent) · [跨线程输入队列](https://devblogs.microsoft.com/oldnewthing/20130607-00/?p=4143%2F)

## macOS 加载顺序与复用点

Realm 路径的实际顺序是 **地址与邀请码解析 → Realm Authority → Realm Profile → 入会 → Publisher → Front 验包 → 准备 Service 与存储 → 提交 Tab**。直接打开签名归档走独立的本地信任路径。Realm Profile 明确选择本地文件的情况仍走 Realm 准入和 Publisher 校验。

| 顺序 | macOS 行为与现有入口 |
| --- | --- |
| 1. 解析入口 | `navigateCurrentTab` 先识别 `actr://` 和地址栏直接输入的 `ri_`。链接内的邀请码与地址分离，通过 `decodeActrInvite` 获取目标 Realm，干净地址交 `parseActrUri`。本地实例地址和远端 Realm 分流。 [导航入口](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L1028) · [Realm 地址](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L1531) · [邀请码参数](../../../macos/Actrium/Models/ActrLinkInvite.swift) |
| 2. Authority 与 Profile | HTTPS 获取 Authority descriptor，用 `acceptRealmAuthority` 接受签名键并持久化 pins。按 descriptor 的 `realmsHref` 加载 Realm Profile，用 `acceptRealmProfileUpdate` 处理前序状态、更新、已安装选择和退役。受信任回退和吊销按现有规则处理。 [discovery 入口](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L1744) · [RealmProfileStore](../../../macos/Actrium/Models/RealmProfileStore.swift) |
| 3. 成员资格与邀请码 | 依据验证后的 Profile，用 `RealmMembership.join` 或 `members` 完成开放加入、邀请码兑换或成员检查。随链接携带的邀请码在已是成员时可跳过兑换，用户明确输入的邀请码按显式兑换处理。先保存每安装、每 Realm 的设备身份，再向已验证的 Issuer 兑换；关闭 Tab 可取消页面加载，已确认的成员资格仍属于该身份。 [准入分支](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L1844) · [RealmJoinService](../../../macos/Actrium/Models/RealmJoinService.swift#L229) · [RealmIdentityStore](../../../packages/actr-swift/Sources/Actr/RealmIdentityStore.swift) |
| 4. Publisher | 从 Profile 的 Front Actor Type 取 Publisher domain，再获取该域的 descriptor。通过 `GuestLocalStorage.acceptPublisherProfile` 保存 Publisher pins 和存储身份历史，按固定归档或本地重建规则选签名键。固定归档可以使用符合条件的 retired 键，撤销键不再用于本次提交。提交前重新确认 Publisher 信任仍有效。 [Publisher 查找](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2172) · [Publisher 信任与提交](../../../macos/Actrium/Models/RealmProfileStore.swift#L278) · [签名键选择](../../../macos/Actrium/Models/RealmProfileStore.swift#L357) |
| 5. Front 验包与缓存 | 从签名 Profile 取得选择和摘要。缓存命中仍要按当前 Profile 和键重新验证。远端先校验下载摘要，再用 `ActriumCore.verifyRealmFrontPackage` 验证归档及 Profile 约束，用 `ActrBindings.verifyRealmFront` 核对 Front 与 Service 类型，随后用已验证的归档做按 SHA-256 的缓存和暂存解包。Realm 选择的本地 Front 另走用户授权和本地路径规则。直接打开签名归档则使用独立的可信键来源、签名及逐文件完整性验证。 [远端 Front](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2014) · [双层校验](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2470) · [本地 Realm Front](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2192) · [归档导入](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2866) |
| 6. Service 与 Tab 提交 | 只为声明了 Service RPC 或事件的 Front 构造绑定。使用 `actriumSessionMetadataForFront` 提取已验包的路由和能力，再以同一设备身份调用 `newFromFrontWithMembershipAndEvents`、启动节点并发现目标 Service。**当前 macOS 将 `actriumAttachEnabled` 设为 `false`**，实际走 `preparePeerRpc` 和 `callPeer`。存储及能力准备完成、Profile 和 Publisher 仍有效时，才把 Front 和绑定提交给 Tab。 [绑定条件](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2429) · [节点启动](../../../macos/Actrium/Models/RealmServiceBinding.swift#L1695) · [现用 RPC 路径](../../../macos/Actrium/Models/RealmServiceBinding.swift#L722) · [Tab 提交](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2107) |

macOS 主进程还持有 Service 绑定与 Renderer 的对应关系。Service 调用、订阅、回复流都经主进程检查归属与代次，关闭或替换时撤销旧资源。RN 进程分组参考 `Tab.bundleFingerprint` 的脚本哈希及 RendererPool 的分配规则。会话按 Tab，存储按验证过的应用和 Publisher 身份处理。 [Renderer IPC](../../../macos/Actrium/MultiProcess/RendererProcessPool.swift#L891) · [Service 绑定生命周期](../../../macos/Actrium/Models/RealmServiceBinding.swift#L1820) · [Tab fingerprint](../../../macos/Actrium/Models/Tab.swift#L274) · [存储来源](../../../macos/Actrium/Models/ActrPackageManifestReader.swift#L25)

## 实机验收范围

首版基础范围为签名的 `actr-package/2` Front，使用 `keel.guest/1` JavaScript Guest。开发交付本地打包脚本、必要的复现步骤和已知限制，整体验收由你在 Windows 上用真实 `.actr` 包操作。Echo 可用来先验证渲染与 RPC。 [Front 运行约定](../../product/actrium-v1/06-runtime-and-protocol.zh.md#L120) · [Echo manifest](../../../examples/actrium/echo/app/manifest.toml)

| 验收项 | 通过标准 |
| --- | --- |
| 真实包体验 | 从 Windows 客户端打开本地签名 Front，或通过地址栏 `actr://` 及邀请码打开 Realm。验证验包、画面、中文输入及应用实际用到的 Host 能力。依赖 Service 的应用验证真实响应，声明持久化的应用验证重开后的数据。 [Guest linkage](../../../packages/actrium/src/runtime-host/v1-guest.ts#L37) · [启动时的能力检查](../../../packages/actrium/src/runtime-host/StandaloneGuestApp.tsx#L286) |
| 进程分组 | 打开同组 X1、X2 和异组 Y1。核对 X1、X2 共用 PID，Y1 使用独立 PID。X1、X2 各有视图和 Guest，关闭单页时另一页仍可操作。 |
| 会话和数据 | 同一个 App 分别打开两个 Realm，确认请求走各自的 Service 会话，权限按 Tab 生效，数据按签名应用身份及约定的 Realm、账号规则共享或隔离。关闭或重建 Tab 后，旧实例的回调不会更新新页面。 |
| Helper 卡死 | 让 Helper 进程保持运行、UI 线程暂停，分别操作切 Tab、关闭故障页、把键盘焦点交回地址栏并输入，记录每项结果。现有最小实验已发现可能的焦点阻塞，真实应用以你的实测结果为准。 |
| 网页和系统页 | 普通网页、历史和书签能正常打开，历史与书签项可跳转，切换 RN Tab 后原有网页和系统页行为正常。 |

## 实施批次

主线顺序为 **0 → 1 → 2 → 3 → 4 → 5 → 6 → 7**。批次 5 的 HWND 和焦点实验可从批次 0 并行跑。正式装载真实 Realm Front 依赖批次 1–4。

### 批次 0 · Windows FFI、版本和测试基线

已实测 .NET 8 调用从同一提交编译的 `actrium_core.dll` 和 `actr.dll`。Core 探针通过 URI、邀请码、Authority、Profile、Publisher 轮换及 Front 验包；libactr 探针通过第二层 Front 校验、签名回调、回环成员查询和异步节点错误返回。生成两套绑定分别需要回移 UniFFI C# 的数组和异步回调修复。公开 Echo 的 Profile 发现地址返回 HTTP 404，验包已改用仓库构建的 Echo Guest 和本地签名测试材料验证。

共享 `RuntimeApp` 已用 RN `0.79.6` 和 RNW `0.79.5` 编译 Windows Release JS bundle，源码映射只有一份 React。Fabric 和 QuickJS JSI 已在真实 WinForms 子窗口运行。在线 Echo Service 待验证。复现步骤见 [Windows ACTR baseline](../../../windows/tests/ffi/README.md)。

- [x] 在 `windows/` 建最小 .NET 8 验证入口，实际调用现有 `actrium_core.dll` 的 URI、Profile、Publisher 和归档验证函数，核对数据与错误返回。探明 `libactr` 的 Windows 构建和部署方式，再验证 `RealmKeySigner` 回调、`RealmMembership` 和异步节点调用。确认绑定生成、所有权和取消行为，记录现有导出无法消费时的具体缺口。
- [x] 用仓库 Windows Keel 示例核对构建条件，用 `RN 0.79.6 + RNW 0.79.5` 编译 Release Host bundle，核对 Metro 的 Windows 解析、React 单实例、Fabric 和所需原生模块。如果原生依赖卡住，记录兼容缺口后再选 Helper 版本。
- [x] 准备签名 Echo Front、回环 Profile、测试信任材料、篡改包、签名错误、Realm 不匹配和 Publisher 轮换样例。记录 WinForms/WebView2 基线，对照 macOS 的准入、归档和 Publisher 测试。 [Echo](../../../examples/actrium/echo/README.md) · [Realm 准入测试](../../../macos/ActriumTests/RealmAdmissionTests.swift) · [归档测试](../../../macos/ActriumTests/ActrPackagePipelineTests.swift)
- [x] 基于实机验收所选的真实 Front，记录其打开入口、组件、Host 链接模块和远端 Service 依赖。

**通过条件**为 Windows 上实际跨 FFI 读回正确结果与结构化错误，明确两套 DLL 如何放入本地运行包，并能复现 RNW 与签名 Echo 的测试材料。

### 批次 1 · 直接打开签名归档

已接入 WinForms 的「打开文件」入口。启用 Core C# 绑定的构建从用户数据根的 `trusted-keys.json` 读取可信公钥，验包后按 SHA-256 缓存归档，并从同一份已验证内容解包，生成包含 Guest 入口、签名键和脚本指纹的启动描述。命令行探针覆盖缓存复验和 Windows 路径约束。实验构建曾从该入口打开 DeepSeek Chat 的原始签名包。

- [x] 在 WinForms 加入受控的本地 `.actr` 打开入口和验包服务。沿用 macOS 已配置可信键及归档验证规则，通过已有 Rust 能力取得签名、manifest、入口、权限、资产和 Guest 内容。按摘要缓存，暂存解包并验证逐文件完整性，成功后才提交；路径处理按 Windows 文件系统约束落实。
- [x] 生成与显示方式无关的已验证启动描述，包含包引用、Guest 入口、资源和签名身份。先给无 UI 用例使用，再交 RNW。确保持有的是固定的已验证内容，替换原文件或重开缓存时仍按相应规则校验。

**通过条件**为真实签名 Front 在无 RNW 的情况下产出正确启动描述；错误签名、篡改资源及解包路径越界样例在主进程失败。普通网页导航仍通过现有验证。

### 批次 2 · actr 地址、Realm Profile 和邀请码

Windows 地址栏已接入 `actr://` 和 `ri_`，会先清掉输入框里的邀请码再开始发现。Authority 和 Profile 使用共享 Rust 校验与持久化 pins。已验证 HTTPS 跳转约束、Realm 不匹配、签名键撤销后的可信回退、退役与取消。启用 libactr 绑定后，设备密钥用 DPAPI 按安装和 Realm 保存，回环 Issuer 验证了成员查询、开放加入和邀请码兑换。公开 Realm 的端到端准入仍需可用的测试 Profile 和 Issuer。

提交地址后，Windows 在当前 Tab 的地址栏立即显示去掉邀请码的目标。首次打开 Realm 失败会保留该地址并显示错误页，刷新可重试。全新启动和新建标签页打开 `about:blank` Start Page，地址栏留空，旧会话里的 `actro://home` 仍可恢复。

- [x] 先做 `actr://`、地址栏 `ri_` 和链接内邀请码的入口分流。保存干净地址，邀请码仅用于准入操作。用已有 Rust 解析、HTTPS 有界获取、Authority pins 和 Profile 更新规则实现发现，保留 macOS 的取消、吊销、退役、回退和加载代次检查。
- [x] 实现 Windows 的每安装、每 Realm 设备身份存储，复用 `libactr` 的 Ed25519 机制及 `RealmMembership`。Windows 用受保护存储接替 Keychain，兑换前持久化身份，重启或结果不确定时沿用同一把钥匙。身份损坏走明确错误或恢复流程。
- [x] 按已验证 Profile 执行开放加入、已有成员检查或邀请码兑换。沿用显式邀请码、随链接携带的邀请码、跨 Tab 排队与去重的语义。处理缺码提示、已用、到期、撤销、Realm 不匹配和结果不确定。导航取消只阻止旧页面提交，保留 Issuer 已确认的入会结果。 [邀请码导航回归](../../../macos/ActriumTests/RealmNavigationTests.swift#L1393) · [设备身份测试](../../../packages/actr-swift/Tests/ActrTests/RealmIdentityStoreTests.swift)

**通过条件**为开放和邀请码 Realm 都能取得与 macOS 一致的准入结果；无权访问时不会进入 Publisher 和 Front 阶段；邀请码不出现在地址、历史、恢复记录或日志里。

### 批次 3 · Publisher 与 Realm Front 验证

已接入 Rust `GuestLocalStorage` 的 Publisher 信任和签名身份，缓存命中也会按当前 Realm Profile 与 Publisher 键验包。签名 Echo Guest 探针已验证下载摘要、两套 FFI 的 Front 校验、热缓存、密钥撤销和本地文件授权，也验证了已退休的键不能用于本地重建。真实 Service 会话以及激活标签页时保存的安装选择在后续阶段接入。

- [x] 准入后按 Profile 中的 Front 类型找到 Publisher，沿用信任连续性、密钥状态和 `GuestLocalStorage` 的 Publisher 身份历史。Publisher 更新和安装提交使用同一个 Windows 信任存储锁。提交前再次核对当前批准键。
- [x] 按 Profile 选中目标归档。缓存与下载走同一套校验，先核对摘要与 Publisher，再调用 `verifyRealmFrontPackage` 和 `verifyRealmFront`，使用批次 1 的归档缓存与启动描述。Profile 授权的本地 Front 沿 macOS 的实际分支，先处理文件授权、签名键及重建策略，再调用这两个校验入口并绑定选中的 Service。另有 `verifyLocalRealmFrontPackage` 用于同时提供 Front 和 Service 归档的用例。 [本地 Front 验证](../../../macos/Actrium/Views/MainContentView/BrowserViewModel.swift#L2274) · [双归档接口](../../../crates/actrium-core/src/ffi.rs#L1752) · [Publisher 并发验收](../../../macos/ActriumTests/PublisherTrustOrderingTests.swift) · [本地 Front 验收](../../../macos/ActriumTests/LocalRealmFrontEchoTests.swift)
- [x] 在激活前确认 Authority、当前 Profile、Publisher 键和 Tab 加载代次仍有效。普通窗口保存已安装的签名 Profile 供恢复使用，隐私窗口仍复验但不保存安装选择。失败时回收候选资源并保持原页面一致。Realm 授权的本地文件仍由用户在该 Tab 选择。

**通过条件**为真实 Echo Realm 能产出已验包的 Front，热缓存、摘要错误、错误 Publisher、密钥轮换与撤销、更新竞态均有测试。Renderer 获得的包引用对应本次验过的内容。

### 批次 4 · 真实 Service 通信

无 UI 探针已使用同一台 Windows 的 DPAPI Realm 身份验证用户提供的 DeepSeek Chat 0.0.18。实际跑通入会、Front 验包、Service 发现、`preparePeerRpc` 和 `callPeer`，用随机、未注册的流 ID 调用 `CancelStream`，Service 返回未取消任何流。实际会话也验证了回复流注册和释放。已接入按签名权限管理的可靠分片上传，离线探针验证了权限和限额。真实文件上传、回复分片收取和 Renderer 标签页接入仍待验收。

- [x] 先用无 UI 的 Windows 用例跑通 Service。签名清单声明 Service RPC 或事件时才创建绑定，复用 `actriumSessionMetadataForFront`、`newFromFrontWithMembershipAndEvents` 和现有成员身份。按已验证 Profile 配置 Issuer、Signaling 和 ICE，启动节点、发现指定 Service，并走 macOS 当前的 `preparePeerRpc → callPeer`。默认沿用当前关闭 Attach 的行为。
- [x] 将调用、事件、回复流和上传接口按已声明能力接入主进程。复用路由、限额、超时与目标 peer 检查，按 Tab 管理订阅和权限。关闭、替换或重建时清理旧节点、订阅和请求，保留对发现变化与重连的处理。 [Service 路由与生命周期](../../../macos/Actrium/Models/RealmServiceBinding.swift) · [Service 生命周期测试](../../../macos/ActriumTests/RealmServiceBindingLifecycleTests.swift)

**通过条件**为取得真实 Echo 响应，未声明路由被拦截，超时以及关闭后的回复都正确处理。声明事件或流的真实包按产品范围复验，纯渲染 Front 能独立加载。

### 批次 5 · RNW 子窗口与真实 Front

RNW 0.79.5 Fabric/Hermes 原生探针已嵌入 WinForms。两轮测试把 RNW UI 线程暂停 1.8 秒，地址栏收焦从 9 ms 延长到 1817–1823 ms，隐藏面板和解除子窗口挂接也都等到 RNW 恢复才返回。Windows 跨线程设置父子 HWND 时会自动关联两边的输入队列。子窗口方案未通过主窗口响应性验收。复现方法见 [RNW child-window responsiveness probe](../../../windows/tests/rnw/hwnd/README.md)。

WinForms 管理 Tab、验包结果、平台权限和 Service 会话。Helper 用 Tab ID 和加载代次定位 Guest，启动消息与 HWND 挂接消息分开。`IActrTabPresentation` 管理 HWND、大小、可见性和焦点。

DeepSeek Chat 0.0.18 的原始签名包曾在实验构建中打开聊天输入框，自动化验证了中文文本写入与读回。该包将语音识别和朗读设为签名必需能力，这两项暂缓后，正式构建会保留必需能力检查。当前验证使用不依赖这两项的签名包。

Windows Host 接入文件选择与保存、剪贴板、包内图片、外壳标签页标题和原生菜单，用户授权按当前 Tab 保存。Markdown 支持标题、列表、表格和代码，图表代码块显示源码。SVG 使用 RNW 的 Fabric 实现。实机已验证签名包图片与 SVG 渲染、原生菜单选择回写和文件授权提示。中文 IME 候选窗待手工验收。

2026-12-03 复验用户提供的 Realm 时，Authority 可访问，签名 Profile 地址返回 HTTP 404，在线入会和标签页 Service 验收待 Profile 恢复。这次本地归档验证沿用实际已缓存的原始签名包和发布方公钥。

- [x] 在 `windows/` 增加 RN Tab、Helper、Windows Host bundle 和承载组件。普通网页保持现有 WebView2 路径。Host 通过异步 IPC 把已验证启动描述提交给 Helper，按 Tab 和代次挂载视图与 Guest。能力调用回主进程，Realm 凭据与信任状态由主进程管理。Guest 声明存储时，先完成现有存储授权和启动准备再激活。
- [x] 在承载组件内处理 HWND 发布、所属 PID 校验、尺寸、可见性、焦点、关闭和句柄重建。把 WebView2 专用命令和 RN Tab 生命周期接到各自入口，历史和书签继续按系统页路径打开与恢复。
- [x] 接入本阶段 Windows 组件、签名包内图片和非语音 Host 原生模块。注册并启动 `RuntimeApp`，验证签名 manifest 与 Guest linkage 一致。将首屏、超时和失败原因反馈到 Tab。签名包声明为可选的朗读不可用时，页面仍可打开。 [RuntimeApp 注册](../../../packages/actrium/index-system.tsx#L340) · [macOS Guest 入口解析](../../../macos/ActriumViewService/ActriumServiceViewController.swift#L1930)
- [x] 准备可重复的实机操作步骤，包括打开本地签名归档和真实 Realm Front、查看 Helper PID，以及通过测试入口让 Helper 保持运行但暂停 UI 线程。让你能分别操作切 Tab、关故障页和地址栏收焦。

**交付状态**为真实签名 Front 可以通过 RNW 子 HWND 挂入 WinForms，网页、历史与书签按既有路径打开，实机验收步骤可复现。中文输入和 Helper UI 卡死期间的操作结果由你实测确认，保留实测发现的限制。

### 批次 6 · 多 Tab 分组、数据隔离和恢复

签名 Guest 探针已验证 X1、X2 共用同一 Helper，Y1 使用另一个 Helper。结束 X 组后，保留原 Tab ID 并增加代次，X1 在新 Helper 中再次渲染，Y1 仍在运行。WinForms 在 Helper 退出后尝试一次自动重建。Windows 会话恢复保留原有网页快照及版本，ACTR 的顺序和干净地址保存在本机补充记录里，恢复时重新验包或重新解析 Realm。已验证混合顺序和邀请码不落盘。原生 UI 线程假死限制仍由批次 5 的探针记录。

WinForms 重建父 HWND 后，探针已验证 Y1 在原 Helper 中重新挂接到新父窗口。已挂接的本地 ACTR Tab 发生 Helper 故障时，从原来验过的摘要缓存重建，并用原摘要约束此次重新验包。

普通窗口按同一安装下签名应用及其 Publisher 存储身份共享本地数据。切换 Realm 或 Realm 账号继续读取同一份本地数据。隐私窗口使用单独的临时存储目录。Service 会话、用户授权和附件缓存的范围是单个 Tab，关闭或重建后旧会话失效。

- [x] 复用 `Tab.bundleFingerprint` 的脚本内容哈希和同组分配规则。同组共用 Helper、每 Tab 独立 Guest 和视图，处理并发打开、单页退出、最后一页关闭与空闲回收。向实机验收提供 Tab 与 Helper PID 的对应关系。
- [x] 分别处理 Helper 退出、IPC 失联、窗口命令超时和 Guest 报错。重建时复用 Tab ID，增加代次，核对挂接和回调。会话和最近关闭记录兼容旧网页记录，恢复时重新验包和建立会话。
- [x] 对照 macOS Publisher 存储身份和 `GuestLocalStorage` 完成持久化。按签名应用身份保留版本更新的数据连续性，写清跨 Realm、跨账号和隐私窗口的共享边界。Service 会话、授权和未完成操作按 Tab 管理。 [macOS 进程池](../../../macos/Actrium/MultiProcess/RendererProcessPool.swift#L274) · [存储准备](../../../macos/Actrium/MultiProcess/RendererLocalStorage.swift) · [存储激活测试](../../../macos/ActriumTests/RealmStorageActivationTests.swift)

**验收要点**为 X1 和 X2 同 PID、Y1 独立 PID；同一个 Front 在不同 Realm 的请求分别到各自 Service。结束 X 组 Helper 后 Y1 继续使用，X 组可挂回原 Tab；重建后旧回调无效，数据按约定隔离或共享。

### 批次 7 · 本地打包脚本

`windows/packaging/package-rnw.ps1` 已产出本地便携目录，包含 WinForms、自包含 .NET、两套 ACTR DLL、RNW Helper 和离线 Host bundle。签名测试包已在便携版验证首屏、正常退出后的标签页恢复和本地数据读回。打包与手工验收见 [Windows RNW 构建说明](../../../windows/rnw/README.md)。

- [x] 在 `windows/packaging/` 提供一个 PowerShell 脚本，输出供本地验收的可运行目录。脚本把 WinForms 主程序、RNW Helper、离线 Host bundle 及所选运行方式需要的原生 DLL 和运行依赖放到约定位置，并输出产物和启动方式。
- [x] 检查产物齐全并可直接启动，打包说明给出脚本参数及运行前置条件。验收用真实 `.actr` 包及操作步骤随交付说明提供。

**交付状态**为一个可重复执行的 Windows 本地打包脚本及可启动的产物目录，供你进行实机验收。

**暂缓范围**为离屏渲染、在线 Realm 端到端验收、语音播放、语音转文本、ACTR 发现页和发布工程，包括安装器、CI 发布与分发。当前阶段验证 Windows 子窗口和本地签名 Guest。

## 待实机验收

- [ ] 在线 Echo、DeepSeek Chat 和跨 Realm 的 Service 路由、消息流与附件上传，等测试 Realm 恢复后验证。
- [ ] 验证中文 IME 候选窗、跨屏操作和允许文件授权后的选择及保存。本地自动化已验证中文文本读写、包内图片渲染、动态标题、原生菜单选项回传、可选能力降级、文件授权提示及重开后的持久化。
- [ ] Helper UI 线程持续挂起时从主窗口切 Tab、关闭故障页并取回焦点。跨进程 HWND 的输入队列限制仍见批次 5 探针。
