@echo off
title DisCAM - Launcher
cd /d "%~dp0"

echo ==================================================
echo   Iniciando DisCAM (Servidor Web + Agente WASAPI)
echo ==================================================
echo.

taskkill /F /IM DisCAM.AudioAgent.exe >nul 2>&1

echo [1/3] Atualizando DisCAM Audio Agent...
dotnet build audio-agent\DisCAM.AudioAgent.csproj -c Release -p:RestoreConfigFile=audio-agent\NuGet.Config --nologo -v q
if errorlevel 1 (
    if not exist "audio-agent\bin\Release\net10.0\DisCAM.AudioAgent.exe" (
        echo [ERRO] Falha ao compilar o Agente de Audio. Verifique se o .NET SDK esta instalado.
        pause
        exit /b 1
    )
)

echo [2/3] Iniciando Agente de Audio Windows ^(Filtro do Discord^)...
start "DisCAM Audio Agent (Filtro Discord)" "%~dp0audio-agent\bin\Release\net10.0\DisCAM.AudioAgent.exe"

echo [3/3] Iniciando Servidor Web DisCAM na porta 3000...
echo.
echo   IMPORTANTE NO PC: Abra http://localhost:3000 no navegador do PC para transmitir!
echo   NO CELULAR/IPHONE: Use o link https://...trycloudflare.com do start-tunnel.bat
echo.

node server\server.js
pause
