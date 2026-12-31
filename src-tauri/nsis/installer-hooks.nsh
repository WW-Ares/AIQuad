; AIQuad NSIS migration hook.
; Runs only after the Tauri payload has been installed over an existing Electron install.
; It removes only known Electron runtime leftovers and the Electron uninstall entry.
; User data lives in %APPDATA%\aiquad and is intentionally untouched.

!macro NSIS_HOOK_POSTINSTALL
  IfFileExists "$INSTDIR\Uninstall AIQuad.exe" 0 aiquad_legacy_cleanup_done
    Delete "$INSTDIR\chrome_100_percent.pak"
    Delete "$INSTDIR\chrome_200_percent.pak"
    Delete "$INSTDIR\chrome_elf.dll"
    Delete "$INSTDIR\d3dcompiler_47.dll"
    Delete "$INSTDIR\debug.log"
    Delete "$INSTDIR\dxcompiler.dll"
    Delete "$INSTDIR\dxil.dll"
    Delete "$INSTDIR\ffmpeg.dll"
    Delete "$INSTDIR\icudtl.dat"
    Delete "$INSTDIR\LICENSE.electron.txt"
    Delete "$INSTDIR\LICENSES.chromium.html"
    Delete "$INSTDIR\resources.pak"
    Delete "$INSTDIR\snapshot_blob.bin"
    Delete "$INSTDIR\v8_context_snapshot.bin"
    Delete "$INSTDIR\version"
    Delete "$INSTDIR\vk_swiftshader.dll"
    Delete "$INSTDIR\vk_swiftshader_icd.json"
    Delete "$INSTDIR\vulkan-1.dll"
    RMDir /r "$INSTDIR\resources"
    RMDir /r "$INSTDIR\locales"
    Delete "$INSTDIR\Uninstall AIQuad.exe"
    ClearErrors
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\de642aad-03fd-5932-9265-9c924c05c125"
    ClearErrors
    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\de642aad-03fd-5932-9265-9c924c05c125"
    ClearErrors
  aiquad_legacy_cleanup_done:
!macroend