@echo off
rem Run from an x64 Native Tools Command Prompt for Visual Studio.
setlocal
pushd "%~dp0" || exit /b 1
if not exist "..\..\dist\" mkdir "..\..\dist" || exit /b 1

rem Assemble pods.asm into a temporary object file.
ml64 /nologo /c pods.asm || exit /b

rem Link the object with the Windows libraries to create the executable in dist.
link /nologo /Brepro /subsystem:windows /entry:start /nodefaultlib /out:..\..\dist\pods-smaller.exe pods.obj ^
     kernel32.lib user32.lib shell32.lib ole32.lib shlwapi.lib || exit /b 1
del pods.obj
