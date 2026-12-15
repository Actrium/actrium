# Guest 文件预览方案（首版）

Guest 调用 `file.preview()`。Keel Host 复用 `host:file-import.openPreview`，根据文件类型和平台选择预览方式，负责展示、关闭和资源释放。首版只读，不新增 Guest 自定义预览组件。PDF 和视频均不依赖 WebView。

## 统一预览界面

四端共用 Keel Host 的 RN `AttachmentPreview`。顶部左侧显示文件名，右侧依次放置当前文件支持的操作和关闭按钮。文本提供原文复制，图片和 PDF 共用底部缩放条，PDF 增加页码和翻页控件。加载失败后仍可关闭预览。文件名来自当前 Host 文件选择结果。

macOS 的 Word、Excel 和 PowerPoint 也使用这个 RN 容器。RN 保留标题栏、“Open in…” 和“Close”，把正文区域的顶部位置交给主进程。主进程校验文件引用、预览能力声明和文件选择授权，在当前标签页的渲染表面内嵌 `QLPreviewView`，文件路径留在主进程。调整窗口时正文随标签页缩放，切换标签页时隐藏。关闭、释放文件或重新加载时移除原生视图。旧预览的关闭请求不会影响新预览。

iOS 的 Office 使用系统 Quick Look 控制器，Windows 和 Android 交给外部应用。

## PDF 预览

Guest 只调用 `host:file-import.openPreview`。Host 的 RN 容器按需请求页面，原生层校验文件引用和页码，返回受限的 JPEG 页图、尺寸和页数。Guest 不接收页图或原文。Apple 两端使用 PDFKit，Windows 使用 Windows.Data.Pdf，Android 在隔离服务中使用 PdfRenderer。

RN 只保留可见页和相邻页。关闭时清除当前预览，Android 同时释放隔离服务连接。每页最多 200 万像素和 2 MiB。页图支持连续滚动、翻页和缩放，不提供文字选择，放大后清晰度有限。遇到加密、损坏或不支持的文档时，可手动选择外部应用。

## 文本预览

- Host 使用 `host:file-import.openPreview` 读取当前引用的 UTF-8 文本。Guest 只收到操作结果，预览无需声明 `host:file-import.read`。
- TXT、Markdown 和 JSON 的内置预览上限为 64 KiB。超过上限时由用户选择是否交给外部应用，不截取前半段展示。
- Markdown 使用 Supramark 渲染，解析或渲染失败时显示原文。JSON 格式化保留重复键和数字原文，非法、嵌套过深或高亮片段过多时显示原文。
- “Copy” 复制原文。关闭预览不影响上传，移除附件会取消未完成的展示。

## 四端选型（四阶段完成后）

| 文件类型 | 常见扩展名 | macOS | iOS | Windows | Android |
| --- | --- | --- | --- | --- | --- |
| 图片 | 现有支持格式 | 保留现有内置预览 | 保留现有内置预览 | 保留现有内置预览 | 保留现有内置预览 |
| Word | .doc、.docx | Quick Look | Quick Look | 外部应用 | 外部应用 |
| Excel | .xls、.xlsx | Quick Look | Quick Look | 外部应用 | 外部应用 |
| PowerPoint | .ppt、.pptx | Quick Look | Quick Look | 外部应用 | 外部应用 |
| TXT | .txt | RN 文本组件 | RN 文本组件 | RN Windows 文本组件 | RN 文本组件 |
| Markdown | .md、.markdown | Supramark | Supramark | Supramark | Supramark |
| JSON | .json | RN 格式化与高亮 | RN 格式化与高亮 | RN Windows 格式化与高亮 | RN 格式化与高亮 |
| PDF | .pdf | PDFKit | PDFKit | Windows.Data.Pdf | PdfRenderer |
| 视频 | .mp4、.mov、.m4v、.webm 等 | AVPlayerView | AVPlayerViewController | WinForms ElementHost + WPF MediaElement | Media3 ExoPlayer + PlayerView |
| 白名单内的其他文件 | 包括音频、压缩包等 | 外部应用 | 外部应用 | 外部应用 | 外部应用 |
| 白名单以外的文件 | 如安装包、磁盘映像、脚本、HTML | 拒绝外部打开 | 拒绝外部打开 | 拒绝外部打开 | 拒绝外部打开 |

## 外部打开白名单

所有类型共用一个预览能力。原生 Host 在调用外部应用前按文件名最后一个扩展名检查，忽略大小写。白名单只限制外部打开，不改变选择、上传和内置图片预览。系统仍可能因文件属性或没有对应应用而拒绝打开。

| 类别 | 允许的扩展名 |
| --- | --- |
| 办公文档和电子书 | doc、docx、xls、xlsx、ppt、pptx、pdf、rtf、odt、ods、odp、pages、numbers、key、epub |
| 文本和数据 | txt、md、markdown、json、csv、tsv |
| 视频 | mp4、mov、m4v、webm、mkv、avi、mpeg、mpg、3gp |
| 音频 | mp3、m4a、aac、wav、flac、ogg、opus、aif、aiff |
| 压缩包 | zip、7z、rar、tar、gz、tgz、bz2、xz |

视频扩展名仅作示例。实际播放能力取决于设备支持的容器和编解码器。外部打开时，macOS 使用 `NSWorkspace.open`，iOS 使用 `UIDocumentInteractionController`，Windows 对 Office 使用 `Process.Start` 配合 `UseShellExecute`，其他类型走 `Launcher.LaunchFileAsync`。Android 通过 `ACTION_VIEW` 只读分享所选文档的内容 URI，私有缓存副本使用 `FileProvider`。Android 根据白名单映射外部应用接收的 MIME 类型。

## 权限和 Guest 接入

四阶段统一使用 `host:file-import.openPreview`。Guest 通过 `createFilePicker(pick, { read, release, openPreview })` 注入已声明的能力。预览只传当前文件引用，Host 校验归属和有效期。读取、缩略图和释放仍按各自能力授权。macOS 和 Windows 在打开文档前还会确认文件选择授权没有被撤销。

第一阶段在 DeepSeek Chat 中只接入输入框内用户自己选择的附件，沿用现有的 `openPreview({ fileId, reference: true })`。验收时点击待发送的图片和 Office 文档，检查预览、上传、重试、移除相互独立，已发送的消息不增加入口。后续三个阶段共用这个入口。

## 四个交付阶段

每部分覆盖四端。先写对应的分发和失败场景测试，再实现并用同一批样例在各端验收。

| 顺序 | 交付内容 | 验收重点 |
| --- | --- | --- |
| 1. 统一入口、图片、Office 和外部打开 | Host 校验文件引用并按类型分发。保留图片预览。Apple 两端接 Quick Look，Windows 和 Android 用外部应用打开 Office。其余允许的类型走外部打开，名单外类型拒绝打开。 | 同一 Guest 调用能在四端走到表中对应路径。图片体验不变。Quick Look 不支持时可转外部打开。没有关联应用时明确提示。失效引用无法打开。 |
| 2. TXT、Markdown 和 JSON | 共用文本读取和预览窗口。TXT 支持换行、滚动、选择和复制。Markdown 复用 Supramark。JSON 支持格式化和高亮。 | 中文和长文本可读。无效 JSON 或 Markdown 渲染失败时显示原文。超过预览大小限制时提供外部打开选项。 |
| 3. PDF | 原生层按需渲染，RN 统一管理滚动、缩放和页面缓存。 | 多页文件可连续滚动、翻页和缩放。反复打开、关闭后释放文件和缓存。渲染失败时提供外部打开选项。 |
| 4. 视频 | 接入四端播放器，提供播放、暂停、进度拖动和全屏。Windows 通过 ElementHost 承载 WPF 播放控件。 | 验证播放、拖动、退出全屏和关闭后停止播放。设备无法解码时可转外部打开。 |

先做外部打开，后续每部分都能复用同一条失败处理路径。PDF 和视频可以在第一部分完成后独立推进。
