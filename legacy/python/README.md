# 书格 BookShelf

> **迁移说明（2026-12-05）**
> Rust 主线已接管开发，源码在 `_publish/BookShelf`（独立仓库，发版从这里出）。
> 本目录的 Python 版停在 **1.1.7**，已完成迁移的部分（UI / 阅读器 / 线程层 / 打包线 / Python CI）**已删除**，
> 删除前的完整快照归档在 `_archive/python-1.1.7-full`，对应 tag `python-legacy-1.1.7`。
> 现在只在 `app/{core,net,services,db}` + `tests/` 里保留“还没移植到 Rust 的规则与用例”，见 `app/README-保留须知.md`。

书格（BookShelf）是一款面向 Windows 的本地电子书书库管理与阅读工具。它把扫描、元数据整理、标签与系列管理、阅读统计和独立阅读窗口放在一起，书库数据与阅读进度全部保存在本机，不依赖账号或云服务。

当前版本：**1.1.7**  
系统要求：Windows 10 / 11（64 位）

## 界面预览

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/01-library.jpg" alt="书库列表"></td>
    <td width="50%"><img src="docs/screenshots/02-grid.jpg" alt="网格书架"></td>
  </tr>
  <tr>
    <td align="center">书库列表：列宽自适应、详情面板与批量操作</td>
    <td align="center">网格书架：封面卡片、分页加载与书库统计</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/03-reader.jpg" alt="阅读窗口"></td>
    <td width="50%"><img src="docs/screenshots/04-reader-settings.png" alt="阅读设置"></td>
  </tr>
  <tr>
    <td align="center">独立阅读窗口：无边框、工具栏自动隐藏</td>
    <td align="center">阅读设置：主题、字体、布局与滚动模式</td>
  </tr>
</table>

## 主要功能

### 书库管理

- 扫描本地目录，识别 EPUB、PDF、MOBI、AZW3 等常见电子书格式。
- 列表与网格两种浏览方式，支持按书名、作者、系列、标签、格式、阅读状态筛选。
- 书籍元数据编辑、批量识别、重复书检查、整理预览与撤销。
- 作者、系列、文件夹、标签、收藏夹多入口管理。
- 阅读统计与笔记、高亮汇总。
- 书库备份与恢复；数据库、设置、缓存和日志统一存放在 `%APPDATA%\BookShelf`。

### 阅读体验

- 双击书籍在独立阅读窗口中打开，关闭窗口自动保存进度。
- EPUB 使用 foliate-js 排版，PDF 使用 pdf.js。
- 目录跳转、全文搜索、书签、选中高亮与笔记。
- 翻页 / 滚动两种阅读模式；单页 / 双页布局。
- 主题、正文字体、字号、行距、页边距即时调整；内置霞鹜文楷、思源宋体、思源黑体等阅读向字体，也可选择系统中已安装字体。
- 阅读窗口采用无边框设计，顶部工具栏默认隐藏，鼠标移到窗口上边缘时显示书签、搜索、字体、笔记、详情和窗口控制。

## 下载与安装

前往 [GitHub Releases](https://github.com/zhengquanstudio/BookShelf/releases/latest) 下载最新安装包：

```text
BookShelf-Setup-Windows-1.1.7.exe
```

- 安装包为简体中文向导，可选择程序目录；普通用户安装不需要管理员权限。
- 安装器会创建开始菜单项，可选桌面图标与电子书右键菜单。
- 只把 BookShelf 加入“打开方式”候选，不抢占已有默认程序。
- 覆盖安装会沿用上次程序目录；卸载默认保留 `%APPDATA%\BookShelf`，重装后可继续使用原书库与阅读进度。

### 版本与文件命名约定

- GitHub Release 标题：`书格 BookShelf V1.1.7`。保留“书格”作为产品中文标识，`V` 只作为版本前缀，方便在 Release 列表中快速区分大版本。
- Git Tag：`v1.1.7`，遵循 Git 常见的全小写 `v` 约定。
- 安装包文件名：`BookShelf-Setup-Windows-1.1.7.exe`。文件名保持纯 ASCII，不写中文、不再重复 `V`；`Windows` 明确平台，版本号放最后，便于下载页排序和脚本匹配。
- 校验文件：Release 中附带 `checksums.txt`，内容为安装包的 SHA256。

## 1.1.7 更新内容

1.1.7 是一次以界面与交互为主的版本更新，重点包括：

- 书库列表在 1366 宽度下自动收起低优先列，书名列不再被挤压；1920 宽度恢复完整列。
- 网格视图改为每页 300 本，支持“加载更多”和滚动续载，避免大书库一次渲染卡顿。
- 底部“加载更多”和批量操作条改为真实布局，不再悬浮遮挡表格最后一行；日志区恢复可见。
- 书籍列表复选框支持单击勾选 / 取消；拖选按起点状态整批勾选或取消，第二次拖动可反向取消。
- 设置中的“正文字体”改为下拉选择，内置阅读字体优先，系统字体作为补充。
- 阅读器新增纵向滚动模式，滚轮直接滚动正文；翻页模式保持原样。
- 阅读窗口去掉系统白色标题栏，顶部工具栏默认隐藏、靠近上边缘自动出现。
- 阅读设置窗口收窄并关闭横向滚动条；顶部页签改为“图标 + 汉字”，窗口可拖动，关闭按钮固定可见。
- 笔记页新增可输入的多行编辑区，可保存到选中高亮，也可按当前位置新建独立笔记。
- 设置、系列、帮助页的横向溢出与空态布局收口。

## 本地运行

需要 Python 3.11：

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
.\.venv\Scripts\python.exe main.py
```

运行测试：

```powershell
.\.venv\Scripts\python.exe -m pytest -q
node tests\test_page_frame.js
```

测试应使用临时目录，不得指向真实书库、真实配置或真实备份。

## 构建安装包

安装 Inno Setup 后执行：

```powershell
powershell -ExecutionPolicy Bypass -File tools\build.ps1
```

脚本会生成版本信息、清理旧构建、生成 onedir、编译安装包、复制到 `release\` 并计算 SHA256。产物：

- `dist\BookShelf\BookShelf.exe`：免安装 onedir 主程序，整个 `BookShelf` 目录需一起分发。
- `release\BookShelf-Setup-Windows-1.1.7.exe`：Windows 安装包。
- `release\checksums.txt`：安装包 SHA256。

只构建 onedir 时可使用 `-SkipInstaller`；也可用 `-InnoCompiler` 指定 Inno Setup 编译器路径。版本号只在 `app\config.py` 的 `APP_VERSION` 修改，`tools\gen_version.py` 会同步生成 EXE 与安装器版本信息。

## 数据与隐私

- 书库索引、设置、阅读进度、笔记和日志均保存在本机 `%APPDATA%\BookShelf`。
- 书籍原文件保留在用户自己的目录中，书格不会上传书籍内容。
- 卸载程序默认只删除程序目录，不删除书库数据。
- 使用前建议通过应用内“备份与恢复”功能定期备份书库。

## 范围说明

当前版本聚焦本地书库与阅读，不包含自动更新、云书库/账号、OPDS、插件系统、TTS、划词翻译和格式转换。PDF 仅做阅读，不做 PDF 转 EPUB；不处理 DRM 破解。

## 许可证

本项目使用 GPL-3.0 许可证，详见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。EPUB 阅读内核 foliate-js 与 PDF 内核 pdf.js 遵循各自的开源许可证。
