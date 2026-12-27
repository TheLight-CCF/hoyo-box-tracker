<#
.SYNOPSIS
    构建发布用的安装版与便携版，输出到 dist-release/。

.DESCRIPTION
    需要 Tauri 命令行工具：cargo install tauri-cli --version "^2" --locked
    首次运行时 Tauri 会下载 NSIS，缓存在 %LOCALAPPDATA%\tauri，不会写入项目目录。

    便携版只包含下方 $contents 列出的文件，不会带上 data/、.env 等本机数据。
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

$root = Split-Path -Parent $PSScriptRoot
$targetDir = Join-Path $root 'target'
$outputDir = Join-Path $root 'dist-release'

function Get-ReleaseVersion {
    $manifest = Get-Content (Join-Path $root 'Cargo.toml') -Raw -Encoding UTF8
    if ($manifest -notmatch '(?ms)^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"') {
        throw 'Cargo.toml 的 [workspace.package] 中没有 version'
    }
    $version = $Matches[1]
    # tauri.conf.json 中的 version 是可选的，填写后会取代 Cargo.toml 的版本号。
    $override = $tauriConfig.PSObject.Properties['version']
    if ($override -and $override.Value -ne $version) {
        throw "版本号不一致：Cargo.toml 为 $version，tauri.conf.json 为 $($override.Value)"
    }
    $version
}

function Invoke-TauriBuild {
    # 编译器会把源文件的绝对路径写入程序，其中含有 Windows 用户名，因此替换为相对名称。
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $rustFlags = "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=hoyo-box-tracker"

    $saved = $env:CARGO_ENCODED_RUSTFLAGS, $env:CARGO_TARGET_DIR
    Push-Location $root
    try {
        # 参数以 0x1F 分隔，因此路径中可以有空格。
        $env:CARGO_ENCODED_RUSTFLAGS = $rustFlags -join [char]0x1F
        $env:CARGO_TARGET_DIR = $targetDir
        cargo tauri build --bundles nsis -- --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo tauri build 失败，退出码 $LASTEXITCODE" }
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS, $env:CARGO_TARGET_DIR = $saved
        Pop-Location
    }
}

function Assert-NoPersonalPath([string]$Path) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($Path))
    foreach ($personal in $env:USERPROFILE, $root) {
        foreach ($form in $personal, $personal.Replace('\', '/')) {
            if ($text.IndexOf($form, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                throw "$Path 中含有本机路径 $form，已停止打包"
            }
        }
    }
}

# $Contents 的键是压缩包内的文件名，值是源文件；值为 $null 时写入空文件。
function New-PortableZip([string]$Path, [Collections.IDictionary]$Contents) {
    if (Test-Path $Path) { Remove-Item $Path }
    $zip = [IO.Compression.ZipFile]::Open($Path, 'Create')
    try {
        foreach ($name in $Contents.Keys) {
            if ($null -eq $Contents[$name]) {
                [void]$zip.CreateEntry($name)
            }
            else {
                [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $Contents[$name], $name, 'Optimal')
            }
        }
    }
    finally {
        $zip.Dispose()
    }
}

if (-not (Get-Command cargo-tauri -ErrorAction SilentlyContinue)) {
    throw '未安装 Tauri 命令行工具，请先运行：cargo install tauri-cli --version "^2" --locked'
}

$tauriConfig = Get-Content (Join-Path $root 'src-tauri/tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$version = Get-ReleaseVersion
$exe = Join-Path $targetDir 'release/hoyo-box-tracker.exe'
$installer = Join-Path $targetDir "release/bundle/nsis/$($tauriConfig.productName)_${version}_x64-setup.exe"

# 删除上次的安装包，避免构建异常时误用旧文件。
if (Test-Path $installer) { Remove-Item $installer }
Invoke-TauriBuild
Assert-NoPersonalPath $exe

$contents = [ordered]@{
    'hoyo-box-tracker.exe' = $exe
    '.portable'            = $null
    'README.md'            = Join-Path $root 'README.md'
}
$baseName = "hoyo-box-tracker-v$version-windows-x64"
$portableZip = Join-Path $outputDir "$baseName-portable.zip"
$setupExe = Join-Path $outputDir "$baseName-setup.exe"

[void](New-Item -ItemType Directory -Force $outputDir)
New-PortableZip $portableZip $contents
Copy-Item $installer $setupExe

$artifacts = Get-Item -LiteralPath $portableZip, $setupExe | ForEach-Object {
    [pscustomobject]@{
        Name   = $_.Name
        SizeMB = [math]::Round($_.Length / 1MB, 2)
        SHA256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}
$lines = $artifacts | ForEach-Object { "$($_.SHA256)  $($_.Name)" }
[IO.File]::WriteAllText((Join-Path $outputDir 'SHA256SUMS.txt'), ($lines -join "`n") + "`n", [Text.Encoding]::ASCII)
$artifacts | Format-List
