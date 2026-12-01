@echo off
setlocal
title DisCAM - Tunel HTTPS para iPhone 8
cd /d "%~dp0"

echo ==================================================
echo   DisCAM - Link HTTPS gratuito para iPhone 8
echo ==================================================
echo.

set "CF_BIN="
if exist "%~dp0cloudflared.exe" set "CF_BIN=%~dp0cloudflared.exe"
if not defined CF_BIN (
    for /f "delims=" %%I in ('where cloudflared 2^>nul') do if not defined CF_BIN set "CF_BIN=%%I"
)
if not defined CF_BIN if exist "%ProgramFiles%\cloudflared\cloudflared.exe" set "CF_BIN=%ProgramFiles%\cloudflared\cloudflared.exe"
if not defined CF_BIN if exist "%ProgramFiles(x86)%\cloudflared\cloudflared.exe" set "CF_BIN=%ProgramFiles(x86)%\cloudflared\cloudflared.exe"
if not defined CF_BIN if exist "%LocalAppData%\Microsoft\WinGet\Links\cloudflared.exe" set "CF_BIN=%LocalAppData%\Microsoft\WinGet\Links\cloudflared.exe"

if not defined CF_BIN (
    echo [INFO] Baixando cloudflared oficial da Cloudflare para esta pasta ^(sem precisar de admin^)...
    powershell -NoProfile -ExecutionPolicy Bypass -Command "try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -Uri 'https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-amd64.exe' -OutFile '%~dp0cloudflared.exe' -UseBasicParsing } catch { Write-Error $_; exit 1 }"
    if exist "%~dp0cloudflared.exe" (
        set "CF_BIN=%~dp0cloudflared.exe"
        echo [OK] cloudflared baixado com sucesso!
        echo.
    ) else (
        echo [ERRO] Nao foi possivel baixar o cloudflared automaticamente.
        echo Tente instalar no PowerShell com: winget install --id Cloudflare.cloudflared
        echo.
        pause
        exit /b 1
    )
)

echo Gerando link HTTPS seguro apontando para http://localhost:3000 ...
echo.
echo QUANDO APARECER O LINK https://xxxxx.trycloudflare.com ABAIXO:
echo   1. Abra esse link no PC e clique em Compartilhar Tela
echo   2. Clique em Convidar e envie o link para abrir no Safari do iPhone 8
echo   3. Deixe esta janela aberta enquanto estiver transmitindo!
echo.
"%CF_BIN%" tunnel --url http://localhost:3000
pause
