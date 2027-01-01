# 版本日志

每发一版写一篇，放在本目录，文件名 `v<版本号>.md`。目的只有一个：**半年后回来看，能知道这一版为什么改、改成什么样、怎么验证的**。

## 索引

| 版本 | 标题 | 主题 | 提交 | Release |
| --- | --- | --- | --- | --- |
| 0.1.68 | [首扫与路径](v0.1.68.md) | 阶段 0 七条地基：首扫入库、路径归一、批量多行、作者外键、元数据评分、写回可撤销、EPUB 内嵌样式 | `8d7d7ea` | 470531684 |
| 0.1.69 | [工程线](v0.1.69.md) | CI 三件套、clippy 清零、前端拆 module、CSS 出栈、去 4000 上限、安装包不再抢默认浏览器 | `43eeaa1` | 470553642 |
| 0.1.70 | [写回可靠性与阅读体验](v0.1.70.md) | 回滚失败可报、重复书判定、EPUB 写回流式化、兄弟目录误删、底栏 28px、开书分批渲染、目录多选 | `83a7e6f` | 470583882 |
| 0.1.71 | [Calibre 式三栏外壳](v0.1.71.md) | 三栏常驻详情、左栏分组折叠、8 个大图标按钮、路径行独立、desktop 纳入 clippy | `6bb2493` | 470614344 |
| 0.1.72 | [独立阅读窗口 + 阅读器补全](v0.1.72.md) | 一窗一书 / 触边浮层 / 书页效果 / 章节刻度 / 快速跳转；**第二轮**：跨窗口进度同步、顶栏预留带、窗口记忆、剩余时间、rAF 平滑滚动、临时锚点；**第三轮**：默认窗口化+单页+目录栏、封面信息条、ⓘ 元数据详情、移除返回按钮、书页间距、选区菜单扩展、顶栏下拉精修 | `7566500` | [471066385](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.72) |
| 0.1.73 | [数据可同步化](v0.1.73.md) | P1 前置：`rset` / 18 个偏好迁 SQLite `app_settings`（v8 迁移 + 启动时动态 hydrate + setItem 防抖镜像）；备份包新增 `settings.json` / `device_id` / `schema_version` / `exported_at`，恢复不回默认、老包兼容、本机 ID 不被覆盖；修掉 `allPrefs` 漏 import 与静态注入脚本不刷新两个断点 | `991e994` | [471145081](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.73) |
| 0.1.74 | [书库性能与目录](v0.1.74.md) | P1 ③：`library_roots` 表（v9 迁移）+ 左栏书库分组（命名 / 计数 / 增删 / 点击切库）；把 core 已有 `ThumbCache` 接进桌面端 `/thumb`，`thumbs/` + `thumbs-fit/` 磁盘缓存 + 首屏 60 张预热 + 5 处失效点 + 缓存对账；修掉「补封面塞内存导致缓存永不落盘」与「拔盘验收假阳性」 | `479185c` | [471196900](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.74) |
| 0.1.75 | [阅读器小修](v0.1.75.md) | P1 ①：脚注气泡（同章 / 跨章、点真实链接出对话框、Esc / 再点关闭）与章内小节目录（h2–h6 轻量预扫、每章折叠列表、点击跳转与高亮）；零 Rust IPC / 零 DB 迁移，全在前端 DOM 变换；修掉 shadow root 事件委托不触发、注释源属性漏写、外部点击误关、h1 重复与高亮覆盖五处断点 | `ee46368` | [471259105](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.75) |
| 0.1.76 | [界面与设置打磨](v0.1.76.md) | Windows 优化方案 v2 第 1 步：顶栏收成「添加书籍▾ / 书库▾」（网络四项灰显占位、备份维护收进书库菜单）、去品牌标识、设置入左栏、批量按钮移除改 Ctrl/Shift 选中即现；主题/封面三档/命名模板点击即生效、目录浏览、语言下拉、出版日期去 T、排序扩 10 项、列宽竖线；新增 `pick_files` / `import_pasted_text` 两个 Rust 命令，零 DB 迁移 | `89db4a6` | [471325544](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.76) |
| 0.1.77 | [左栏分类与列表交互](v0.1.77.md) | Windows 优化方案 v2 第 2 步：左栏四段折叠 + 6 个新分面（丛书 / 语言 / 格式 / 出版方 / 大小区间 / 页数区间）、列表扩 5 列、书籍与分面右键菜单（边界翻转）、分面重命名合并、批量编辑只改一列、新建书库文件夹、从行起拖；后端纯读取扩展 + 3 个 Rust 命令，零 DB 迁移 | `13df559` | [471384773](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.77) |
| 0.1.78 | [元数据优先与导入归档](v0.1.78.md) | P1 第 3 步：书内 OPF / CIP 版权页优先（在线候选不覆盖、`copyright-page`/85 只补空缺）、从书库移除、彻底删除本地文件（二次确认·不进撤销栈）、导入即归档向导（预览 / 校验 / 低置信拦截 / 可选删源）、外国作者 `[美]`、外部备份 zip 恢复；新增 9 个 Rust 命令 + `copyright.rs`，零 DB 迁移 | `d678a30` | [472209253](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.78) |
| 0.1.81 | [稳定性补强与阅读方向](v0.1.81.md) | 撤销与查重分档、统一事务导入、布局/统计/笔记/虚拟滚动、更新检查与选择性同步、阅读器切书结算；新增横排右起与竖排右起（`writing-mode: vertical-rl` + 横向滚动，分页回落连续滚动） | `2a91e27` | [475238101](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.81) |
| 0.1.87 | [管理器界面精简](v0.1.87.md) | 左栏从 20+ 项三段折叠砍成 6 项扁平（书架 / 收藏 / 在读 / 笔记 / 书签 / 统计），去视图小图标与横线；顶栏「整理▾」升级「⋯」收拢整理/数据/帮助三组，新增离线帮助页与 Ctrl+K；保留 3 个灰显网络导入预留项；补 6 处 DOM 移除后的空值保护、清 Rust 1.100 遗留 lint | `c266956` | [478277394](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.87) |
| 0.1.88 | [解析层与存储层抽象](v0.1.88.md) | `EbookParser` trait 统一元数据 / 正文 / 资源 API（EPUB / TXT trait 对象分派）；`StorageBackend` 只读存储抽象 + 本地文件系统实现，旧导入 / 打开行为不变 | `b7953fe` | [书格-BookShelf-v0.1.88](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.88) |
| 0.1.89 | [Markdown 一等支持](v0.1.89.md) | comrak 输出 GFM HTML、H1 切章 H2/H3 进目录、本地图片可读；复用 EPUB 阅读容器，`char_offset` 划线跨重开恢复 | `c22b6d1` | [书格-BookShelf-v0.1.89](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.89) |
| 0.1.90 | [DOCX 一等支持](v0.1.90.md) | 纯 Rust docboss 输出语义 HTML，H1 切章 H2/H3 保层级、列表 / 表格 / 脚注 / 图片可读；复用 HTML 阅读容器与 `char_offset` 划线 | `669917e` | [书格-BookShelf-v0.1.90](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.90) |
| 0.1.91 | [Markdown/DOCX 元数据兜底](v0.1.91.md) | Markdown 解析 YAML Front Matter 的 title / author，DOCX 读 `docProps/core.xml`，缺字段回退 H1 与文件名；DOCX 残缺表格补 `td` / `tr` | `cc6587c` | [书格-BookShelf-v0.1.91](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.91) |
| 0.1.92 | [元数据统一回退与自动发版](v0.1.92.md) | `parse_metadata` 统一 YAML → H1 → 文件名、作者缺补「未知作者」；DOCX 表格 html5ever 二次清洗 + 宽表横向滚动；推 `v*` tag 自动构建发布 NSIS | `6f4674f` | [v0.1.92](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.1.92) |
| 0.1.93 | [Markdown/DOCX 阅读修复](v0.1.93.md) | 修分页边界、宽表布局溢出、H1/H2/H3 目录加载与跳转三个阅读残留问题 | `190e8c9` | [v0.1.93](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.1.93) |
| 0.1.94 | [视觉精修与测试加固](v0.1.94.md) | 三份 CSS 视觉统一、选区菜单扩展、解析器小修、测试清理加固，为 0.2.0 大改准备干净基线 | `8291365` | [v0.1.94](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.1.94) |
| 0.2.0 | [主界面重构与产物命名](v0.2.0.md) | 主界面信息架构重构，新增 `ui/js/main-home.js` 独立主页模块；产物改下划线命名；新增 `PROJECT_CONSTRAINTS.md` 与 `prototype.html` | `2c2e0e8` | [v0.2.0](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.0) |
| 0.2.1 | [全部图书页与待读清单](v0.2.1.md) | 全部图书页重构落地，补分类视图与待读清单；产物改 `Windows-x64` 命名；Release 工作流不再自动上传安装包 | `59e157f` | [v0.2.1](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.1) |
| 0.2.2 | [笔记闭环与主修](v0.2.2.md) | 笔记 / 书签 / 统计计数口径统一，主界面残留格式与交互修复，笔记从只读推进到闭环 | `4e6ad95` | [v0.2.2](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.2) |
| 0.2.3 | [笔记编辑删除与作者统一](v0.2.3.md) | 笔记页支持编辑 / 删除，作者展示口径统一，版本信息补定位字段 | `4cfe5da` | [v0.2.3](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.3) |
| 0.2.4 | [PDF 修复与视图尺寸统一](v0.2.4.md) | PDF 改字节直读 + pdf.js 绝对 URL（修 `Unexpected token '<'`）；卡片 130–150 / 封面 grid 150 / 列表 12 列；默认分页 24 + 自适应 clamp 12–120；柔和选中态；README 按 GitHub 标准重写 | `06a929c` | [v0.2.4](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.4) |
| 0.2.5 | [PDF 并入外壳与首页卡片交互](v0.2.5.md) | PDF 去黑底并入阅读主题 / 顶栏 / 左右 30% 翻页 / 自动翻页 / 信息区；阅读尺收窄到正文列；首页 4 统计组件 + 横向书架 + 卡片 ⋯；FB2/HTML 一等支持，README 矩阵如实标注；第二轮修首页布局 / 右键统一 / 格式徽章 / PDF/EPUB 顶栏与边距 / 分页条固定底栏 / 搜索防抖 | `08c2c32` | [v0.2.5](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.5) |
| 0.2.6 | [封面后台队列 + 导入暂存区](v0.2.6.md) | 封面视口惰性加载 + 后端小批队列 + 失败限次重试 + 事件通知换图；导入暂存区（识别来源/置信度/行内编辑/逐行或批量处置，跳过保留原文件）；PDF 主题/翻页/顶栏、首页三行与分页、查重后台化与取消 | `94bacb5` | [v0.2.6](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.6) |
| 0.2.7 | [封面令牌、阅读器统一与划词闭环](v0.2.7.md) | 无封面统一占位与设计令牌；管理界面路由/三行/分页/列宽修复；EPUB/PDF 默认单页、顶栏触顶滑出、左上信息、底栏统一、PDF 点击/滚轮翻页、边距双页与翻页动画、主题全格式；划词单行主题、EPUB/PDF 书签、PDF 侧栏三页签、库/书内搜索闭环、笔记导出与高亮恢复、schema v12 | `74c3b7b` | [v0.2.7](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.7) |
| 0.2.8 | [BookShelf v0.2.8 更新说明](v0.2.8.md) | 默认真实翻书动效、顶栏与左侧栏分层、搜索与跳转统一、笔记操作区统一、边距与书库界面收尾 | `ac144e3` | [v0.2.8](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.8) |
| 0.2.9 | [BookShelf v0.2.9 更新说明](v0.2.9.md) | 版本单一来源、检查更新、耗时操作异步化、书库目录迁移、数据目录改文档目录、缓存维护、关于页独立 | `d9e34e2` | [v0.2.9](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.9) |
| 0.2.10 | [BookShelf v0.2.10 更新说明](v0.2.10.md) | 数据目录路径固化、open_readwrite 拒建空库、禁 F5/Ctrl+R、界面收尾（新增计数/分类新建/笔记溢出/渐变提亮/侧栏底色/TTS 占位）、分页边距重复扣除与末页翻不到修复、阅读区去纸张卡片、顶栏图标化三栏与窗口控制、自动翻页角标、双页调宽、导入暂存区即时响应 | `0199564` | [v0.2.10](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.10) |
| 0.2.11 | [BookShelf v0.2.11 更新说明](v0.2.11.md) | 阅读位置 CFI 定位（换字号 / 切单双页 / 关书重开回到同一句话，非法 CFI 降级）、书签带 CFI、schema v14 幂等补列、PDF 字节二进制 IPC（52MB 不再走 JSON 数组）、主窗口最小 960×600 与初始尺寸按显示器钳制；PDF 与电子书顶栏 / 侧栏统一（PDF 搜索 / 书签 / 笔记 / 跳转移到目录面板右侧）、模式按钮分组、侧栏顶部去重并改图钉、翻页效果默认「覆盖」（整页快照覆盖层对齐阅读视口，curl 标注实验性，掉帧自动降级）、漫画 / CBZ 按阅读区自适应、主页 Hero 居中；自动翻页按钮播放 / 暂停图标切换、连续模式自动翻页统一 rAF 连续滚动、滚轮 / 触摸 / 方向键停下自动翻页；产物改名 `BookShelf-Windows-v*-Setup.exe` / `-Portable.zip` | `28e6de7` `eaee56a` `c568324` `119aceb` `8b22531` | [v0.2.11](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.11) |
| 0.2.12 | [BookShelf v0.2.12 更新说明](v0.2.12.md) **已发布** | ① 书库级全文搜索：`book_text` 纯文本真源 + `book_fts` FTS5 trigram 派生索引（schema v15 幂等迁移，不引入分词依赖），≥3 字 MATCH / 2 字 LIKE 回退、特殊字符不报错、`<mark>` 高亮片段；搜索框「书名 / 全文」双模式 + 结果面板，点命中开书并书内定位；扫描 / 导入后台分批建索引，删书 / 查重合并 / 回收站彻底删除同步清理索引；索引状态按唯一 quick_hash 计数；备份完整性检查兼容 FTS5。② 朗读 TTS：系统语音（离线）/ Edge TTS（免费在线）/ 自定义 OpenAI 兼容接口三引擎，`tts_synthesize` 二进制返回 + sha256 缓存（200 条 / 200MB），逐句切分排队 + 预取、`.tts-sentence` 块级高亮跟随、自动翻页 / 滚动与自动翻页互斥、切书 / 关窗清理；阅读设置「朗读」tab（引擎 / 语音 / 语速 / 音高 / 自定义掩码配置 + 测试合成），PDF / 漫画禁用说明。③ 窗口拖动修复 + 翻译/词典：主/阅读窗口顶栏整栏可拖（mousedown 冒泡调 `start_dragging`，按钮不误触）；`translate_text`（免费 MyMemory / 自定义 OpenAI 兼容，sha256 缓存 200 条）+ schema v16 `dictionaries` 表 + TSV/StarDict 词典导入（`.dict.dz` flate2 解压）与精确/前缀查词、英文短词在线回退；划词统一查词/翻译面板 + 设置中心「翻译与词典」页。④ 全格式划词：选中单个字即可弹出划词条；MOBI/AZW3 不支持高亮但仍可复制、查词、翻译（隐藏高亮色点）；漫画划词明确提示不支持；去掉「翻译与词典」重复入口，自定义翻译引擎缺配置时页面直接提示 | `826ad80` `e0364b6` `f0c92b5` `5ade1a4` `c56e840` `cce0fd6` `cda6d39` `1675558` | [v0.2.12](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.12) |

## 写法

1. **开头一句说清这一版解决谁的什么问题**，不要罗列 commit。
2. **改了什么**：表格，三列足够 —— 编号 / 动了哪里 / 结果。带前后数字对比。
3. **怎么验的**：写可复现的命令或点击路径，不写「测试通过」四个字了事。
4. **踩到的坑**：写下来，下次少走一遍。
5. **没做的**：明确写清这一版故意没碰什么，避免下一版重复讨论。
6. 结尾给版本号 / tag / Release / 产物校验和，方便对照下载页。
