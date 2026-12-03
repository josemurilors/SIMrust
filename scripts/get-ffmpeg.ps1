# Baixa o FFmpeg (versão LGPL, DLLs separadas) para third_party\ffmpeg, usado para compilar e rodar.
# Build mensal do BtbN: os mensais ficam guardados por mais tempo que os diários.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # sem isso o download no Windows PowerShell 5.1 é muito lento
$nome = 'ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1'
$url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/$nome.zip"
$sha256 = '6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7'

$base = Join-Path (Split-Path $PSScriptRoot -Parent) 'third_party'
$destino = Join-Path $base 'ffmpeg'
if (Test-Path (Join-Path $destino 'include\libavcodec\avcodec.h')) { "FFmpeg já está em $destino"; return }

New-Item -ItemType Directory -Force (Join-Path $base 'download') | Out-Null
$zip = Join-Path $base "download\$nome.zip"
if (-not (Test-Path $zip)) { Invoke-WebRequest $url -OutFile $zip }
$conferido = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
if ($conferido -ne $sha256) { throw "O arquivo baixado não confere (SHA-256 $conferido). Apague $zip e tente de novo." }

Expand-Archive $zip -DestinationPath (Join-Path $base 'download\extraido') -Force
if (Test-Path $destino) { Remove-Item -Recurse -Force $destino }
Move-Item (Join-Path $base "download\extraido\$nome") $destino
"FFmpeg pronto em $destino"
