@echo off
setlocal DisableDelayedExpansion
pushd "%~dp0" || exit /b 1
rem Read pods.hex, skip the comments, and turn each hex pair into one byte.
rem Count LICENSE with Git line endings so Windows checkouts give the same size.
rem Write dist\pods-tiny.exe only if the decoded bytes are smaller than LICENSE.
powershell.exe -NoProfile -Command ^
  "$ErrorActionPreference = 'Stop';" ^
  "$lines = (Get-Content -LiteralPath 'pods.hex') -replace ';.*';" ^
  "$tokens = ($lines -join ' ').Trim() -split '\s+';" ^
  "if ($tokens -notmatch '^[0-9a-f]{2}$') { throw 'Expected a pair of hex digits for each byte.' };" ^
  "[byte[]]$image = foreach ($token in $tokens) { [Convert]::ToByte($token, 16) };" ^
  "$license = [IO.File]::ReadAllBytes((Resolve-Path '..\..\LICENSE').Path);" ^
  "if ($image.Length -ge ($license -ne 13).Length) { throw 'Executable must be smaller than LICENSE with LF line endings.' };" ^
  "$dist = [IO.Directory]::CreateDirectory((Join-Path $PWD.Path '..\..\dist'));" ^
  "[IO.File]::WriteAllBytes((Join-Path $dist.FullName 'pods-tiny.exe'), $image);" ^
  "Write-Output ('pods-tiny.exe  {0} bytes' -f $image.Length)"
exit /b %errorlevel%
