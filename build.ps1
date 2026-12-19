# Сборка YouTubeDownloader.exe из исходников (Rust, release).
# Запуск:  powershell -ExecutionPolicy Bypass -File build.ps1
# Требуется установленный Rust (rustup): https://rustup.rs
$ErrorActionPreference = 'Stop'
$proj = Split-Path -Parent $MyInvocation.MyCommand.Path

$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (-not (Test-Path -LiteralPath $cargo)) { $cargo = 'cargo' }

# Для GNU-тулчейна Rust нужен рабочий dlltool/as (WinLibs). Если он установлен
# локально в %LOCALAPPDATA%\winlibs\mingw64\bin — добавляем его в PATH.
$winlibs = Join-Path $env:LOCALAPPDATA 'winlibs\mingw64\bin'
if (Test-Path -LiteralPath $winlibs) { $env:PATH = "$winlibs;$env:PATH" }

# Сборка во временную папку, чтобы не раздувать папку проекта (и OneDrive).
$targetDir = Join-Path $env:LOCALAPPDATA 'youtube-downloader-target'

& $cargo build --release --manifest-path (Join-Path $proj 'Cargo.toml') --target-dir $targetDir
if ($LASTEXITCODE -ne 0) { throw "Сборка не удалась (код выхода $LASTEXITCODE)" }

Copy-Item -LiteralPath (Join-Path $targetDir 'release\youtube-downloader.exe') -Destination (Join-Path $proj 'YouTubeDownloader.exe') -Force
Write-Host 'Готово: YouTubeDownloader.exe обновлён.'
