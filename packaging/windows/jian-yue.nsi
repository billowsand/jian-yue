; 简阅 Windows 安装包（NSIS 3）
;
; 由 scripts/package-windows.ps1 调用，通常不需要手工执行：
;   makensis /DVersion=0.3.0 /DVI_VERSION=0.3.0.0 ^
;            /DStageDir=<stage> /DProjectRoot=<repo> ^
;            /DOutFile=<installer.exe> packaging/windows/jian-yue.nsi
;
; 设计要点：
; - 按当前用户安装到 %LOCALAPPDATA%\Programs\JianYue，不请求管理员权限。
; - 安装包内只写入程序、说明、示例和许可证；卸载时只删除这些已知文件。
; - 不强制改写 .ofd/.pdf 默认打开方式；需要时由程序“设置”页显式注册。

Unicode true

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

; ------------------------------- 可传入的构建参数 -------------------------------
!ifndef VERSION
  !define VERSION "0.3.0"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.3.0.0"
!endif
!ifndef PROJECT_ROOT
  !define PROJECT_ROOT "${__FILEDIR__}\..\.."
!endif
!ifndef STAGE_DIR
  !error "STAGE_DIR 未定义：请通过 makensis /DStageDir=<打包暂存目录> 传入。"
!endif
!ifndef OUTFILE
  !define OUTFILE "jian-yue-${VERSION}-windows-setup.exe"
!endif

; ------------------------------- 产品信息 -------------------------------
!define APP_NAME "简阅"
!define APP_EXE "简阅.exe"
!define APP_ID "JianYue"
!define APP_PUBLISHER "简阅"
!define APP_URL "https://github.com/lapin2024/jian-yue"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\JianYue"
!define APP_KEY "Software\JianYue"

Name "${APP_NAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\JianYue"
InstallDirRegKey HKCU "${APP_KEY}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
SetCompressorDictSize 64
SetDatablockOptimize on
CRCCheck on
BrandingText "${APP_NAME} ${VERSION}"
ManifestDPIAware true
ManifestSupportedOS all

; ------------------------------- 版本资源 -------------------------------
VIProductVersion "${VI_VERSION}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "FileDescription" "${APP_NAME} OFD / PDF 文档阅读器安装程序"
VIAddVersionKey "LegalCopyright" "MIT License"
VIAddVersionKey "Comments" "${APP_URL}"

; ------------------------------- 界面与语言 -------------------------------
!define MUI_ICON "${PROJECT_ROOT}\assets\icons\app.ico"
!define MUI_UNICON "${PROJECT_ROOT}\assets\icons\app.ico"
!define MUI_ABORTWARNING

!define MUI_WELCOMEPAGE_TITLE "欢迎安装${APP_NAME} ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "${APP_NAME}是本地运行的 OFD / PDF 文档阅读器，不依赖 Java、浏览器内核或联网。$\r$\n$\r$\n安装程序会把${APP_NAME}安装到当前用户目录，不需要管理员权限。$\r$\n$\r$\n这是用于测试的未签名构建。如果 Windows 提示“未知发布者”，请选择“仍要运行”。"

!define MUI_DIRECTORYPAGE_TEXT_TOP "将${APP_NAME}安装到下面的目录。安装到当前用户目录不需要管理员权限。"

!define MUI_LICENSEPAGE_TEXT_TOP "${APP_NAME}以 MIT 许可证发布。继续安装表示您接受该许可证。"
!define MUI_LICENSEPAGE_TEXT_BOTTOM "许可证全文也会复制到安装目录。"

!define MUI_FINISHPAGE_TITLE "${APP_NAME}已安装完成"
!define MUI_FINISHPAGE_TEXT "${APP_NAME} ${VERSION} 已安装到：$\r$\n$INSTDIR$\r$\n$\r$\n示例文档位于 samples 目录；可随时从“设置和卸载”中移除。"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即运行${APP_NAME}"
!define MUI_FINISHPAGE_LINK "打开项目主页"
!define MUI_FINISHPAGE_LINK_LOCATION "${APP_URL}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${STAGE_DIR}\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!define MUI_UNCONFIRMPAGE_TEXT_TOP "将从您的计算机上移除${APP_NAME}及其示例文档。您个人保存的文档不会被删除。"
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "SimpChinese"

; ------------------------------- 安装逻辑 -------------------------------
Function .onInit
  SetShellVarContext current
FunctionEnd

Function un.onInit
  SetShellVarContext current
FunctionEnd

Section "!${APP_NAME}程序（必需）" SEC_APP
  SectionIn RO
  SetOutPath "$INSTDIR"
  SetOverwrite on

  ; 构建产物名为 jian-yue.exe；安装后使用中文文件名。
  File /oname=${APP_EXE} "${STAGE_DIR}\jian-yue.exe"
  File "${STAGE_DIR}\README.md"
  File "${STAGE_DIR}\LICENSE"

  SetOutPath "$INSTDIR\docs"
  File /r "${STAGE_DIR}\docs\*"

  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\卸载${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "${APP_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${APP_KEY}" "Version" "${VERSION}"

  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME} ${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ; 让“设置 > 应用”显示大致体积（KB）。
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "示例文档" SEC_SAMPLES
  SetOutPath "$INSTDIR\samples"
  File /r "${STAGE_DIR}\samples\*"
SectionEnd

Section "桌面快捷方式" SEC_DESKTOP
  SetOutPath "$INSTDIR"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

Section "Uninstall"
  SetShellVarContext current

  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\卸载${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  ; 只删除安装包写入的已知内容，保留用户自行放入安装目录的其他文件。
  RMDir /r "$INSTDIR\docs"
  RMDir /r "$INSTDIR\samples"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "${APP_KEY}"
SectionEnd

; ------------------------------- 组件说明 -------------------------------
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_APP} "${APP_NAME}主程序、内置字体、说明文档和许可证。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_SAMPLES} "三页原创示例 OFD / PDF 文档，便于安装后立即试用。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_DESKTOP} "在当前用户桌面创建${APP_NAME}快捷方式。"
!insertmacro MUI_FUNCTION_DESCRIPTION_END
