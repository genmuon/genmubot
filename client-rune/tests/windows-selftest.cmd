@echo off
rem Double-click: runs the Genmubot Windows self-test next to this file.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Genmubot-selftest.ps1"
pause
