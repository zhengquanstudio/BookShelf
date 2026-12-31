; ---------------------------------------------------------------------------
; 书格 BookShelf · NSIS 自定义钩子（安装/卸载）
;
; 为什么需要这个文件
;   Tauri 的 `bundle.fileAssociations` 会生成 `!insertmacro APP_ASSOCIATE`，
;   而 FileAssociation.nsh 的实现是——
;       WriteRegStr SHELL_CONTEXT "Software\Classes\.${EXT}" "" "${FILECLASS}"
;   也就是「直接把该扩展名的默认打开程序改成本程序」。只要列表里有 html/htm，
;   它就等于改写 HKLM\Software\Classes\.html 的默认值，抢走默认浏览器。
;   腾讯电脑管家 / 火绒 / Defender 都会拦这种情况并弹「可疑程序在修改默认浏览器设置」。
;   书格是阅读器，不该抢浏览器，也不该抢记事本、Office 和 PDF 阅读器。
;
; 这里的做法
;   1. tauri.conf.json 删掉整段 fileAssociations，不再走 APP_ASSOCIATE；
;   2. 只注册「打开方式」候选（OpenWithProgids / Applications\…\SupportedTypes），
;      完全不改写任何默认关联值；
;   3. 候选 = 推荐 + 可选（epub/kepub/mobi/azw3/azw/fb2 + pdf/docx/txt/html/htm/md/cbz/cbr/cb7/rtf/odt），
;      预留格式（chm/djvu/kfx/prc/opf 等）不注册；任何格式都不改默认；
;   4. 卸载时把自己写的键清干净。
;
; 保守起见这里不使用 ${MAINBINARYNAME}：installerHooks.nsh 在模板里先于
;   MAINBINARYNAME 的 !define 被 include，只能用固定名。实际二进制名来自
;   Cargo.toml 的 [[bin]] name = "bookshelf-desktop"，与 productName 无关。
; ---------------------------------------------------------------------------

!define BS_PROGID "BookShelf.Book"
!define BS_APP "bookshelf-desktop.exe"
!define BS_EXE "$INSTDIR\bookshelf-desktop.exe"
!define BS_CMD '$\"$INSTDIR\bookshelf-desktop.exe$\" $\"%1$\"'

; 单个扩展名：只往 OpenWithProgids 里加一项，不碰 (Default) 值
!macro BS_REG_EXT EXT
  WriteRegStr SHCTX "Software\Classes\.${EXT}\OpenWithProgids" "${BS_PROGID}" ""
!macroend

!macro BS_UNREG_EXT EXT
  DeleteRegValue SHCTX "Software\Classes\.${EXT}\OpenWithProgids" "${BS_PROGID}"
!macroend

; 单个扩展名：登记「本程序支持该类型」，供「打开方式 → 更多应用」列出
!macro BS_REG_SUPPORTED EXT
  WriteRegStr SHCTX "Software\Classes\Applications\${BS_APP}\SupportedTypes" ".${EXT}" ""
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; ---- ProgId（描述 + 图标 + 打开命令），不设成任何扩展名的默认值 ----
  WriteRegStr SHCTX "Software\Classes\${BS_PROGID}" "" "书格 BookShelf 电子书"
  WriteRegStr SHCTX "Software\Classes\${BS_PROGID}\DefaultIcon" "" "${BS_EXE},0"
  WriteRegStr SHCTX "Software\Classes\${BS_PROGID}\shell" "" "open"
  WriteRegStr SHCTX "Software\Classes\${BS_PROGID}\shell\open" "" "用书格打开"
  WriteRegStr SHCTX "Software\Classes\${BS_PROGID}\shell\open\command" "" "${BS_CMD}"

  ; ---- 应用登记（FriendlyAppName 让「打开方式」里显示中文名）----
  WriteRegStr SHCTX "Software\Classes\Applications\${BS_APP}\shell\open\command" "" "${BS_CMD}"
  WriteRegStr SHCTX "Software\Classes\Applications\${BS_APP}" "FriendlyAppName" "书格 BookShelf"

  ; ---- 电子书格式：只加候选，不改默认 ----
  !insertmacro BS_REG_EXT epub
  !insertmacro BS_REG_EXT kepub
  !insertmacro BS_REG_EXT mobi
  !insertmacro BS_REG_EXT azw3
  !insertmacro BS_REG_EXT azw
  !insertmacro BS_REG_EXT fb2
  !insertmacro BS_REG_EXT pdf
  !insertmacro BS_REG_EXT docx
  !insertmacro BS_REG_EXT txt
  !insertmacro BS_REG_EXT html
  !insertmacro BS_REG_EXT htm
  !insertmacro BS_REG_EXT md
  !insertmacro BS_REG_EXT cbz
  !insertmacro BS_REG_EXT cbr
  !insertmacro BS_REG_EXT cb7
  !insertmacro BS_REG_EXT rtf
  !insertmacro BS_REG_EXT odt
  !insertmacro BS_REG_SUPPORTED epub
  !insertmacro BS_REG_SUPPORTED kepub
  !insertmacro BS_REG_SUPPORTED mobi
  !insertmacro BS_REG_SUPPORTED azw3
  !insertmacro BS_REG_SUPPORTED azw
  !insertmacro BS_REG_SUPPORTED fb2
  !insertmacro BS_REG_SUPPORTED pdf
  !insertmacro BS_REG_SUPPORTED docx
  !insertmacro BS_REG_SUPPORTED txt
  !insertmacro BS_REG_SUPPORTED html
  !insertmacro BS_REG_SUPPORTED htm
  !insertmacro BS_REG_SUPPORTED md
  !insertmacro BS_REG_SUPPORTED cbz
  !insertmacro BS_REG_SUPPORTED cbr
  !insertmacro BS_REG_SUPPORTED cb7
  !insertmacro BS_REG_SUPPORTED rtf
  !insertmacro BS_REG_SUPPORTED odt
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  !insertmacro BS_UNREG_EXT epub
  !insertmacro BS_UNREG_EXT kepub
  !insertmacro BS_UNREG_EXT mobi
  !insertmacro BS_UNREG_EXT azw3
  !insertmacro BS_UNREG_EXT azw
  !insertmacro BS_UNREG_EXT fb2
  !insertmacro BS_UNREG_EXT pdf
  !insertmacro BS_UNREG_EXT docx
  !insertmacro BS_UNREG_EXT txt
  !insertmacro BS_UNREG_EXT html
  !insertmacro BS_UNREG_EXT htm
  !insertmacro BS_UNREG_EXT md
  !insertmacro BS_UNREG_EXT cbz
  !insertmacro BS_UNREG_EXT cbr
  !insertmacro BS_UNREG_EXT cb7
  !insertmacro BS_UNREG_EXT rtf
  !insertmacro BS_UNREG_EXT odt

  DeleteRegKey SHCTX "Software\Classes\${BS_PROGID}"
  DeleteRegKey SHCTX "Software\Classes\Applications\${BS_APP}"
!macroend
