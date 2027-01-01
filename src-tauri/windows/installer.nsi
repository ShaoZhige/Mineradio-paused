Target {{installer_target}}
Unicode {{unicode}}
ManifestDPIAware true
; Add in `dpiAwareness` `PerMonitorV2` to manifest for Windows 10 1607+ (note this should not affect lower versions since they should be able to ignore this and pick up `dpiAware` `true` set by `ManifestDPIAware true`)
; Currently undocumented on NSIS's website but is in the Docs folder of source tree, see
; https://github.com/kichik/nsis/blob/5fc0b87b819a9eec006df4967d08e522ddd651c9/Docs/src/attributes.but#L286-L300
; https://github.com/tauri-apps/tauri/pull/10106
ManifestDPIAwareness PerMonitorV2

!if "{{compression}}" == "none"
  SetCompress off
!else
  ; Set the compression algorithm. We default to LZMA.
  SetCompressor /SOLID "{{compression}}"
!endif

; Keep above !include to stay ahead of any plugin command
; see https://github.com/tauri-apps/tauri/pull/15422#discussion_r3289239624
{{#if signed_plugins_path}}
!addplugindir "{{signed_plugins_path}}"
{{else}}
{{#each additional_plugins_paths}}
!addplugindir "{{this}}"
{{/each}}
{{/if}}

; ── Mineradio 品牌配色 / 页面骨架（必须在 !include MUI2.nsh 之前） ──
;
; 这些是 MUI 的编译期常量：MUI2.nsh 在 include 的那一刻就把页面底色、正文色、
; 安装进度条颜色固化进各个页面模板，定义晚了会被静默忽略。配色与主界面一致
; （白底、近黑正文、主色蓝 3257F7），让安装器和应用看起来是同一个产品。
; These are compile-time MUI constants: MUI2.nsh bakes page colors into its page templates
; when it is included, so they have to be defined before `!include MUI2.nsh` below.
!ifndef MUI_BGCOLOR
  !define MUI_BGCOLOR "FFFFFF"
!endif
!ifndef MUI_TEXTCOLOR
  !define MUI_TEXTCOLOR "111217"
!endif
!ifndef MUI_DIRECTORYPAGE_BGCOLOR
  !define MUI_DIRECTORYPAGE_BGCOLOR "FFFFFF"
!endif
!ifndef MUI_DIRECTORYPAGE_TEXTCOLOR
  !define MUI_DIRECTORYPAGE_TEXTCOLOR "111217"
!endif
!ifndef MUI_INSTFILESPAGE_COLORS
  !define MUI_INSTFILESPAGE_COLORS "3257F7 FFFFFF"
!endif
!ifndef MUI_FINISHPAGE_LINK_COLOR
  !define MUI_FINISHPAGE_LINK_COLOR "3257F7"
!endif
; 自绘页面（欢迎页 / 安装目录页）在运行时用 SetCtlColors 上色，入口就是这个 GUIINIT 钩子；
; MUI 只在 include 时读取一次这个 define，所以它必须在这里出现。
; The custom pages are tinted at runtime by SetCtlColors through this GUIINIT hook; MUI reads
; the define only at include time, so it has to be present here.
!ifndef MUI_CUSTOMFUNCTION_GUIINIT
  !define MUI_CUSTOMFUNCTION_GUIINIT MineradioGuiInit
!endif

!include MUI2.nsh
!include FileFunc.nsh
!include x64.nsh
!include WordFunc.nsh
!include "FileAssociation.nsh"
!include "Win\COM.nsh"
!include "Win\Propkey.nsh"
!include "Win\RestartManager.nsh"
!include "StrFunc.nsh"
${StrCase}
${StrLoc}

; The tauri directory, i.e. the one holding `tauri.conf.json`. Defined here
; rather than with the other defines below because the installer hooks are
; included on the next line and a hook can only use what is already defined,
; and pointing at a file kept next to the config is what a hook needs it for:
;   !define MUI_UNICON "${TAURIDIR}\nsis\uninstall.ico"
{{#if tauri_dir}}
!define TAURIDIR "{{tauri_dir}}"
{{/if}}

{{#if installer_hooks}}
!include "{{installer_hooks}}"
{{/if}}

!define MANUFACTURER "{{manufacturer}}"
!define PRODUCTNAME "{{product_name}}"
!define VERSION "{{version}}"
!define VERSIONWITHBUILD "{{version_with_build}}"
!define HOMEPAGE "{{homepage}}"
!define INSTALLMODE "{{install_mode}}"
!define LICENSE "{{license}}"
!define INSTALLERICON "{{installer_icon}}"
!define SIDEBARIMAGE "{{sidebar_image}}"
!define HEADERIMAGE "{{header_image}}"
!define UNINSTALLERICON "{{uninstaller_icon}}"
!define UNINSTALLERHEADERIMAGE "{{uninstaller_header_image}}"
!define MAINBINARYNAME "{{main_binary_name}}"
!define MAINBINARYSRCPATH "{{main_binary_path}}"
!define BUNDLEID "{{bundle_id}}"
!define COPYRIGHT "{{copyright}}"
!define OUTFILE "{{out_file}}"
!define ARCH "{{arch}}"
!define ALLOWDOWNGRADES "{{allow_downgrades}}"
!define DISPLAYLANGUAGESELECTOR "{{display_language_selector}}"
!define INSTALLWEBVIEW2MODE "{{install_webview2_mode}}"
!define WEBVIEW2INSTALLERARGS "{{webview2_installer_args}}"
!define WEBVIEW2BOOTSTRAPPERPATH "{{webview2_bootstrapper_path}}"
!define WEBVIEW2INSTALLERPATH "{{webview2_installer_path}}"
!define MINIMUMWEBVIEW2VERSION "{{minimum_webview2_version}}"
!define WINDOWSUNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define UNINSTKEY "${WINDOWSUNINSTKEY}\${PRODUCTNAME}"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define UNINSTALLERSIGNCOMMAND "{{uninstaller_sign_cmd}}"
!define ESTIMATEDSIZE "{{estimated_size}}"
!define STARTMENUFOLDER "{{start_menu_folder}}"

; ── Mineradio 安装器自定义定义 ──
;
; 这一段的常量/变量在 build/installer.nsh（Electron 版）里都是 electron-builder 通过
; !define 注入的；Tauri 模板没有那些注入点，所以直接在这里写死。目录名、标记文件名、
; 旧版 GUID 一旦改动就不能再识别老安装，改之前先想清楚兼容性。
; These constants/variables were injected by electron-builder as !define in the old hook file.
; The Tauri template has no injection points, so they live here. The folder name, marker file
; name and legacy GUID are compatibility contracts: changing them breaks old installs.
!ifndef MINERADIO_INSTALL_DIR_NAME
  !define MINERADIO_INSTALL_DIR_NAME "Mineradio"
!endif
!ifndef MINERADIO_INSTALL_DIR_NAME_LOWER
  !define MINERADIO_INSTALL_DIR_NAME_LOWER "mineradio"
!endif
; 目录归属标记：卸载器只删带这个文件的目录，防止用户把安装目录指到 D:\ 根之类的地方后被误删。
; The directory ownership marker: the uninstaller only deletes a directory carrying this file.
!ifndef MINERADIO_INSTALL_MARKER
  !define MINERADIO_INSTALL_MARKER ".mineradio-install-root"
!endif
; 用户数据目录：固定放在安装目录下的 data 里（登录 cookie、配置、日志、WebView2 profile 全在这）。
; 升级安装不碰它；卸载时只有勾选「删除用户数据」才删。卸载保留数据后安装目录里只剩 data，
; 此时 .mineradio-install-root 已经不在了，所以 data 里另有一个归属标记，让重装还能认领目录。
; The user data root: `<install dir>\data`. Upgrades never touch it, uninstalls delete it only
; when the checkbox is checked. After a keep-data uninstall the install marker is gone, so `data`
; carries its own ownership marker and reinstall still recognises the directory.
!ifndef MINERADIO_DATA_DIR_NAME
  !define MINERADIO_DATA_DIR_NAME "data"
!endif
!ifndef MINERADIO_DATA_MARKER
  !define MINERADIO_DATA_MARKER ".mineradio-data-root"
!endif
; 界面语言标记，安装完成后写到 <安装目录>\data 与 %APPDATA%\Mineradio 两处：
; 前者是应用真正读取的 data 根，后者只是旧路径兼容（应用 data 根回退到 AppData 时也读得到）。
; The UI language marker is written to <install dir>\data (the app's data root) and to
; %APPDATA%\Mineradio as a compatibility copy for the fallback layout.
!ifndef MINERADIO_LANG_MARKER
  !define MINERADIO_LANG_MARKER ".installer-language"
!endif
!ifndef MINERADIO_LANG_DEFAULT
  !define MINERADIO_LANG_DEFAULT "zh_cn"
!endif
; 旧 Electron 安装器（electron-builder）的注册表根 = appId 的 UUIDv5。
; builder-util 的 ELECTRON_BUILDER_NS_UUID = 50e065bc-3134-11e6-9bab-38c9862bdaf3，
; UUIDv5("com.mineradio.desktop") → 9733721a-009e-52bc-b705-49059cd80258（用仓库里的
; builder-util-runtime 实测，package.json build.appId 自始至终没变过）。
; 老版本卸载器就登记在这个 GUID 下；新版要能识别、隔离、清理它，否则两个卸载器会互相踩。
; The legacy Electron uninstaller registers itself under this appId-derived GUID; the new
; installer must recognise and quarantine it, otherwise the two uninstallers fight.
!ifndef MINERADIO_LEGACY_APP_GUID
  !define MINERADIO_LEGACY_APP_GUID "9733721a-009e-52bc-b705-49059cd80258"
!endif
!ifndef MINERADIO_LEGACY_UNINSTALL_KEY
  !define MINERADIO_LEGACY_UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${MINERADIO_LEGACY_APP_GUID}"
!endif
!ifndef MINERADIO_LEGACY_UNINSTALLER_FILE
  !define MINERADIO_LEGACY_UNINSTALLER_FILE "Uninstall Mineradio.exe"
!endif
; 欢迎页纵向空间只有 140 个对话框单位，所有控件的底边都得留在里面，
; 超出的不是报错而是静默不显示。实测 nsDialogs 原点比客户区低约 8 个单位。
; The welcome page is only 140 dialog units tall; anything below is silently not shown.
!define MINERADIO_BRAND_Y 14
!define MINERADIO_TITLE_Y 28
!define MINERADIO_RULE_Y 58
!define MINERADIO_BODY_Y 66
!define MINERADIO_LANG_CAPTION_Y 88
!define MINERADIO_LANG_ROW_Y 100
; 七项语言各占一行，展开高度按行高给足（系统会吸附到整数项高度）。
; Enough height for the seven rows; Windows snaps it to a whole number of items.
!ifndef MINERADIO_LANG_DROP_HEIGHT
  !define MINERADIO_LANG_DROP_HEIGHT 108
!endif
!ifndef MINERADIO_INSTALL_BODY
  !define MINERADIO_INSTALL_BODY "为这台电脑安装 ${PRODUCTNAME}。默认位置：$INSTDIR。"
!endif
!ifndef MINERADIO_DRIVE_FIXED
  !define MINERADIO_DRIVE_FIXED 3
!endif

; ── 变量 ──
; 全部是安装器侧变量（卸载器不读，不需要 un. 前缀的副本）。
Var MineradioWelcomePage
Var MineradioHeroFont
Var MineradioTitleFont
Var MineradioBodyFont
Var MineradioSmallFont
Var MineradioDirectoryPage
Var MineradioDirectoryInput
Var MineradioDesktopShortcutCheck
; 选中的语言码（zh_cn/zh_tw/zh_hk/en_us/es_es/ja_jp/ru_ru），空串表示这次安装不写语言标记。
; Selected language code; an empty value means this install writes no language marker.
Var MineradioLanguage
; 语言是否由命令行显式指定（/LANG= 或 /APP_LANG=）：只有显式指定时静默安装才写标记。
; Whether the language came from the command line; only then does a silent install write it.
Var MineradioLanguageExplicit
Var MineradioLangCombo
; "1" = 这次安装要建桌面快捷方式，由安装目录页的勾选框决定（静默安装默认建）。
; "1" means the desktop shortcut should be created; the directory page's checkbox owns it.
Var MineradioCreateDesktopShortcut
; 跨 Call 保留的临时值：NSIS 的 $0-$5 是所有函数共用的“全局寄存器”，被调函数会覆盖它们；
; 凡是 Call 之后还要用的路径/标志必须放进 Var，不能留在 $1..$5（P5-2 验收抓到的真 bug）。
; Values that must survive a Call: $0-$5 are shared globals clobbered by every callee.
Var MRAdoptDir      ; 「可沿用」判定里跨 Call 保留的候选目录
Var MRCompareNorm   ; 与注册表路径比较的规范化输入目录
Var MRRegisteredDir ; 注册表里登记的候选目录
Var MRAssoc         ; GetInstallDirProblem：是否等于注册表登记的安装位置
Var MREvad          ; GetInstallDirProblem：是否为本应用已有安装目录
Var MRLegacyDir     ; 旧卸载器隔离里跨 Call 保留的旧安装位置
Var MRLegacyFlag    ; 旧卸载器隔离：本组（HKCU/HKLM）是否发现需要摘除的键

# additional plugins
;
; Keep above the includes below, they use plugin commands
!addplugindir "${ADDITIONALPLUGINSPATH}"

; Command line flags, set to 1 when the flag was passed to the installer
Var PassiveMode    ; /P
Var UpdateMode     ; /UPDATE
Var NoShortcutMode ; /NS

; Start menu folder picked in the start menu page,
; also used by the uninstaller to find the shortcut to delete
Var AppStartMenuFolder

; Uninstall registry key of a previous WiX installation,
; empty when we are not migrating away from WiX
Var WixUninstallKey

; Install directory of a previous installation, read from the registry
Var PreviousInstallDir

; Main binary name of a previous installation, read from the registry.
; We used to use the product name as main binary name,
; so this is not necessarily `${MAINBINARYNAME}.exe`
Var OldMainBinaryName

; Install directory passed with `/D=`, empty if there is none.
; Kept because `MULTIUSER_INIT` overwrites $INSTDIR when install mode is `both`
Var CmdLineInstallDir

; Version of a previous installation, empty if there is none
Var ExistingVersion

; How ${VERSION} compares to the version of a previous installation,
; 0 if equal, 1 if we are upgrading and -1 if we are downgrading
Var VersionCompareResult

; Macros and variables only, with no instructions and no dependency on installer
; state, so that they stay safe to include from anywhere in a template
!include "console.nsh"
!include "context.nsh"
!include "dpi.nsh"
!include "process.nsh"
!include "shell.nsh"

; Functions built on top of the macros above
!include "shortcuts.nsh"

Name "${PRODUCTNAME}"
BrandingText "${COPYRIGHT}"
OutFile "${OUTFILE}"

; We don't actually use this value as default install path,
; it's just for nsis to append the product name folder in the directory selector
; https://nsis.sourceforge.io/Reference/InstallDir
!define PLACEHOLDER_INSTALL_DIR "placeholder\${PRODUCTNAME}"
InstallDir "${PLACEHOLDER_INSTALL_DIR}"

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

; Uninstaller signing command
!if "${UNINSTALLERSIGNCOMMAND}" != ""
  !uninstfinalize '${UNINSTALLERSIGNCOMMAND}'
!endif

; Handle install mode, `perUser`, `perMachine` or `both`
!if "${INSTALLMODE}" == "perMachine"
  RequestExecutionLevel admin
!endif

!if "${INSTALLMODE}" == "currentUser"
  RequestExecutionLevel user
!endif

!if "${INSTALLMODE}" == "both"
  !define MULTIUSER_MUI
  !define MULTIUSER_INSTALLMODE_INSTDIR "${PRODUCTNAME}"
  !define MULTIUSER_INSTALLMODE_COMMANDLINE
  !if "${ARCH}" == "x64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !else if "${ARCH}" == "arm64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !endif
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${UNINSTKEY}"
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "CurrentUser"
  !define MULTIUSER_INSTALLMODEPAGE_SHOWUSERNAME
  !define MULTIUSER_INSTALLMODE_FUNCTION SetMultiUserInstallLocation
  !define MULTIUSER_EXECUTIONLEVEL Highest
  !include MultiUser.nsh
!endif

; Installer icon, unless an installer hook already defined one
!if "${INSTALLERICON}" != ""
  !ifndef MUI_ICON
    !define MUI_ICON "${INSTALLERICON}"
  !endif
!endif

; Installer sidebar image
!if "${SIDEBARIMAGE}" != ""
  !define MUI_WELCOMEFINISHPAGE_BITMAP "${SIDEBARIMAGE}"
!endif

; Enable header images for installer and uninstaller pages when either image is configured.
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
!else if "${UNINSTALLERHEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
!endif

; Installer header image
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE_BITMAP "${HEADERIMAGE}"
!endif

; Uninstaller header image
!if "${UNINSTALLERHEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE_UNBITMAP "${UNINSTALLERHEADERIMAGE}"
!endif

; Uninstaller icon, unless an installer hook already defined one
!if "${UNINSTALLERICON}" != ""
  !ifndef MUI_UNICON
    !define MUI_UNICON "${UNINSTALLERICON}"
  !endif
!endif

; Define registry key to store installer language
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"

; Installer pages, must be ordered as they appear
; 1. 欢迎页（Mineradio 自绘：7 语言下拉 + 安装位置说明）
; Mineradio draws its own welcome page so the language picker and the "where does this
; go" answer are visible before anything is written to disk.
Page custom MineradioWelcomeShow MineradioWelcomeLeave

; 2. License Page (if defined)
!if "${LICENSE}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MUI_PAGE_LICENSE "${LICENSE}"
!endif

; 3. Install mode (if it is set to `both`)
!if "${INSTALLMODE}" == "both"
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MULTIUSER_PAGE_INSTALLMODE
!endif

; 4. Custom page to ask user if he wants to reinstall/uninstall
;    only if a previous installation was detected
!include "pages\reinstall.nsh"
Page custom PageReinstall PageLeaveReinstall

; 5. 目录页（Mineradio 自绘：固定盘优先 + 非法路径校验 + 桌面快捷方式勾选）
; Replaces the MUI directory page entirely: the default must land on a fixed drive,
; illegal paths are rejected before install starts, and the desktop shortcut is a choice here.
Page custom MineradioDirectoryShow MineradioDirectoryLeave

; 6. Start menu shortcut page
!if "${STARTMENUFOLDER}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !define MUI_STARTMENUPAGE_DEFAULTFOLDER "${STARTMENUFOLDER}"
!else
  !define MUI_PAGE_CUSTOMFUNCTION_PRE Skip
!endif
!insertmacro MUI_PAGE_STARTMENU Application $AppStartMenuFolder

; 7. Installation page
!insertmacro MUI_PAGE_INSTFILES

; 8. Finish page
;
; Don't auto jump to finish page after installation page,
; because the installation page has useful info that can be used debug any issues with the installer.
!define MUI_FINISHPAGE_NOAUTOCLOSE
; 桌面快捷方式在目录页勾选，finish 页不再用 SHOWREADME 按钮重复建一遍。
; The desktop shortcut is chosen on the directory page, so the finish page no longer
; offers a second button that creates it.
; Show run app after installation.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
!define MUI_PAGE_CUSTOMFUNCTION_SHOW MineradioTintCommonControls
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
; Allow hooks to `!undef` or redefine the finish page defines above
!ifmacrodef NSIS_HOOK_PREFINISHPAGE
  !insertmacro NSIS_HOOK_PREFINISHPAGE
!endif
!insertmacro MUI_PAGE_FINISH

Function RunMainBinary
  nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
FunctionEnd

; ═══════════════════════════════════════════════════════════════════════════
; Mineradio 自定义安装器逻辑
;
; build/installer.nsh（Electron 版）是运行在 electron-builder 钩子里的脚本，Tauri 的
; installerHooks 只有 PREINSTALL/POSTINSTALL/PREUNINSTALL 三个宏，做不出自定义页面，
; 所以整套 UI 与逻辑直接搬进模板。函数体尽量逐行保留原实现，只替换变量名：
;   ${PRODUCT_FILENAME} → ${MAINBINARYNAME}
;   ${APP_GUID} → ${MINERADIO_LEGACY_APP_GUID}
;   ${UNINSTALL_APP_KEY} → ${MINERADIO_LEGACY_UNINSTALL_KEY}
;   ${isUpdated} → $UpdateMode == 1
; 注释解释「为什么」而不是「做什么」，与仓库其它安装器代码保持一致。
; ═══════════════════════════════════════════════════════════════════════════

Function MineradioGuiInit
  ; 去掉系统标题栏的亮色边框（DWM 20/19 号属性），和主界面一样走自绘风格。
  ; Drop the light title-bar frame (DWM attributes 20/19) to match the app's custom chrome.
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 20, *i 1, i 4) i .r0'
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 19, *i 1, i 4) i .r0'
  Call MineradioTintCommonControls
FunctionEnd

Function MineradioTintCommonControls
  ; MUI 默认是 Windows 灰底，这里把向导父窗口、按钮和标准控件统一点成白底。
  ; 只改颜色不改控件，所以任何页面（含 MUI 自带页）都能安全调用。
  ; MUI defaults to the Windows grey dialog; tint the wizard and its stock controls white.
  ; Colors only, no control creation, so it is safe to call from any page.
  SetCtlColors $HWNDPARENT "111217" "FFFFFF"

  GetDlgItem $0 $HWNDPARENT 1
  ${If} $0 <> 0
    SetCtlColors $0 "111217" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 2
  ${If} $0 <> 0
    SetCtlColors $0 "111217" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 3
  ${If} $0 <> 0
    SetCtlColors $0 "111217" "FFFFFF"
  ${EndIf}

  GetDlgItem $0 $HWNDPARENT 1028
  ${If} $0 <> 0
    SetCtlColors $0 "4B5263" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1256
  ${If} $0 <> 0
    SetCtlColors $0 "4B5263" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1034
  ${If} $0 <> 0
    SetCtlColors $0 "" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1035
  ${If} $0 <> 0
    SetCtlColors $0 "" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1037
  ${If} $0 <> 0
    SetCtlColors $0 "111217" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1038
  ${If} $0 <> 0
    SetCtlColors $0 "4B5263" "FFFFFF"
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1039
  ${If} $0 <> 0
    SetCtlColors $0 "" "FFFFFF"
  ${EndIf}

  ; 页面内嵌对话框及其子控件（目录页文本框、进度条、完成页文字）。
  ; The embedded page dialog and its children (directory input, progress bar, finish text).
  FindWindow $0 "#32770" "" $HWNDPARENT
  ${If} $0 <> 0
    SetCtlColors $0 "111217" "FFFFFF"

    GetDlgItem $1 $0 1000
    ${If} $1 <> 0
      SetCtlColors $1 "111217" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1001
    ${If} $1 <> 0
      SetCtlColors $1 "111217" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1004
    ${If} $1 <> 0
      SetCtlColors $1 "3257F7" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1006
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1016
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1019
    ${If} $1 <> 0
      SetCtlColors $1 "111217" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1020
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1023
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1024
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1027
    ${If} $1 <> 0
      SetCtlColors $1 "111217" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1201
    ${If} $1 <> 0
      SetCtlColors $1 "111217" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1202
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1203
    ${If} $1 <> 0
      SetCtlColors $1 "111217" "FFFFFF"
    ${EndIf}
    GetDlgItem $1 $0 1204
    ${If} $1 <> 0
      SetCtlColors $1 "4B5263" "FFFFFF"
    ${EndIf}
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; 语言：7 种语言码 ↔ NSIS LCID
;
; 应用侧语言码（userdata\settings 与 .installer-language 都用这套）共 7 种，比 NSIS/MUI
; 提供的翻译多一个 zh_hk：香港繁体没有独立的 MUI 语言文件，界面复用 1028 的繁体中文，
; 但落盘的语言码必须保持 zh_hk，否则应用会把香港用户当成台湾用户。
; The app has seven language codes but MUI has no separate Hong Kong translation: zh_hk
; reuses the 1028 traditional Chinese UI while keeping its own code on disk.
; ---------------------------------------------------------------------------
Function MineradioLcidToLanguageCode
  Exch $0
  ${If} $0 == "2052"
    StrCpy $0 "zh_cn"
  ${ElseIf} $0 == "1028"
    StrCpy $0 "zh_tw"
  ${ElseIf} $0 == "3076"
    StrCpy $0 "zh_hk"
  ${ElseIf} $0 == "1033"
    StrCpy $0 "en_us"
  ${ElseIf} $0 == "3082"
    StrCpy $0 "es_es"
  ${ElseIf} $0 == "1041"
    StrCpy $0 "ja_jp"
  ${ElseIf} $0 == "1049"
    StrCpy $0 "ru_ru"
  ${Else}
    StrCpy $0 ""
  ${EndIf}
  Exch $0
FunctionEnd

Function MineradioLanguageCodeToLcid
  Exch $0
  ${If} $0 == "zh_tw"
    StrCpy $0 "1028"
  ${ElseIf} $0 == "zh_hk"
    StrCpy $0 "3076"
  ${ElseIf} $0 == "en_us"
    StrCpy $0 "1033"
  ${ElseIf} $0 == "es_es"
    StrCpy $0 "3082"
  ${ElseIf} $0 == "ja_jp"
    StrCpy $0 "1041"
  ${ElseIf} $0 == "ru_ru"
    StrCpy $0 "1049"
  ${Else}
    StrCpy $0 "2052"
  ${EndIf}
  Exch $0
FunctionEnd

Function MineradioResolveLanguage
  ; 优先级：注册表里上次的选择 → /LANG=<LCID> → /APP_LANG=<语言码>（后两者都算用户显式选择）。
  ; 静默安装没有界面，默认不写语言标记；只有命令行显式指定时才写（更新时也才有意义）。
  ; Priority: remembered choice, then /LANG=<LCID>, then /APP_LANG=<code>. A silent install
  ; writes no marker unless the language was passed explicitly.
  StrCpy $MineradioLanguage ""
  StrCpy $MineradioLanguageExplicit "0"

  ; 上次安装记住的语言码（新版写的，能区分 zh_tw / zh_hk）
  ReadRegStr $0 HKCU "${MANUPRODUCTKEY}" "MineradioLanguage"
  ${If} $0 == "zh_cn"
  ${OrIf} $0 == "zh_tw"
  ${OrIf} $0 == "zh_hk"
  ${OrIf} $0 == "en_us"
  ${OrIf} $0 == "es_es"
  ${OrIf} $0 == "ja_jp"
  ${OrIf} $0 == "ru_ru"
    StrCpy $MineradioLanguage "$0"
  ${EndIf}

  ; 老版本 Tauri 安装器（MUI 语言选择器）只记了 LCID 数字
  ${If} $MineradioLanguage == ""
    ReadRegStr $0 HKCU "${MANUPRODUCTKEY}" "Installer Language"
    Push "$0"
    Call MineradioLcidToLanguageCode
    Pop $0
    ${If} $0 != ""
      StrCpy $MineradioLanguage "$0"
    ${EndIf}
  ${EndIf}

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/LANG=" $R1
  ${IfNot} ${Errors}
    Push "$R1"
    Call MineradioLcidToLanguageCode
    Pop $R1
    ${If} $R1 != ""
      StrCpy $MineradioLanguage "$R1"
      StrCpy $MineradioLanguageExplicit "1"
    ${EndIf}
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/APP_LANG=" $R1
  ${IfNot} ${Errors}
    ${If} $R1 == "zh_cn"
    ${OrIf} $R1 == "zh_tw"
    ${OrIf} $R1 == "zh_hk"
    ${OrIf} $R1 == "en_us"
    ${OrIf} $R1 == "es_es"
    ${OrIf} $R1 == "ja_jp"
    ${OrIf} $R1 == "ru_ru"
      StrCpy $MineradioLanguage "$R1"
      StrCpy $MineradioLanguageExplicit "1"
    ${EndIf}
  ${EndIf}

  ${If} $MineradioLanguage == ""
    StrCpy $MineradioLanguage "${MINERADIO_LANG_DEFAULT}"
  ${EndIf}

  ; 静默安装（/S）没有语言选择页：除非显式传了语言，否则不写标记、也不改注册表里记住的选择。
  ; A silent install has no language page: without an explicit choice it writes nothing, so a
  ; silent update cannot overwrite what the user picked earlier.
  ${If} ${Silent}
  ${AndIf} $MineradioLanguageExplicit != "1"
    StrCpy $MineradioLanguage ""
  ${EndIf}
FunctionEnd

Function MineradioApplyUiLanguage
  ; $LANGUAGE 是 NSIS 的界面语言 LCID；zh_hk 没有独立翻译，落到 1028 的繁体中文。
  ; $LANGUAGE is NSIS' UI language LCID; zh_hk falls back to the 1028 traditional Chinese UI.
  ${If} $MineradioLanguage == "zh_tw"
    StrCpy $LANGUAGE 1028
  ${ElseIf} $MineradioLanguage == "zh_hk"
    StrCpy $LANGUAGE 1028
  ${ElseIf} $MineradioLanguage == "en_us"
    StrCpy $LANGUAGE 1033
  ${ElseIf} $MineradioLanguage == "es_es"
    StrCpy $LANGUAGE 3082
  ${ElseIf} $MineradioLanguage == "ja_jp"
    StrCpy $LANGUAGE 1041
  ${ElseIf} $MineradioLanguage == "ru_ru"
    StrCpy $LANGUAGE 1049
  ${Else}
    StrCpy $LANGUAGE 2052
  ${EndIf}
FunctionEnd

Function MineradioResolveDesktopShortcut
  ; 默认建桌面快捷方式；/CREATEDESKTOPSHORTCUT=0 可以在无人值守部署里关掉，勾选框仍可改回来。
  ; Defaults to creating the shortcut; /CREATEDESKTOPSHORTCUT=0 turns it off for unattended
  ; deployments, and the checkbox still shows the choice.
  StrCpy $MineradioCreateDesktopShortcut "1"

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/CREATEDESKTOPSHORTCUT=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 == "0"
    StrCpy $MineradioCreateDesktopShortcut "0"
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; 安装目录：固定盘优先 / 已有安装沿用 / 非法路径拒绝
;
; 规则来自 Electron 版 MineradioUsePreferredInstallDir 等函数：
;   1. /D= 显式指定优先；
;   2. 上次安装的目录能沿用就沿用（不把用户的安装搬到别的盘）；
;   3. 否则用第一个 D-Z 本地固定盘（本机数据盘一般比系统盘大）；
;   4. 只有 C 盘时落回系统盘 \Mineradio。
; 这里不问 IfFileExists "X:\*.*" 判断分区：空分区会被误判成不存在，而映射网络盘/光驱
; 只要根目录有东西就被当成可安装盘。改为问内核真实驱动器类型，只认 DRIVE_FIXED。
; ---------------------------------------------------------------------------
; >>> MINERADIO-DIRCORE-BEGIN —— 无 D 盘等价验证探针从这里抽原文，勿改标记
!ifndef MINERADIO_TEST_NO_FIXED_DRIVES
Function MineradioFirstFixedDriveLetter
  ; 返回：栈上压入第一个可用的本地固定盘符（D..Z），没有则压入空串。
  ; 只用 $R 寄存器保存循环状态：被调用的 MineradioDriveLetterIsFixed 会占用 $0/$1。
  ; Returns the first fixed local drive letter D-Z, or "" when only the system drive exists.
  StrCpy $R0 "DEFGHIJKLMNOPQRSTUVWXYZ"

  driveLoop:
    StrCmp $R0 "" driveLoopEnd
    StrCpy $R1 "$R0" 1 0
    StrCpy $R0 "$R0" 64 1
    Push $R1
    Call MineradioDriveLetterIsFixed
    Pop $R3
    ${If} $R3 == "1"
      Push "$R1"
      Return
    ${EndIf}
    Goto driveLoop

  driveLoopEnd:
    Push ""
FunctionEnd
!else
; 测试探针专用：模拟「这台电脑只有 C 盘」，正式构建永远不会定义这个开关。
; Probe-only: simulates a C-only machine; production builds never define this switch.
Function MineradioFirstFixedDriveLetter
  Push ""
FunctionEnd
!endif

Function MineradioDriveLetterIsFixed
  ; 入参：栈上压入单个大写盘符（如 "D"）；返回：栈上压入 "1"/"0"。
  Exch $0
  System::Call 'kernel32::GetDriveTypeW(w "$0:\") i .r1'
  ${If} $1 == ${MINERADIO_DRIVE_FIXED}
    StrCpy $1 "1"
  ${Else}
    StrCpy $1 "0"
  ${EndIf}
  StrCpy $0 "$1"
  Exch $0
FunctionEnd

Function MineradioUseFirstAvailableInstallDir
  Call MineradioFirstFixedDriveLetter
  Pop $0
  ${If} $0 == ""
    ; 系统盘可能不是 C:（极少见但合法）：取 $WINDIR 的前两个字符（如 "C:"）当盘符。
    ; 不能用 $SYSTEMDRIVE——NSIS 没有这个内建变量，会被当成未知变量名。
    ; The system drive need not be C:. Use the first two chars of $WINDIR; NSIS has no
    ; $SYSTEMDRIVE built-in variable.
    StrCpy $1 "$WINDIR" 2
    StrCpy $INSTDIR "$1\${MINERADIO_INSTALL_DIR_NAME}"
  ${Else}
    StrCpy $INSTDIR "$0:\${MINERADIO_INSTALL_DIR_NAME}"
  ${EndIf}
FunctionEnd

Function MineradioHasPreferredInstallDrive
  ; 返回 "1" 表示存在可用的非 C 本地固定盘，"0" 表示只有系统盘（此时 C 盘安装放行）。
  Call MineradioFirstFixedDriveLetter
  Pop $0
  ${If} $0 == ""
    Push "0"
  ${Else}
    Push "1"
  ${EndIf}
FunctionEnd

Function MineradioTrimInstallDir
  ; 去掉结尾多余的 \，但保留 "C:\" 这种盘根的最后一个反斜杠。
  ; Strip trailing backslashes but keep the one in a drive root like "C:\".
  Exch $0

  trim:
    StrLen $1 "$0"
    ${If} $1 > 3
      StrCpy $2 "$0" 1 -1
      ${If} $2 == "\"
        StrCpy $0 "$0" -1
        Goto trim
      ${EndIf}
    ${EndIf}

  Exch $0
FunctionEnd

Function MineradioNormalizeInstallDir
  ; 把用户随手输入的路径补成合法安装目录：
  ;   "E:" → "E:\Mineradio"；"E:\" → "E:\Mineradio"；"E:\Games" → "E:\Games\Mineradio"。
  ; 「只选盘符也会自动补文件夹」是目录页对用户的承诺，也保证卸载器只删专属目录。
  Exch $0
  Push "$0"
  Call MineradioTrimInstallDir
  Pop $0
  StrLen $4 "${MINERADIO_INSTALL_DIR_NAME}"
  StrLen $1 "$0"
  ${If} $1 == 2
    StrCpy $2 "$0" 1 1
    ${If} $2 == ":"
      StrCpy $0 "$0\${MINERADIO_INSTALL_DIR_NAME}"
    ${EndIf}
  ${ElseIf} $1 == 3
    StrCpy $2 "$0" 1 1
    StrCpy $3 "$0" 1 2
    ${If} $2 == ":"
    ${AndIf} $3 == "\"
      StrCpy $0 "$0${MINERADIO_INSTALL_DIR_NAME}"
    ${EndIf}
  ${EndIf}

  StrLen $1 "$0"
  IntOp $5 $4 + 1
  StrCpy $2 "$0" $5 -$5
  ${If} $1 < $5
  ${OrIf} $2 != "\${MINERADIO_INSTALL_DIR_NAME}"
  ${AndIf} $2 != "\${MINERADIO_INSTALL_DIR_NAME_LOWER}"
    StrCpy $0 "$0\${MINERADIO_INSTALL_DIR_NAME}"
  ${EndIf}
  Exch $0
FunctionEnd

Function MineradioUsePreferredInstallDir
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/D=" $R1
  ${IfNot} ${Errors}
  ${AndIf} $R1 != ""
    StrCpy $INSTDIR "$R1"
  ${Else}
    Call MineradioUseRegisteredInstallDir
    Pop $R2
    ${If} $R2 != "1"
      Call MineradioUseFirstAvailableInstallDir
    ${EndIf}
  ${EndIf}
  Push "$INSTDIR"
  Call MineradioNormalizeInstallDir
  Pop $INSTDIR
FunctionEnd

Function MineradioInstallDirLooksOwned
  ; 两个 marker 任一存在就算我们的目录：安装器写的 .mineradio-install-root，
  ; 或「卸载时保留了 data」留下的 $INSTDIR\data\.mineradio-data-root。
  ; Either marker counts: the installer's .mineradio-install-root, or the data-root marker that
  ; survives an uninstall that kept user data.
  Exch $0
  StrCpy $1 "0"

  IfFileExists "$0\${MINERADIO_INSTALL_MARKER}" 0 +3
    StrCpy $1 "1"
    Goto done
  IfFileExists "$0\${MINERADIO_DATA_DIR_NAME}\${MINERADIO_DATA_MARKER}" 0 +2
    StrCpy $1 "1"

  done:
  StrCpy $0 "$1"
  Exch $0
FunctionEnd

Function MineradioExistingInstallPathCanBeAdopted
  ; 一个目录能被「沿用」的条件：路径规范、目录存在，并且看得出是本应用的安装目录
  ; （带归属标记，或主程序 / 旧 Electron 的 resources 至少存在一个）。
  ; 光看目录非空就沿用会把用户的私人目录当成安装目录，卸载时非常危险。
  ; A path is adoptable only when it is normalised, exists, and looks like our install
  ; (ownership marker, main exe, or the old Electron resources payload).
  Exch $0

  ${If} $0 == ""
    StrCpy $1 "0"
    Goto done
  ${EndIf}

  Push "$0"
  Call MineradioTrimInstallDir
  Pop $MRAdoptDir
  ${If} $MRAdoptDir == ""
    StrCpy $1 "0"
    Goto done
  ${EndIf}

  Push "$MRAdoptDir"
  Call MineradioNormalizeInstallDir
  Pop $3
  StrCpy $1 "0"
  ${If} $MRAdoptDir != $3
    Goto done
  ${EndIf}

  IfFileExists "$MRAdoptDir\*.*" 0 done
  IfFileExists "$MRAdoptDir\${MINERADIO_INSTALL_MARKER}" adopt 0
  IfFileExists "$MRAdoptDir\${MINERADIO_DATA_DIR_NAME}\${MINERADIO_DATA_MARKER}" adopt 0
  IfFileExists "$MRAdoptDir\${MAINBINARYNAME}.exe" adopt 0
  IfFileExists "$MRAdoptDir\Mineradio.exe" adopt 0
  IfFileExists "$MRAdoptDir\resources\app.asar" adopt 0
  Goto done

  adopt:
    StrCpy $1 "1"

  done:
    StrCpy $0 "$1"
    Exch $0
FunctionEnd

Function MineradioUseRegisteredInstallDir
  ; 依次看：Tauri 版上次安装位置 → 旧 Electron 版的四组注册表位置。
  ; 目录先存进 Var 再 Push：ExistingInstallPathCanBeAdopted / Normalize 都会覆盖 $0。
  ; Keep the candidate in a Var; both callees clobber the shared registers.
  ; Tauri 版写在 MANUPRODUCTKEY（当前用户即 HKCU\Software\Mineradio）。

  ReadRegStr $MRRegisteredDir SHCTX "${MANUPRODUCTKEY}" ""
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $1
  ${If} $1 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $INSTDIR
    Push "1"
    Return
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKCU "Software\${MINERADIO_LEGACY_APP_GUID}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $1
  ${If} $1 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $INSTDIR
    Push "1"
    Return
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKCU "${MINERADIO_LEGACY_UNINSTALL_KEY}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $1
  ${If} $1 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $INSTDIR
    Push "1"
    Return
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKLM "Software\${MINERADIO_LEGACY_APP_GUID}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $1
  ${If} $1 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $INSTDIR
    Push "1"
    Return
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKLM "${MINERADIO_LEGACY_UNINSTALL_KEY}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $1
  ${If} $1 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $INSTDIR
    Push "1"
    Return
  ${EndIf}

  Push "0"
FunctionEnd

Function MineradioRegisteredInstallDirCanBeAdopted
  ; 判断某个目录是否正是注册表里登记过的安装位置（用于放行 C 盘与「目录非空」两条规则）。
  ; Returns "1" when the directory equals a location registered by this app.
  Exch $0

  ${If} $0 == ""
    StrCpy $1 "0"
    Goto done
  ${EndIf}

  Push "$0"
  Call MineradioNormalizeInstallDir
  Pop $MRCompareNorm
  StrCpy $1 "0"

  ReadRegStr $MRRegisteredDir SHCTX "${MANUPRODUCTKEY}" ""
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $4
  ${If} $4 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $5
    ${If} $5 == $MRCompareNorm
      StrCpy $1 "1"
      Goto done
    ${EndIf}
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKCU "Software\${MINERADIO_LEGACY_APP_GUID}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $4
  ${If} $4 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $5
    ${If} $5 == $MRCompareNorm
      StrCpy $1 "1"
      Goto done
    ${EndIf}
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKCU "${MINERADIO_LEGACY_UNINSTALL_KEY}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $4
  ${If} $4 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $5
    ${If} $5 == $MRCompareNorm
      StrCpy $1 "1"
      Goto done
    ${EndIf}
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKLM "Software\${MINERADIO_LEGACY_APP_GUID}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $4
  ${If} $4 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $5
    ${If} $5 == $MRCompareNorm
      StrCpy $1 "1"
      Goto done
    ${EndIf}
  ${EndIf}

  ReadRegStr $MRRegisteredDir HKLM "${MINERADIO_LEGACY_UNINSTALL_KEY}" InstallLocation
  Push "$MRRegisteredDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $4
  ${If} $4 == "1"
    Push "$MRRegisteredDir"
    Call MineradioNormalizeInstallDir
    Pop $5
    ${If} $5 == $MRCompareNorm
      StrCpy $1 "1"
      Goto done
    ${EndIf}
  ${EndIf}

  done:
    StrCpy $0 "$1"
    Exch $0
FunctionEnd

Function MineradioInstallDirIsEmpty
  Exch $0
  FindFirst $1 $2 "$0\*.*"
  StrCpy $3 "1"

  loop:
    StrCmp $2 "" done
    StrCmp $2 "." next
    StrCmp $2 ".." next
    StrCpy $3 "0"
    Goto done

  next:
    FindNext $1 $2
    Goto loop

  done:
    FindClose $1
    StrCpy $0 "$3"
    Exch $0
FunctionEnd

!ifndef MINERADIO_TEST_NO_FIXED_DRIVES
; 探针只需要目录核心的几个函数；旧卸载器隔离与页面函数不带进探针，避免引入对话框依赖。
; The probe only needs the directory core; legacy/quarantine and page functions stay out.
Function MineradioOldInstallPathNeedsQuarantine
  ; 旧 Electron 卸载器会按「同目录 + 固定文件名」删文件；目录一旦被用户改指到别处，
  ; 这条规则就可能误删。这里判定旧安装位置是否已经不是本应用能认领的目录。
  ; The legacy uninstaller deletes by "same directory + fixed name"; a re-pointed
  ; location can therefore delete unrelated files, so such old installs need quarantine.
  Exch $0

  ${If} $0 == ""
    StrCpy $1 "0"
    Goto done
  ${EndIf}

  Push "$0"
  Call MineradioTrimInstallDir
  Pop $MRAdoptDir
  Push "$MRAdoptDir"
  Call MineradioNormalizeInstallDir
  Pop $3

  ${If} $MRAdoptDir != $3
    StrCpy $1 "1"
    Goto done
  ${EndIf}

  StrCpy $1 "0"
  IfFileExists "$MRAdoptDir\${MINERADIO_INSTALL_MARKER}" done 0
  Push "$MRAdoptDir"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $4
  ${If} $4 == "1"
    Goto done
  ${EndIf}

  StrCpy $1 "1"

  done:
    StrCpy $0 "$1"
    Exch $0
FunctionEnd

Function MineradioDeleteLegacyUninstallerFileIfMissingMarker
  Pop $0
  ${If} $0 != ""
    Push "$0"
    Call MineradioTrimInstallDir
    Pop $1
    ${If} $1 != ""
      IfFileExists "$1\${MINERADIO_INSTALL_MARKER}" done 0
      DetailPrint "Remove legacy Mineradio uninstaller file: $1"
      Delete "$1\${MINERADIO_LEGACY_UNINSTALLER_FILE}"
    ${EndIf}
  ${EndIf}

  done:
FunctionEnd

Function MineradioDisableUnsafeOldUninstallers
  ; 旧 Electron 卸载器认的是「同目录 + 固定文件名」，如果它的 InstallLocation 已经指向
  ; 一个不属于本应用的目录（用户改过路径、目录被删后重建），直接运行旧卸载器会误删。
  ; 策略：能沿用的旧安装保留；不能沿用的删掉旧卸载器文件并摘除两组注册表键，
  ; 之后由新安装器接管卸载，ARP 里不会同时出现两个 Mineradio。
  ; The old Electron uninstaller trusts "same directory + fixed file name"; when its recorded
  ; location no longer belongs to the app, running it would delete unrelated files. Keep
  ; adoptable old installs, quarantine the rest by removing the stale uninstaller and keys.
  StrCpy $MRLegacyFlag "0"

  ReadRegStr $MRLegacyDir HKCU "Software\${MINERADIO_LEGACY_APP_GUID}" InstallLocation
  Push "$MRLegacyDir"
  Call MineradioDeleteLegacyUninstallerFileIfMissingMarker
  Push "$MRLegacyDir"
  Call MineradioOldInstallPathNeedsQuarantine
  Pop $1
  ${If} $1 == "1"
    DetailPrint "Skip unsafe legacy Mineradio uninstaller: $MRLegacyDir"
    StrCpy $MRLegacyFlag "1"
  ${EndIf}

  ReadRegStr $MRLegacyDir HKCU "${MINERADIO_LEGACY_UNINSTALL_KEY}" InstallLocation
  Push "$MRLegacyDir"
  Call MineradioDeleteLegacyUninstallerFileIfMissingMarker
  Push "$MRLegacyDir"
  Call MineradioOldInstallPathNeedsQuarantine
  Pop $1
  ${If} $1 == "1"
    DetailPrint "Skip unsafe legacy Mineradio uninstaller: $MRLegacyDir"
    StrCpy $MRLegacyFlag "1"
  ${EndIf}

  ${If} $MRLegacyFlag == "1"
    DeleteRegKey HKCU "${MINERADIO_LEGACY_UNINSTALL_KEY}"
    DeleteRegKey HKCU "Software\${MINERADIO_LEGACY_APP_GUID}"
  ${EndIf}

  StrCpy $MRLegacyFlag "0"

  ReadRegStr $MRLegacyDir HKLM "Software\${MINERADIO_LEGACY_APP_GUID}" InstallLocation
  Push "$MRLegacyDir"
  Call MineradioDeleteLegacyUninstallerFileIfMissingMarker
  Push "$MRLegacyDir"
  Call MineradioOldInstallPathNeedsQuarantine
  Pop $1
  ${If} $1 == "1"
    DetailPrint "Skip unsafe legacy Mineradio uninstaller: $MRLegacyDir"
    StrCpy $MRLegacyFlag "1"
  ${EndIf}

  ReadRegStr $MRLegacyDir HKLM "${MINERADIO_LEGACY_UNINSTALL_KEY}" InstallLocation
  Push "$MRLegacyDir"
  Call MineradioDeleteLegacyUninstallerFileIfMissingMarker
  Push "$MRLegacyDir"
  Call MineradioOldInstallPathNeedsQuarantine
  Pop $1
  ${If} $1 == "1"
    DetailPrint "Skip unsafe legacy Mineradio uninstaller: $MRLegacyDir"
    StrCpy $MRLegacyFlag "1"
  ${EndIf}

  ${If} $MRLegacyFlag == "1"
    DeleteRegKey HKLM "${MINERADIO_LEGACY_UNINSTALL_KEY}"
    DeleteRegKey HKLM "Software\${MINERADIO_LEGACY_APP_GUID}"
  ${EndIf}
FunctionEnd

Function MineradioGetInstallDirProblem
  ; 返回代码（栈顶字符串）："0" 可用；"1" 有非 C 固定盘却选 C 盘；
  ; "2" 末尾不是独立的 Mineradio 文件夹；"3" 已有文件的非专属目录。
  ; Return codes: 0 usable, 1 system-drive rejection, 2 not a Mineradio folder, 3 foreign dir.

  Push "$INSTDIR"
  Call MineradioRegisteredInstallDirCanBeAdopted
  Pop $MRAssoc

  Push "$INSTDIR"
  Call MineradioExistingInstallPathCanBeAdopted
  Pop $MREvad

  StrCpy $0 "$INSTDIR" 1 0
  StrCpy $1 "$INSTDIR" 1 1
  ${If} $1 == ":"
    ${If} $0 == "C"
    ${OrIf} $0 == "c"
      Call MineradioHasPreferredInstallDrive
      Pop $2
      ${If} $2 == "1"
      ${AndIf} $MRAssoc != "1"
      ${AndIf} $MREvad != "1"
        Push "1"
        Return
      ${EndIf}
    ${EndIf}
  ${EndIf}

  StrLen $0 "$INSTDIR"
  StrLen $2 "${MINERADIO_INSTALL_DIR_NAME}"
  IntOp $2 $2 + 1
  StrCpy $1 "$INSTDIR" $2 -$2
  ${If} $0 < $2
  ${OrIf} $1 != "\${MINERADIO_INSTALL_DIR_NAME}"
  ${AndIf} $1 != "\${MINERADIO_INSTALL_DIR_NAME_LOWER}"
    Push "2"
    Return
  ${EndIf}

  IfFileExists "$INSTDIR\*.*" 0 valid

  Push "$INSTDIR"
  Call MineradioInstallDirLooksOwned
  Pop $0
  ${If} $0 == "1"
    Goto valid
  ${EndIf}

  ${If} $MRAssoc == "1"
    Goto valid
  ${EndIf}

  ${If} $MREvad == "1"
    Goto valid
  ${EndIf}

  Push "$INSTDIR"
  Call MineradioInstallDirIsEmpty
  Pop $0
  ${If} $0 == "1"
    Goto valid
  ${EndIf}

  Push "3"
  Return

  valid:
    Push "0"
FunctionEnd
!endif
; >>> MINERADIO-DIRCORE-END

Function MineradioValidateInstallDir
  ; 交互安装：错误必须让用户看见并停下来，不能悄悄换目录。
  ; Interactive install: errors must be visible and must stop the wizard.
  Push "$INSTDIR"
  Call MineradioNormalizeInstallDir
  Pop $INSTDIR

  Call MineradioGetInstallDirProblem
  Pop $0

  ${If} $0 == "1"
    MessageBox MB_ICONSTOP|MB_OK "检测到这台电脑还有 D-Z 盘，Mineradio 不安装到 C 盘。请改选 D 盘或其它非 C 盘的 Mineradio 文件夹。$\r$\n$\r$\n如果电脑只有 C 盘，安装器会自动放行系统盘\Mineradio。"
    Abort
  ${ElseIf} $0 == "2"
    MessageBox MB_ICONSTOP|MB_OK "安装目录必须是独立的 Mineradio 文件夹。请选择一个上级目录，安装器会自动创建 Mineradio 子文件夹。"
    Abort
  ${ElseIf} $0 == "3"
    MessageBox MB_ICONSTOP|MB_OK "为避免卸载时误删其它文件，Mineradio 不能安装到已有文件的非专属目录。请新建或选择一个空的 Mineradio 文件夹。$\r$\n$\r$\n当前路径：$INSTDIR"
    Abort
  ${EndIf}
FunctionEnd

Function MineradioValidateInstallDirSilent
  ; 静默安装没有页面可以弹错误框：用退出码 2 明确拒绝，而不是 MessageBox 把自动化挂住。
  ; 显式 /D= 给了非法目录就拒绝；没给 /D= 时目录来自默认规则，不会触发这些分支。
  ; A silent install cannot show a dialog: refuse with exit code 2 instead of hanging automation.
  Push "$INSTDIR"
  Call MineradioNormalizeInstallDir
  Pop $INSTDIR

  Call MineradioGetInstallDirProblem
  Pop $0
  ${If} $0 != "0"
    DetailPrint "Mineradio: refusing install dir $INSTDIR (problem code $0)"
    SetErrorLevel 2
    Quit
  ${EndIf}
FunctionEnd

!ifndef BUILD_UNINSTALLER
; 安装时把旧版 Electron 残留的清单一并删掉：这些文件与本安装器的产物同名或同位置，
; 留着会让「旧卸载器 + 新安装」两份文件混在一起，卸载时谁都删不干净。
; Remove leftover Electron files during install; leaving them mixes two installs in one folder.
!macro MineradioDeleteLegacyElectronFiles
  Delete "$INSTDIR\Mineradio.exe"
  Delete "$INSTDIR\${MINERADIO_LEGACY_UNINSTALLER_FILE}"
  Delete "$INSTDIR\uninstallerIcon.ico"
  Delete "$INSTDIR\Mineradio.VisualElementsManifest.xml"
  Delete "$INSTDIR\VisualElements\Square44x44Logo.png"
  Delete "$INSTDIR\VisualElements\Square71x71Logo.png"
  Delete "$INSTDIR\VisualElements\Square150x150Logo.png"
  Delete "$INSTDIR\VisualElements\Square310x310Logo.png"
  Delete "$INSTDIR\chrome_100_percent.pak"
  Delete "$INSTDIR\chrome_200_percent.pak"
  Delete "$INSTDIR\d3dcompiler_47.dll"
  Delete "$INSTDIR\dxcompiler.dll"
  Delete "$INSTDIR\dxil.dll"
  Delete "$INSTDIR\ffmpeg.dll"
  Delete "$INSTDIR\icudtl.dat"
  Delete "$INSTDIR\libEGL.dll"
  Delete "$INSTDIR\libGLESv2.dll"
  Delete "$INSTDIR\LICENSE.electron.txt"
  Delete "$INSTDIR\LICENSES.chromium.html"
  Delete "$INSTDIR\resources.pak"
  Delete "$INSTDIR\snapshot_blob.bin"
  Delete "$INSTDIR\v8_context_snapshot.bin"
  Delete "$INSTDIR\vk_swiftshader.dll"
  Delete "$INSTDIR\vk_swiftshader_icd.json"
  Delete "$INSTDIR\vulkan-1.dll"
  Delete "$INSTDIR\resources\app.asar"
  RMDir "$INSTDIR\VisualElements"
  RMDir "$INSTDIR\swiftshader"
!macroend

Function MineradioWriteInstallMarkers
  ; 目录归属标记：卸载器只删带这个文件的目录，写入时机放到文件都装完之后，
  ; 万一安装中途失败不会留下一个「像已安装」的空目录。
  ; The ownership marker is written after files are copied; a failed install must not leave a
  ; directory that looks installed.
  FileOpen $0 "$INSTDIR\${MINERADIO_INSTALL_MARKER}" w
  ${IfNot} ${Errors}
    FileWrite $0 "Mineradio install root$\r$\n"
    FileWrite $0 "appId=${BUNDLEID}$\r$\n"
    FileClose $0
  ${EndIf}

  ; 数据根：安装完就建出来并写归属标记（应用启动后也会补写，这里先建好重装/认领要用）。
  ; 只 CreateDirectory，绝不删除已有内容——升级时这里的登录/配置必须原样保留。
  ; Create the data root (never delete its contents): upgrades must keep logins/config intact.
  CreateDirectory "$INSTDIR\${MINERADIO_DATA_DIR_NAME}"
  FileOpen $0 "$INSTDIR\${MINERADIO_DATA_DIR_NAME}\${MINERADIO_DATA_MARKER}" w
  ${IfNot} ${Errors}
    FileWrite $0 "Mineradio data root$\r$\n"
    FileWrite $0 "appId=${BUNDLEID}$\r$\n"
    FileClose $0
  ${EndIf}

  ; 语言标记两处都写：<安装目录>\data 给 Tauri Rust 读（data 根优先），%APPDATA%\Mineradio
  ; 只是旧路径兼容（应用把 data 写到别处时仍能读到上次安装选的语言）。
  ; The language marker goes into the data root first (that is what the app reads) with the old
  ; %APPDATA%\Mineradio copy kept as a compatibility fallback.
  ${If} $MineradioLanguage != ""
    CreateDirectory "$APPDATA\Mineradio"
    FileOpen $0 "$APPDATA\Mineradio\${MINERADIO_LANG_MARKER}" w
    ${IfNot} ${Errors}
      FileWrite $0 "$MineradioLanguage$\r$\n"
      FileClose $0
    ${EndIf}

    FileOpen $0 "$INSTDIR\${MINERADIO_DATA_DIR_NAME}\${MINERADIO_LANG_MARKER}" w
    ${IfNot} ${Errors}
      FileWrite $0 "$MineradioLanguage$\r$\n"
      FileClose $0
    ${EndIf}

    ; 记住选择：同时存语言码（能区分 zh_tw/zh_hk）和 MUI 约定的 LCID 数字，
    ; 前者给本安装器下次用，后者给任何认 "Installer Language" 的旧逻辑用。
    ; Remember the choice as a code (distinguishes zh_tw/zh_hk) and as the MUI LCID number.
    Push "$MineradioLanguage"
    Call MineradioLanguageCodeToLcid
    Pop $1
    WriteRegStr HKCU "${MANUPRODUCTKEY}" "MineradioLanguage" "$MineradioLanguage"
    WriteRegStr HKCU "${MANUPRODUCTKEY}" "Installer Language" "$1"
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; 自绘欢迎页：品牌头 + 语言下拉
; ---------------------------------------------------------------------------
Function MineradioWelcomeShow
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}

  ; 只有默认目录（没传 /D=）才重新计算：/D= 是用户的明确选择，不能被默认规则覆盖。
  ; Only recompute the default when no /D= was given: an explicit choice must not be replaced.
  ${If} $INSTDIR == "${PLACEHOLDER_INSTALL_DIR}"
    Call MineradioUsePreferredInstallDir
  ${EndIf}

  nsDialogs::Create 1018
  Pop $MineradioWelcomePage
  ${If} $MineradioWelcomePage == error
    Abort
  ${EndIf}

  SetCtlColors $MineradioWelcomePage "111217" "FFFFFF"
  CreateFont $MineradioHeroFont "Microsoft YaHei UI" 20 700
  CreateFont $MineradioTitleFont "Microsoft YaHei UI" 9 700
  CreateFont $MineradioBodyFont "Microsoft YaHei UI" 9 400
  CreateFont $MineradioSmallFont "Microsoft YaHei UI" 8 400

  ${NSD_CreateLabel} 22u ${MINERADIO_BRAND_Y}u 120u 10u "MINERADIO"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioSmallFont 1
  SetCtlColors $0 "3257F7" "FFFFFF"

  ${NSD_CreateLabel} 22u ${MINERADIO_TITLE_Y}u 226u 26u "Mineradio 安装"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioHeroFont 1
  SetCtlColors $0 "111217" "FFFFFF"

  ${NSD_CreateLabel} 22u ${MINERADIO_RULE_Y}u 32u 2u ""
  Pop $0
  SetCtlColors $0 "" "3257F7"

  ${NSD_CreateLabel} 22u ${MINERADIO_BODY_Y}u 238u 20u "${MINERADIO_INSTALL_BODY}"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioBodyFont 1
  SetCtlColors $0 "4B5263" "FFFFFF"

  ${NSD_CreateLabel} 22u ${MINERADIO_LANG_CAPTION_Y}u 238u 10u "语言 / Language"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioTitleFont 1
  SetCtlColors $0 "3257F7" "FFFFFF"

  ; 点开式下拉列表，不是一行铺七个单选：平时只占一行，点箭头才展开。
  ; 顺序与应用内语言菜单一致，每一项用各自的自称，任何语言的用户都能认出自己那一项。
  ; A collapsed dropdown instead of seven inline radios; each entry keeps its own endonym.
  nsDialogs::CreateControl "COMBOBOX" \
      "${DEFAULT_STYLES}|${WS_VSCROLL}|${CBS_DROPDOWNLIST}" \
      0 22u ${MINERADIO_LANG_ROW_Y}u 120u ${MINERADIO_LANG_DROP_HEIGHT}u ""
  Pop $MineradioLangCombo
  ${If} $MineradioLangCombo == error
    Abort
  ${EndIf}
  SendMessage $MineradioLangCombo ${WM_SETFONT} $MineradioBodyFont 1
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:简体中文"
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:繁體中文（台灣）"
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:繁體中文（香港）"
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:English"
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:Español"
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:日本語"
  SendMessage $MineradioLangCombo ${CB_ADDSTRING} 0 "STR:Русский"

  ${If} $MineradioLanguage == "zh_tw"
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 1 0
  ${ElseIf} $MineradioLanguage == "zh_hk"
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 2 0
  ${ElseIf} $MineradioLanguage == "en_us"
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 3 0
  ${ElseIf} $MineradioLanguage == "es_es"
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 4 0
  ${ElseIf} $MineradioLanguage == "ja_jp"
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 5 0
  ${ElseIf} $MineradioLanguage == "ru_ru"
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 6 0
  ${Else}
    SendMessage $MineradioLangCombo ${CB_SETCURSEL} 0 0
  ${EndIf}

  nsDialogs::Show
FunctionEnd

Function MineradioWelcomeLeave
  ; 读回下拉列表的选中项而不是靠变更回调：键盘上下键也能换，不经过鼠标事件。
  ; Read the dropdown selection back instead of tracking change events: arrow keys never click.
  SendMessage $MineradioLangCombo ${CB_GETCURSEL} 0 0
  Pop $0
  ${If} $0 == 1
    StrCpy $MineradioLanguage "zh_tw"
  ${ElseIf} $0 == 2
    StrCpy $MineradioLanguage "zh_hk"
  ${ElseIf} $0 == 3
    StrCpy $MineradioLanguage "en_us"
  ${ElseIf} $0 == 4
    StrCpy $MineradioLanguage "es_es"
  ${ElseIf} $0 == 5
    StrCpy $MineradioLanguage "ja_jp"
  ${ElseIf} $0 == 6
    StrCpy $MineradioLanguage "ru_ru"
  ${Else}
    ; 0 是简体中文，-1（没选中）也落回简体中文，不会把空值写进标记文件。
    ; 0 is Simplified Chinese; -1 also falls back to it so no empty code is written.
    StrCpy $MineradioLanguage "zh_cn"
  ${EndIf}
  ; 立即切换后续标准页面的语言（欢迎页之后的页面还没创建，来得及）。
  ; Switch the standard pages right away; they are created after this page leaves.
  Call MineradioApplyUiLanguage
FunctionEnd

; ---------------------------------------------------------------------------
; 自绘安装目录页：目录输入 + 固定盘校验 + 桌面快捷方式勾选
; ---------------------------------------------------------------------------
Function MineradioDirectoryBrowse
  nsDialogs::SelectFolderDialog "选择 ${PRODUCTNAME} 安装文件夹" "$INSTDIR"
  Pop $0
  ${If} $0 != error
  ${AndIf} $0 != ""
    Push "$0"
    Call MineradioNormalizeInstallDir
    Pop $0
    StrCpy $INSTDIR "$0"
    SendMessage $MineradioDirectoryInput ${WM_SETTEXT} 0 "STR:$INSTDIR"
  ${EndIf}
FunctionEnd

Function MineradioDirectoryShow
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}

  ; 从后页返回时 $INSTDIR 已经带着用户上一次的选择，这里不再重算默认值，
  ; 否则用户手输的目录会被悄悄覆盖。.onInit 已保证它非空。
  ; On Back the user's previous choice lives in $INSTDIR; do not recompute it here.
  ${If} $INSTDIR == ""
    Call MineradioUsePreferredInstallDir
  ${EndIf}

  nsDialogs::Create 1018
  Pop $MineradioDirectoryPage
  ${If} $MineradioDirectoryPage == error
    Abort
  ${EndIf}

  SetCtlColors $MineradioDirectoryPage "111217" "FFFFFF"
  CreateFont $MineradioTitleFont "Microsoft YaHei UI" 15 700
  CreateFont $MineradioBodyFont "Microsoft YaHei UI" 9 400
  CreateFont $MineradioSmallFont "Microsoft YaHei UI" 8 500

  ${NSD_CreateLabel} 22u 8u 238u 20u "选择安装位置"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioTitleFont 1
  SetCtlColors $0 "111217" "FFFFFF"

  ${NSD_CreateLabel} 22u 34u 238u 34u "你可以使用默认路径，也可以选择其它磁盘或文件夹，安装器会自动创建缺失的目录。$\r$\n默认优先用第一个非 C 的本地固定盘（如 D:\${MINERADIO_INSTALL_DIR_NAME}）；没有其它固定盘时用系统盘；只选盘符（如 E:）会自动补上文件夹。"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioBodyFont 1
  SetCtlColors $0 "4B5263" "FFFFFF"

  ${NSD_CreateLabel} 22u 78u 238u 10u "安装目录"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioSmallFont 1
  SetCtlColors $0 "3257F7" "FFFFFF"

  ${NSD_CreateText} 22u 92u 178u 14u "$INSTDIR"
  Pop $MineradioDirectoryInput
  SendMessage $MineradioDirectoryInput ${WM_SETFONT} $MineradioBodyFont 1
  SetCtlColors $MineradioDirectoryInput "111217" "FFFFFF"

  ${NSD_CreateBrowseButton} 210u 91u 50u 16u "浏览..."
  Pop $0
  SendMessage $0 ${WM_SETFONT} $MineradioSmallFont 1
  ${NSD_OnClick} $0 MineradioDirectoryBrowse

  ; 桌面快捷方式勾选项。默认勾上（大多数人都想要），取消勾选则不建。
  ; Desktop shortcut checkbox, checked by default; clearing it skips creation.
  ${NSD_CreateCheckbox} 22u 116u 238u 12u "在桌面创建快捷方式"
  Pop $MineradioDesktopShortcutCheck
  SendMessage $MineradioDesktopShortcutCheck ${WM_SETFONT} $MineradioBodyFont 1
  SetCtlColors $MineradioDesktopShortcutCheck "111217" "FFFFFF"
  ${If} $MineradioCreateDesktopShortcut == "1"
    ${NSD_Check} $MineradioDesktopShortcutCheck
  ${EndIf}

  nsDialogs::Show
FunctionEnd

Function MineradioDirectoryLeave
  ${NSD_GetText} $MineradioDirectoryInput $0
  ${If} $0 == ""
    MessageBox MB_ICONEXCLAMATION|MB_OK "请选择安装文件夹。"
    Abort
  ${EndIf}
  Push "$0"
  Call MineradioNormalizeInstallDir
  Pop $0
  StrCpy $INSTDIR "$0"
  SendMessage $MineradioDirectoryInput ${WM_SETTEXT} 0 "STR:$INSTDIR"

  ; 读回勾选状态：键盘空格也能切换，不能只靠点击回调。
  ; Read the checkbox state back; the space bar toggles it without firing a click handler.
  ${NSD_GetState} $MineradioDesktopShortcutCheck $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $MineradioCreateDesktopShortcut "1"
  ${Else}
    StrCpy $MineradioCreateDesktopShortcut "0"
  ${EndIf}

  Call MineradioValidateInstallDir
FunctionEnd
!endif

; ---------------------------------------------------------------------------
; 卸载器侧函数
;
; Tauri 模板只编译一次，`un.` 前缀的 Function 会进卸载器，安装器不能调用它们（反之亦然）；
; 所以目录规范化/归属判断在两边各有一份。卸载器只做校验，不读页面状态。
; The template compiles once; `un.` functions end up in the uninstaller and cannot be called
; from the installer, so the normalisation/ownership helpers are duplicated for each side.
; ---------------------------------------------------------------------------
Function un.MineradioInstallDirLooksOwned
  ; 同安装器：安装标记或 data 归属标记任一存在就算我们的目录（卸载保留数据后只剩后者）。
  ; Same as the installer: either marker proves ownership (keep-data uninstall leaves only the
  ; data marker behind).
  Exch $0
  StrCpy $1 "0"

  IfFileExists "$0\${MINERADIO_INSTALL_MARKER}" 0 +3
    StrCpy $1 "1"
    Goto done
  IfFileExists "$0\${MINERADIO_DATA_DIR_NAME}\${MINERADIO_DATA_MARKER}" 0 +2
    StrCpy $1 "1"

  done:
  StrCpy $0 "$1"
  Exch $0
FunctionEnd

Function un.MineradioTrimInstallDir
  Exch $0

  trim:
    StrLen $1 "$0"
    ${If} $1 > 3
      StrCpy $2 "$0" 1 -1
      ${If} $2 == "\"
        StrCpy $0 "$0" -1
        Goto trim
      ${EndIf}
    ${EndIf}

  Exch $0
FunctionEnd

Function un.MineradioNormalizeInstallDir
  Exch $0
  Push "$0"
  Call un.MineradioTrimInstallDir
  Pop $0
  StrLen $4 "${MINERADIO_INSTALL_DIR_NAME}"
  StrLen $1 "$0"
  ${If} $1 == 2
    StrCpy $2 "$0" 1 1
    ${If} $2 == ":"
      StrCpy $0 "$0\${MINERADIO_INSTALL_DIR_NAME}"
    ${EndIf}
  ${ElseIf} $1 == 3
    StrCpy $2 "$0" 1 1
    StrCpy $3 "$0" 1 2
    ${If} $2 == ":"
    ${AndIf} $3 == "\"
      StrCpy $0 "$0${MINERADIO_INSTALL_DIR_NAME}"
    ${EndIf}
  ${EndIf}

  StrLen $1 "$0"
  IntOp $5 $4 + 1
  StrCpy $2 "$0" $5 -$5
  ${If} $1 < $5
  ${OrIf} $2 != "\${MINERADIO_INSTALL_DIR_NAME}"
  ${AndIf} $2 != "\${MINERADIO_INSTALL_DIR_NAME_LOWER}"
    StrCpy $0 "$0\${MINERADIO_INSTALL_DIR_NAME}"
  ${EndIf}
  Exch $0
FunctionEnd

Function un.MineradioValidateUninstallDir
  ; 两道闸：路径必须是规范的 Mineradio 目录，且目录里必须有归属标记。
  ; 少了任何一条都直接退出，绝不删除——卸载器一旦在错误目录跑，恢复不了用户的文件。
  ; Two gates: the path must normalise to a Mineradio folder and carry the ownership marker.
  ; Silent mode exits with code 2 instead of showing a dialog, so automation cannot hang.
  Push "$INSTDIR"
  Call un.MineradioTrimInstallDir
  Pop $0
  Push "$0"
  Call un.MineradioNormalizeInstallDir
  Pop $1

  ${If} $0 != $1
    ${IfNot} ${Silent}
      MessageBox MB_OK|MB_ICONSTOP "当前卸载路径不是 Mineradio 专属目录，已阻止卸载以避免误删其它文件。$\r$\n$\r$\n当前路径：$INSTDIR$\r$\n安全路径应为：$0"
    ${EndIf}
    SetErrorLevel 2
    Quit
  ${EndIf}

  StrCpy $INSTDIR "$0"

  Push "$INSTDIR"
  Call un.MineradioInstallDirLooksOwned
  Pop $0
  ${If} $0 != "1"
    ${IfNot} ${Silent}
      MessageBox MB_OK|MB_ICONSTOP "无法确认当前目录属于 Mineradio，已阻止卸载以避免误删其它文件。$\r$\n$\r$\n当前路径：$INSTDIR"
    ${EndIf}
    SetErrorLevel 2
    Quit
  ${EndIf}
FunctionEnd

; Uninstaller Pages
; 1. Confirm uninstall page
!include "pages\uninstall-confirm.nsh"
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipIfPassive
!insertmacro MUI_UNPAGE_CONFIRM

; 2. Uninstalling Page
!insertmacro MUI_UNPAGE_INSTFILES

;Languages
; PageReinstall reads the misspelled `choowHowToInstall` as a fallback, and makensis warns
; about a language string that is read but never set, so default it to an empty string for
; every language. This runs before the language files are included, so a custom language
; file that only defines the old spelling overrides the default and the fallback shows its
; text. `0` as the language id means the language inserted right above.
; TODO: remove the `choowHowToInstall` fallback in a future major version
{{#each languages}}
!insertmacro MUI_LANGUAGE "{{this}}"
LangString choowHowToInstall 0 ""
{{/each}}
!insertmacro MUI_RESERVEFILE_LANGDLL
{{#each language_files}}
  !include "{{this}}"
{{/each}}

Function .onInit
  ${GetOptions} $CMDLINE "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ${GetOptions} $CMDLINE "/NS" $NoShortcutMode
  ${IfNot} ${Errors}
    StrCpy $NoShortcutMode 1
  ${EndIf}

  ${GetOptions} $CMDLINE "/UPDATE" $UpdateMode
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  ; Mineradio：语言在自绘欢迎页里选，不用 MUI 的启动语言弹窗；displayLanguageSelector
  ; 因此配成 false，模板分支保留只为和上游结构保持一致。
  ; Mineradio picks the language on its own welcome page, so MUI's language dialog is off.
  !insertmacro SetContext

  Call MineradioResolveLanguage
  Call MineradioApplyUiLanguage
  Call MineradioResolveDesktopShortcut

  ; 旧 Electron 卸载器先隔离：它的注册表项可能指向用户任意目录，晚一步就会污染
  ; 下面沿用安装位置的判断。先摘掉危险键，再决定这次装到哪里。
  ; Quarantine legacy Electron uninstallers before any registry-driven path reuse.
  Call MineradioDisableUnsafeOldUninstallers

  ${If} $INSTDIR != "${PLACEHOLDER_INSTALL_DIR}"
    ; Remember the install dir passed with `/D=`,
    ; `MULTIUSER_INIT` overwrites $INSTDIR when install mode is `both`
    StrCpy $CmdLineInstallDir $INSTDIR
  ${Else}
    ; Mineradio：默认目录 = 可沿用的注册表路径 > 第一个非 C 本地固定盘 > 系统盘\Mineradio。
    ; MUI 目录页已被自绘页替换，默认值必须在这里算好；固定盘优先是 Electron 版的既有规则，
    ; 避免默认落到可移动盘上（拔盘后快捷方式全失效）。
    ; Default install dir: adoptable registry path > first fixed non-system drive > system drive.
    Call MineradioUsePreferredInstallDir
  ${EndIf}


  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_INIT
  !endif

  ; 静默安装不能弹框：/D= 指到系统目录或非专属非空目录时，用退出码 2 拒绝，
  ; 而不是把文件铺进 C:\Windows\System32 之类的目录。
  ; Silent installs cannot show a dialog: a rejected /D= exits with code 2.
  ${If} ${Silent}
    Call MineradioValidateInstallDirSilent
  ${EndIf}

  ; Abort downgrades if they are disabled, in the modes that skip the reinstall page choice:
  ; silent, passive and update
  !if "${ALLOWDOWNGRADES}" == "false"
  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    ; Compare with the same installation the reinstall page would: a WiX one first
    Call FindWixInstall
    ${If} $WixSearchResult != ""
      ReadRegStr $ExistingVersion HKLM "$WixSearchResult" "DisplayVersion"
    ${Else}
      ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${EndIf}
    nsis_tauri_utils::SemverCompare "${VERSION}" $ExistingVersion
    Pop $VersionCompareResult
    ; If downgrading
    ${If} $VersionCompareResult = -1
      ${If} ${Silent}
        !insertmacro WriteErrorToConsole "$(silentDowngrades)"
      ${Else}
        MessageBox MB_ICONSTOP "$(silentDowngrades)"
      ${EndIf}
      Abort
    ${EndIf}
  ${EndIf}
  !endif
FunctionEnd

; Sections run in the order they are declared,
; so this has to stay above `Section Install`
!include "webview2.nsh"

; Size of the installation in KB and the amount of files and directories
; it contains, only the size is used but `${GetSize}` needs all three
Var InstalledSize
Var InstalledFileCount
Var InstalledDirCount

Section Install
  SetOutPath $INSTDIR

  ; 旧 Electron 版升级上来时，先把旧文件名精确清掉（只删已知文件名，不碰用户文件），
  ; 否则新旧两套文件会混在同一目录，旧卸载器还可能删掉新文件。
  ; Remove known leftover Electron files before laying down the Tauri build.
  !insertmacro MineradioDeleteLegacyElectronFiles

  !ifmacrodef NSIS_HOOK_PREINSTALL
    !insertmacro NSIS_HOOK_PREINSTALL
  !endif

  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; Copy main executable
  File "${MAINBINARYSRCPATH}"

  ; Copy resources
  {{#each resources_dirs}}
    CreateDirectory "$INSTDIR\\{{this}}"
  {{/each}}
  {{#each resources}}
    File /a "/oname={{this.[1]}}" "{{no-escape @key}}"
  {{/each}}

  ; Copy external binaries
  {{#each binaries}}
    File /a "/oname={{this}}" "{{no-escape @key}}"
  {{/each}}

  ; Create file associations
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
       !insertmacro APP_ASSOCIATE "{{ext}}" "{{or association.name ext}}" "{{association-description association.description ext}}" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0" "Open with ${PRODUCTNAME}" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
    {{/each}}
  {{/each}}

  ; Register deep links
  {{#each deep_link_protocols as |protocol| ~}}
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "URL Protocol" ""
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "" "URL:${BUNDLEID} protocol"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
  {{/each}}

  ; Create uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; 安装目录标记 + 语言标记：卸载器靠 .mineradio-install-root 认领目录，
  ; Rust 侧靠 %APPDATA%\Mineradio\.installer-language 决定首次启动语言。
  ; Install-root marker + language markers (AppData for Rust, userdata for Electron compat).
  Call MineradioWriteInstallMarkers

  ; Save $INSTDIR in registry for future installations
  WriteRegStr SHCTX "${MANUPRODUCTKEY}" "" $INSTDIR

  !if "${INSTALLMODE}" == "both"
    ; Save install mode to be selected by default for the next installation such as updating
    ; or when uninstalling
    WriteRegStr SHCTX "${UNINSTKEY}" $MultiUser.InstallMode 1
  !endif

  ; Remove old main binary if it doesn't match new main binary name
  ReadRegStr $OldMainBinaryName SHCTX "${UNINSTKEY}" "MainBinaryName"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  ; Save current MAINBINARYNAME for future updates
  WriteRegStr SHCTX "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"

  ; Registry information for add/remove programs
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoModify" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoRepair" "1"

  ${GetSize} "$INSTDIR" "/M=uninstall.exe /S=0K /G=0" $InstalledSize $InstalledFileCount $InstalledDirCount
  IntOp $InstalledSize $InstalledSize + ${ESTIMATEDSIZE}
  IntFmt $InstalledSize "0x%08X" $InstalledSize
  WriteRegDWORD SHCTX "${UNINSTKEY}" "EstimatedSize" "$InstalledSize"

  !if "${HOMEPAGE}" != ""
    WriteRegStr SHCTX "${UNINSTKEY}" "URLInfoAbout" "${HOMEPAGE}"
    WriteRegStr SHCTX "${UNINSTKEY}" "URLUpdateInfo" "${HOMEPAGE}"
    WriteRegStr SHCTX "${UNINSTKEY}" "HelpLink" "${HOMEPAGE}"
  !endif

  ; Create start menu shortcut
  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    Call CreateOrUpdateStartMenuShortcut
  !insertmacro MUI_STARTMENU_WRITE_END

  ; 桌面快捷方式：目录页勾选决定；静默更新（/S /UPDATE）一律不碰用户桌面，
  ; 和 Electron 版 isUpdated 分支同语义；/NS 表示明确不要快捷方式。
  ; Desktop shortcut: chosen on the directory page; a silent update never touches the desktop.
  ${If} $MineradioCreateDesktopShortcut == "1"
    ${If} ${Silent}
    ${AndIf} $UpdateMode = 1
      DetailPrint "Mineradio: 静默更新，保留现有桌面快捷方式"
    ${Else}
      Call CreateOrUpdateDesktopShortcut
      WriteRegStr HKCU "${MANUPRODUCTKEY}" "DesktopShortcut" "1"
    ${EndIf}
  ${Else}
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "DesktopShortcut"
    Delete "$DESKTOP\${PRODUCTNAME}.lnk"
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTINSTALL
    !insertmacro NSIS_HOOK_POSTINSTALL
  !endif

  ; Auto close this page for passive mode
  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

; Arguments passed with the `/ARGS` flag,
; forwarded to the app when it is started by the installer
Var LaunchArgs

Function .onInstSuccess
  ; Check for `/R` flag only in silent and passive installers because
  ; GUI installer has a toggle for the user to (re)start the app
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ${GetOptions} $CMDLINE "/R" $LaunchArgs
    ${IfNot} ${Errors}
      ${GetOptions} $CMDLINE "/ARGS" $LaunchArgs
      nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" "$LaunchArgs"
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  !insertmacro SetContext

  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_UNINIT
  !endif

  !insertmacro MUI_UNGETLANGUAGE

  ; 卸载器只认自己写过的目录：路径必须规范且带 .mineradio-install-root 标记，
  ; 静默模式下用退出码 2 退出，避免自动化卡在弹框上。
  ; The uninstaller only deletes a normalised folder carrying its ownership marker.
  Call un.MineradioValidateUninstallDir

  ${GetOptions} $CMDLINE "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ${GetOptions} $CMDLINE "/UPDATE" $UpdateMode
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  ; Delete app data without user interaction (e.g. in silent or passive mode),
  ; also pre-checks the `Delete app data` check box in interactive mode
  ${GetOptions} $CMDLINE "/DELETEAPPDATA" $DeleteAppDataCheckboxState
  ${IfNot} ${Errors}
    StrCpy $DeleteAppDataCheckboxState 1
  ${EndIf}
FunctionEnd

{{#if deep_link_protocols}}
; Command a deep link protocol is registered to open,
; used to check whether the protocol belongs to this app
Var DeepLinkCommand
{{/if}}

Section Uninstall

  !ifmacrodef NSIS_HOOK_PREUNINSTALL
    !insertmacro NSIS_HOOK_PREUNINSTALL
  !endif

  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; Delete the app directory and its content from disk
  ; Copy main executable
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"

  ; Delete resources
  {{#each resources}}
    Delete "$INSTDIR\\{{this.[1]}}"
  {{/each}}

  ; Delete external binaries
  {{#each binaries}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  ; Delete app associations
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
      !insertmacro APP_UNASSOCIATE "{{ext}}" "{{or association.name ext}}"
    {{/each}}
  {{/each}}

  ; Delete deep links
  {{#each deep_link_protocols as |protocol| ~}}
    ReadRegStr $DeepLinkCommand SHCTX "Software\Classes\\{{protocol}}\shell\open\command" ""
    ${If} $DeepLinkCommand == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      DeleteRegKey SHCTX "Software\Classes\\{{protocol}}"
    ${EndIf}
  {{/each}}


  ; Delete uninstaller
  Delete "$INSTDIR\uninstall.exe"

  ; Mineradio 标记文件必须在最后的 RMDir 之前删除，否则目录非空会留下来；
  ; 同时把旧 Electron 版残留文件收尾（只删已知文件名）。
  ; Delete Mineradio markers before the final RMDir, plus leftover Electron files.
  Delete "$INSTDIR\${MINERADIO_INSTALL_MARKER}"
  Delete "$INSTDIR\userdata\${MINERADIO_LANG_MARKER}"
  RMDir "$INSTDIR\userdata"
  !insertmacro MineradioDeleteLegacyElectronFiles
  Delete "$APPDATA\Mineradio\${MINERADIO_LANG_MARKER}"

  {{#each resources_ancestors}}
  RMDir /REBOOTOK "$INSTDIR\\{{this}}"
  {{/each}}
  ; data 目录（用户数据）不在这里删：只有用户勾选「删除用户数据」时才在下面一起删。
  ; 保留数据时这一步 RMDir 会因目录非空而失败，正好让 $INSTDIR 里只剩 data，
  ; 重新安装到同一位置时 Rust 会继续读这份数据。
  ; `data` intentionally survives this RMDir; it is only removed when the user checked
  ; "delete user data". When kept, the non-empty directory makes this RMDir fail, leaving only
  ; `data` — which the app picks up again when reinstalled to the same location.
  RMDir "$INSTDIR"

  ; Remove shortcuts if not updating
  ${If} $UpdateMode <> 1
    !insertmacro DeleteAppUserModelId

    ; Remove start menu shortcut
    !insertmacro MUI_STARTMENU_GETFOLDER Application $AppStartMenuFolder
    !insertmacro IsShortcutTarget "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      RMDir "$SMPROGRAMS\$AppStartMenuFolder"
    ${EndIf}
    !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    ${EndIf}

    ; Remove desktop shortcuts
    !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
      Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}

  ; Remove registry information for add/remove programs
  !if "${INSTALLMODE}" == "both"
    DeleteRegKey SHCTX "${UNINSTKEY}"
  !else if "${INSTALLMODE}" == "perMachine"
    DeleteRegKey HKLM "${UNINSTKEY}"
  !else
    DeleteRegKey HKCU "${UNINSTKEY}"
  !endif

  ; Removes the Autostart entry for ${PRODUCTNAME} from the HKCU Run key if it exists.
  ; This ensures the program does not launch automatically after uninstallation if it exists.
  ; If it doesn't exist, it does nothing.
  ; We do this when not updating (to preserve the registry value on updates)
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  ${EndIf}

  ; Delete app data if the checkbox is selected
  ; and if not updating
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ; 用户数据（data 根）在安装目录里，勾选「删除用户数据」才连它一起删：
    ; 登录 cookie、配置、日志、WebView2 profile 全在这次删除里。
    ; The data root lives inside the install directory; remove it only when the checkbox is set.
    IfFileExists "$INSTDIR\${MINERADIO_DATA_DIR_NAME}\*.*" 0 +2
      RMDir /r "$INSTDIR\${MINERADIO_DATA_DIR_NAME}"
    RMDir "$INSTDIR"

    ; Clear the install location $INSTDIR from registry
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"

    ; Clear the install language from registry
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"

    SetShellVarContext current
    RmDir /r "$APPDATA\${BUNDLEID}"
    RmDir /r "$LOCALAPPDATA\${BUNDLEID}"
    ; 安装目录不可写时 data 根会回退到 %APPDATA%\Mineradio（旧 Electron 版 userData 也在这里），
    ; 里面同样有登录 cookie、配置与日志，只清 BUNDLEID 目录会留下它们。
    ; Fallback data root and legacy Electron userData also live under %APPDATA%\Mineradio.
    RmDir /r "$APPDATA\Mineradio"
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTUNINSTALL
    !insertmacro NSIS_HOOK_POSTUNINSTALL
  !endif

  ; Auto close if passive mode or updating
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

!if "${INSTALLMODE}" == "both"
Function SetMultiUserInstallLocation
  ; MultiUser defaults to the installer's Program Files folder. Use the app's
  ; architecture when a native x64 installer contains a 32-bit application.
  !if "${ARCH}" == "x86"
    ${If} $MultiUser.InstallMode == "AllUsers"
      StrCpy $INSTDIR "$PROGRAMFILES32\${PRODUCTNAME}"
    ${EndIf}
  !endif

  Call RestorePreviousInstallLocation
FunctionEnd
!endif

Function RestorePreviousInstallLocation
  ; Install dir passed with `/D=` takes precedence
  ${If} $CmdLineInstallDir != ""
    StrCpy $INSTDIR $CmdLineInstallDir
    Return
  ${EndIf}

  ReadRegStr $PreviousInstallDir SHCTX "${MANUPRODUCTKEY}" ""
  StrCmp $PreviousInstallDir "" +2 0
    StrCpy $INSTDIR $PreviousInstallDir
FunctionEnd

Function Skip
  Abort
FunctionEnd

Function SkipIfPassive
  ${IfThen} $PassiveMode = 1  ${|} Abort ${|}
FunctionEnd
Function un.SkipIfPassive
  ${IfThen} $PassiveMode = 1  ${|} Abort ${|}
FunctionEnd
