# GitHub 上传规范

- 日期：2026-12-05
- 适用仓库：`git@github.com:zhengquanstudio/BookShelf.git`（`E:\BookShelf`，origin）
- 一句话：**仓库里只放"能 build 出产品的东西"，其余全部留本机。**

---

## 1. 上传白名单

只有这五类进版本库，`git ls-files` 现在 438 个文件：

| 路径 | 内容 | 说明 |
|---|---|---|
| `Cargo.toml` `Cargo.lock` `.gitattributes` `.gitignore` `README.md` `LICENSE` `NOTICE` | 工程根配置 | 7 个 |
| `crates/bookshelf-core/**` | 核心库 17.2k 行 | 46 个文件 |
| `crates/bookshelf-cli/**` | 命令行 | — |
| `apps/desktop/**` | Tauri 应用：`src/main.rs`、`ui/index.html`、`ui/fonts/**`、`ui/vendor/pdfjs/**`、`icons/`、`tauri.conf.json`、`Cargo.toml`、`build.rs` | 294 个文件（字体子集与 pdfjs 标准字体是**运行时必需**，必须传） |
| `docs/**`（除字体源） | 方案、路线图、发版说明、截图 | 89 个文件 |
| `assets/*.svg` | 图标源文件 | 2 个 |

## 2. 不上传清单

| 路径 | 体积 | 为什么不上传 | 靠什么挡 |
|---|---|---|---|
| `legacy/python/**` | 0.4 MB | Python 1.1.7 遗留，只作对照基线；**产品不再包含 Python** | `.gitignore:/legacy/`，文件仍在磁盘 |
| `target/**` | 9.7 GB | 编译缓存 | `/target/`、`**/target/` |
| `archive/**` | 0.08 GB | Python 完整快照、`python-repo-git`（旧仓 .git）、workbuddy 记忆 | `/archive/` |
| `audit/**` | 3.05 GB | 发布物料、测试书库、验收截图、**明文 `.gh-token`** | `/audit/` |
| `releases/**` | 0.14 GB | 本地安装包留档（GitHub Release 已有） | `/releases/` |
| `references/**` | 0.66 GB | 9 个 AGPL/GPL 参考项目，**许可证不允许混入** | `/references/` |
| `docs/09-截图与素材/fonts-src/`、`docs/09-截图与素材/lxgw-wenkai-v1.521/` 等 | 0.15 GB | 字体源文件，产物已打包进 `apps/desktop/ui/fonts` | 显式路径规则 |
| `*.db` `*.db-wal` `*.db-shm` | — | 本地书库 | 后缀规则 |
| `*.log` `*.bak` `*.tmp` `*.zip` | — | 临时与打包产物 | 后缀规则 |

**`apps/desktop/ui/fonts/**` 例外说明**：那是按 unicode-range 切好的 woff2 子集（约 3 MB），前端 `@font-face` 直接引用，删了阅读器就没中文字体，必须上传。

## 3. 密钥：现在的位置与改法

已核验：仓库索引 `git grep 'ghp_|github_pat_'` **0 命中**，`git log --all -- '*token*'` **无记录**，即明文 PAT 从未进过版本库，无需清理历史。

但 `.gh-token` 现在躺在 `audit\_audit\.gh-token`（明文、已 gitignore），风险仍在：任何一次误操作 `git add -f`、任何一次把 `audit/` 打包发人，都会泄露。

建议改法（任选其一，推荐第一条）：

1. **改用环境变量**：GitHub 后台撤销旧 token → 新建 fine-grained PAT（只给 `BookShelf` 仓库的 `Contents: Read and write`）→ 写入用户环境变量 `GITHUB_TOKEN`（`setx GITHUB_TOKEN "..."`），然后删掉 `.gh-token` 文件。发版脚本从 `$env:GITHUB_TOKEN` 读。
2. **改用 `gh` CLI**：`gh auth login` 后直接 `gh release create/upload`，令牌存 Windows 凭据管理器，脚本里不出现明文。
3. 保底：至少把 `.gh-token` 移出项目目录（如 `%USERPROFILE%\.secrets\`）。

> 轮换必须做一次：这个 token 曾以明文存在于工作目录数月，且历史上传过 `_audit` 相关打包物。

## 4. 推送前自检（每次 push 前跑一遍）

```powershell
cd E:\BookShelf

# 1. 工作区干净？
git status --short

# 2. 无密钥、无大文件被跟踪
git grep -I -n -E 'ghp_[A-Za-z0-9]{20,}|github_pat_|BEGIN (RSA|OPENSSH) PRIVATE KEY'
git ls-files | ForEach-Object { if (Test-Path -LiteralPath $_) { [pscustomobject]@{ MB=[math]::Round((Get-Item -LiteralPath $_).Length/1MB,2); P=$_ } } } |
  Where-Object MB -gt 2 | Sort-Object MB -Descending        # 应为空

# 3. 该忽略的确实被忽略
git check-ignore -v legacy audit archive references target releases

# 4. 测试
cargo test -p bookshelf-core --lib        # 基线 181 passed, 1 ignored
```

四条都过再推。

## 5. 分支与发布模型

单分支 `main`，不分 develop/release 分支（单人开发，分支只会增加合并成本）。

```
main  ──●──●──●──●──●──►   每个 ● = 一个子项 = 一个版本（0.1.x）
                    │
                    └── tag 书格-BookShelf-v0.1.60
                        └── GitHub Release（附 setup.exe + portable.zip）
```

- **版本号**：`0.1.x` 连续递增，只在 `apps/desktop/tauri.conf.json` 的 `version` 与 `app_info.stage` 两处改。
- **标签**：`书格-BookShelf-v0.1.60`（沿用现有 15 个的命名，别改成 `v0.1.60`，历史不一致会造成 Releases 页混乱）。
- **Release**：`target_commitish: "main"`、`draft: false`、`prerelease: false`，正文用 `docs` 里的对应说明。
- **推送顺序**：先 `git push origin main`，再 `git push origin 书格-BookShelf-v0.1.60`，最后调 API 建 Release、传两个资产。

## 6. 万一传错了

| 情况 | 处置 |
|---|---|
| 还没 push | `git rm --cached <path>` + 补 `.gitignore` + `git commit --amend`，干净利落 |
| 已 push，只是普通文件 | 同上，再推一个删除提交；历史里仍有，但公开仓库可以接受 |
| 已 push，是**密钥** | ① 立刻在 GitHub 撤销该 token ② `git filter-repo --path <file> --invert-paths` 重写历史 + `push --force` ③ 通知协作者重新 clone（本项目单人，无影响）。**顺序不能反，先撤销再重写。** |
| 已 push，是超大二进制 | 同上，用 `filter-repo` 抹掉后 `git gc --prune=now`，否则每次 clone 都要拖下来 |

---

## 附：一句话总结给未来的自己

`git add -A` 之前先想一下"这个目录会不会长到 1 GB"；`.gitignore` 里写规则**不要带行尾注释**（Git 会把注释当模式的一部分，规则静默失效，我踩过一次，一次扫进 2.7 万个文件）。
