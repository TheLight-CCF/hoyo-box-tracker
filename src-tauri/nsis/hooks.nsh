; Tauri 默认安装模板的补充。桌面快捷方式不在此处理：默认模板的完成页已有「创建桌面快捷方式」选项。

; 卸载时勾选「删除应用程序数据」后，默认模板只删除以 identifier 命名的界面缓存。
; 登录凭证与数据库位于 %APPDATA%\hoyo-box-tracker（见 crates/core/src/paths.rs），须一并删除。
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RMDir /r "$APPDATA\hoyo-box-tracker\data"
    Delete "$APPDATA\hoyo-box-tracker\.env"
    RMDir "$APPDATA\hoyo-box-tracker"
  ${EndIf}
!macroend
