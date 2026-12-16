@echo off
setlocal
rem Side-by-side only. Calling from any working directory is supported.
start "" /wait "%~dp0Shell.exe" --session-preview
exit /b %errorlevel%
