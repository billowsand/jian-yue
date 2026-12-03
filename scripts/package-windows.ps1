#Requires -Version 5.1
<#
.SYNOPSIS
  编译简阅并生成 Windows 测试安装包（NSIS，按当前用户安装，无需管理员权限）。

.DESCRIPTION
  流程：
    1. 从 Cargo.toml 读取版本号，检查/安装对应的 Rust target。
    2. 以 release 配置编译（MSVC 目标默认静态链接 CRT，避免测试机缺 VC 运行库）。
    3. 收集 简阅.exe、README、LICENSE、docs、samples 到暂存目录。
    4. 调用 NSIS 生成安装包，并输出 SHA256 与构建信息。
  NSIS 未安装时会自动下载固定版本 3.13 并校验 SHA256，放在工程 tools 目录（已被 .gitignore 忽略）。

.PARAMETER Target
  Rust 目标三元组。默认当前主机目标；常见值：
    x86_64-pc-windows-msvc  （64 位，默认）
    i686-pc-windows-msvc    （32 位）
    aarch64-pc-windows-msvc （ARM64）

.PARAMETER Version
  覆盖 Cargo.toml 中的版本号，仅影响安装包文件名和显示版本。

.PARAMETER OutputDir
  安装包输出目录，默认 <工程根目录>\dist。

.PARAMETER SkipBuild
  跳过 cargo 编译，直接使用已有 release 产物打包。

.PARAMETER DynamicCrt
  MSVC 目标不静态链接 CRT（默认静态，产物可在未装 VC++ 运行库的测试机上运行）。

.PARAMETER NsisPath
  指定 makensis.exe 或 NSIS 根目录，跳过自动查找/下载。

.PARAMETER KeepStage
  保留 target\windows-package 下的暂存目录，便于检查安装内容。

.EXAMPLE
  .\scripts\package-windows.ps1

.EXAMPLE
  .\scripts\package-windows.ps1 -Target i686-pc-windows-msvc

.EXAMPLE
  .\scripts\package-windows.ps1 -SkipBuild -Version 0.3.0-test1
#>
[CmdletBinding()]
param(
    [string]$Target = '',
    [string]$Version = '',
    [string]$OutputDir = '',
    [switch]$SkipBuild,
    [switch]$DynamicCrt,
    [string]$NsisPath = '',
    [switch]$KeepStage
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

# Windows PowerShell 5.1 的默认 TLS 版本可能被服务器拒绝；下载 NSIS 前显式启用 TLS 1.2。
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
} catch {
    # 新版 PowerShell 可能不支持直接改写，忽略即可。
}

$ProjectRoot = Split-Path -Parent $PSScriptRoot
$NsisVersion = '3.13'
$NsisSha256 = 'BA63DFFC4410EE89193E1CB5A41989991BD77C61068DA17E3156D136B7B0B3D8'

function Get-Sha256 {
    param([Parameter(Mandatory = $true)][string]$Path)
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
}

function Ensure-Utf8Bom {
    param([Parameter(Mandatory = $true)][string]$Path)
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) {
        return
    }
    Write-Warning "NSIS 脚本缺少 UTF-8 BOM，正在补充：$Path"
    $text = [System.Text.Encoding]::UTF8.GetString($bytes)
    $utf8Bom = New-Object System.Text.UTF8Encoding($true)
    [System.IO.File]::WriteAllText($Path, $text, $utf8Bom)
}

function Test-Nsis3 {
    param([Parameter(Mandatory = $true)][string]$Exe)
    try {
        $version = & $Exe /VERSION 2>$null
        return ($LASTEXITCODE -eq 0 -and "$version" -match '^v3\.')
    } catch {
        return $false
    }
}

function Install-Nsis {
    $toolsDir = Join-Path $ProjectRoot 'tools'
    $installDir = Join-Path $toolsDir "nsis-$NsisVersion"
    $zipPath = Join-Path $toolsDir "nsis-$NsisVersion.zip"
    $extractDir = Join-Path $toolsDir "nsis-$NsisVersion-extract"

    if (-not (Test-Path -LiteralPath $toolsDir)) {
        New-Item -ItemType Directory -Path $toolsDir | Out-Null
    }

    if (-not (Test-Path -LiteralPath $zipPath) -or (Get-Sha256 -Path $zipPath) -ne $NsisSha256) {
        if (Test-Path -LiteralPath $zipPath) {
            Remove-Item -LiteralPath $zipPath -Force
        }
        $urls = @(
            "https://github.com/egoist/mygo/releases/download/nsis-$NsisVersion/nsis-$NsisVersion.zip",
            "https://downloads.sourceforge.net/project/nsis/NSIS%203/$NsisVersion/nsis-$NsisVersion.zip"
        )
        $partial = "$zipPath.partial"
        $downloaded = $false
        foreach ($url in $urls) {
            try {
                Write-Host "下载 NSIS $NsisVersion：$url"
                if (Test-Path -LiteralPath $partial) {
                    Remove-Item -LiteralPath $partial -Force
                }
                $oldProgress = $ProgressPreference
                $ProgressPreference = 'SilentlyContinue'
                try {
                    Invoke-WebRequest -Uri $url -OutFile $partial -UseBasicParsing -TimeoutSec 300
                } finally {
                    $ProgressPreference = $oldProgress
                }
                $actual = Get-Sha256 -Path $partial
                if ($actual -ne $NsisSha256) {
                    Write-Warning "下载内容 SHA256 不匹配，尝试下一个地址。实际：$actual"
                    Remove-Item -LiteralPath $partial -Force
                    continue
                }
                Move-Item -LiteralPath $partial -Destination $zipPath -Force
                $downloaded = $true
                break
            } catch {
                Write-Warning "下载失败：$($_.Exception.Message)"
                if (Test-Path -LiteralPath $partial) {
                    Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
                }
            }
        }
        if (-not $downloaded) {
            throw "无法下载并校验 NSIS $NsisVersion。请手动安装 NSIS 3，或下载官方 zip 放到 $zipPath，再重新运行；也可用 -NsisPath 指定 makensis.exe。"
        }
    }

    if (Test-Path -LiteralPath $extractDir) {
        Remove-Item -LiteralPath $extractDir -Recurse -Force
    }
    Write-Host "解压 NSIS $NsisVersion ..."
    Expand-Archive -LiteralPath $zipPath -DestinationPath $extractDir -Force

    $source = $extractDir
    $entries = @(Get-ChildItem -LiteralPath $extractDir -Force)
    if ($entries.Count -eq 1 -and $entries[0].PSIsContainer -and (Test-Path -LiteralPath (Join-Path $entries[0].FullName 'Bin\makensis.exe'))) {
        $source = $entries[0].FullName
    }

    if (Test-Path -LiteralPath $installDir) {
        Remove-Item -LiteralPath $installDir -Recurse -Force
    }
    Move-Item -LiteralPath $source -Destination $installDir
    Remove-Item -LiteralPath $extractDir -Recurse -Force -ErrorAction SilentlyContinue

    $makensis = Join-Path $installDir 'Bin\makensis.exe'
    if (-not (Test-Path -LiteralPath $makensis)) {
        throw "NSIS 解压后未找到 makensis.exe：$makensis"
    }
    return $makensis
}

function Resolve-Nsis {
    param([string]$ExplicitPath)
    if ($ExplicitPath) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Container) {
            $candidate = Join-Path $ExplicitPath 'Bin\makensis.exe'
        } else {
            $candidate = $ExplicitPath
        }
        if (-not (Test-Path -LiteralPath $candidate)) {
            throw "找不到 makensis.exe：$candidate"
        }
        return (Resolve-Path -LiteralPath $candidate).Path
    }

    $local = Join-Path $ProjectRoot "tools\nsis-$NsisVersion\Bin\makensis.exe"
    if (Test-Path -LiteralPath $local) {
        return $local
    }

    $command = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($command -and (Test-Nsis3 -Exe $command.Source)) {
        Write-Host "使用 PATH 中的 NSIS：$($command.Source)"
        return $command.Source
    }

    return (Install-Nsis)
}

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Command,
        [Parameter(Mandatory = $true)][string]$ErrorMessage
    )
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$ErrorMessage（退出码 $LASTEXITCODE）"
    }
}

# ------------------------------- 基本参数 -------------------------------
Push-Location $ProjectRoot
try {
    # 与 scripts/build.ps1 一致：工程内准备了独立 Rust 工具链时优先使用。
    $localCargoBin = Join-Path $ProjectRoot 'tools\cargo\bin'
    if (Test-Path -LiteralPath (Join-Path $localCargoBin 'cargo.exe')) {
        $env:RUSTUP_HOME = Join-Path $ProjectRoot 'tools\rustup'
        $env:CARGO_HOME = Join-Path $ProjectRoot 'tools\cargo'
        $env:PATH = "$localCargoBin;$env:PATH"
    }

    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "未找到 cargo。请安装 Rust toolchain，或先准备工程 tools\cargo 工具链。"
    }
    if (-not (Get-Command rustc -ErrorAction SilentlyContinue)) {
        throw "未找到 rustc。请安装 Rust toolchain。"
    }

    $hostTriple = (& rustc -vV | Where-Object { $_ -like 'host:*' } | Select-Object -First 1)
    if (-not $hostTriple) {
        throw "无法从 rustc -vV 获取 host target。"
    }
    $hostTriple = $hostTriple.Substring(5).Trim()

    if (-not $Target) {
        $Target = $hostTriple
    }
    if ($Target -notmatch '-(windows)-(msvc|gnu|gnullvm)$') {
        throw "本脚本只打包 Windows 目标，收到：$Target"
    }

    $arch = switch -Regex ($Target) {
        '^x86_64-' { 'x64'; break }
        '^i686-' { 'x86'; break }
        '^aarch64-' { 'arm64'; break }
        default { throw "暂不支持的 Windows 架构目标：$Target" }
    }

    if (-not $Version) {
        $cargoToml = Get-Content -LiteralPath (Join-Path $ProjectRoot 'Cargo.toml') -Raw
        $match = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
        if (-not $match.Success) {
            throw "无法从 Cargo.toml 读取版本号。"
        }
        $Version = $match.Groups[1].Value
    }
    if ($Version -notmatch '^(?<numeric>\d+\.\d+\.\d+)(?:[-+].*)?$') {
        throw "版本号必须形如 0.3.0 或 0.3.0-beta1，收到：$Version"
    }
    $viVersion = "$($Matches['numeric']).0"

    if (-not $OutputDir) {
        $OutputDir = Join-Path $ProjectRoot 'dist'
    } elseif (-not [System.IO.Path]::IsPathRooted($OutputDir)) {
        $OutputDir = Join-Path (Get-Location).Path $OutputDir
    }
    if (-not (Test-Path -LiteralPath $OutputDir)) {
        New-Item -ItemType Directory -Path $OutputDir | Out-Null
    }

    $useExplicitTarget = $Target -ne $hostTriple
    if ($useExplicitTarget) {
        $rustup = Join-Path $ProjectRoot 'tools\cargo\bin\rustup.exe'
        if (-not (Test-Path -LiteralPath $rustup)) {
            $rustupCommand = Get-Command rustup.exe -ErrorAction SilentlyContinue
            if (-not $rustupCommand) {
                throw "目标 $Target 不是当前主机目标，且找不到 rustup，无法安装该 target。"
            }
            $rustup = $rustupCommand.Source
        }
        $installedTargets = @(& $rustup target list --installed)
        if ($installedTargets -notcontains $Target) {
            Write-Host "安装 Rust target：$Target"
            Invoke-Checked -Command { & $rustup target add $Target } -ErrorMessage "rustup target add $Target 失败"
        }
    }

    # ------------------------------- 编译 -------------------------------
    $useStaticCrt = ($Target -like '*-windows-msvc') -and (-not $DynamicCrt)
    if (-not $SkipBuild) {
        $buildScript = Join-Path $PSScriptRoot 'build.ps1'
        if (-not (Test-Path -LiteralPath $buildScript)) {
            throw "找不到构建脚本：$buildScript"
        }
        $oldRustFlags = $env:RUSTFLAGS
        try {
            if ($useStaticCrt) {
                $crtFlag = '-C target-feature=+crt-static'
                if (-not $env:RUSTFLAGS) {
                    $env:RUSTFLAGS = $crtFlag
                } elseif ($env:RUSTFLAGS -notmatch 'crt-static') {
                    $env:RUSTFLAGS = "$($env:RUSTFLAGS) $crtFlag"
                }
            }
            Write-Host "编译简阅 $Version（$Target，$(if ($useStaticCrt) { '静态 CRT' } else { '动态 CRT' })）..."
            if ($useExplicitTarget) {
                Invoke-Checked -Command { & $buildScript -Task release -Target $Target } -ErrorMessage 'cargo 编译失败'
            } else {
                Invoke-Checked -Command { & $buildScript -Task release } -ErrorMessage 'cargo 编译失败'
            }
        } finally {
            $env:RUSTFLAGS = $oldRustFlags
        }
    }

    $exePath = if ($useExplicitTarget) {
        Join-Path $ProjectRoot "target\$Target\release\jian-yue.exe"
    } else {
        Join-Path $ProjectRoot 'target\release\jian-yue.exe'
    }
    if (-not (Test-Path -LiteralPath $exePath)) {
        throw "找不到编译产物：$exePath。去掉 -SkipBuild 后重试。"
    }

    # ------------------------------- 收集安装内容 -------------------------------
    $stageRoot = Join-Path $ProjectRoot "target\windows-package\jian-yue-$Version-windows-$arch"
    if (Test-Path -LiteralPath $stageRoot) {
        Remove-Item -LiteralPath $stageRoot -Recurse -Force
    }
    $docsStage = Join-Path $stageRoot 'docs'
    New-Item -ItemType Directory -Path $docsStage -Force | Out-Null

    Copy-Item -LiteralPath $exePath -Destination (Join-Path $stageRoot 'jian-yue.exe')
    Copy-Item -LiteralPath (Join-Path $ProjectRoot 'README.md') -Destination $stageRoot
    Copy-Item -LiteralPath (Join-Path $ProjectRoot 'LICENSE') -Destination $stageRoot

    Get-ChildItem -LiteralPath (Join-Path $ProjectRoot 'docs') -File |
        Where-Object { $_.Extension -in @('.md', '.png') } |
        ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $docsStage }

    $samplesSource = Join-Path $ProjectRoot 'samples'
    foreach ($requiredSample in @('demo.ofd', 'demo.pdf')) {
        if (-not (Test-Path -LiteralPath (Join-Path $samplesSource $requiredSample))) {
            throw "缺少示例文件：samples\$requiredSample"
        }
    }
    Copy-Item -LiteralPath $samplesSource -Destination $stageRoot -Recurse

    $payloadBytes = (Get-ChildItem -LiteralPath $stageRoot -Recurse -File | Measure-Object -Property Length -Sum).Sum
    Write-Host ("暂存安装内容：{0:N1} MiB" -f ($payloadBytes / 1MB))

    # ------------------------------- 生成安装包 -------------------------------
    $nsiPath = Join-Path $ProjectRoot 'packaging\windows\jian-yue.nsi'
    if (-not (Test-Path -LiteralPath $nsiPath)) {
        throw "找不到 NSIS 脚本：$nsiPath"
    }
    Ensure-Utf8Bom -Path $nsiPath

    $makensis = Resolve-Nsis -ExplicitPath $NsisPath
    $installerPath = Join-Path $OutputDir "jian-yue-$Version-windows-$arch-setup.exe"
    if (Test-Path -LiteralPath $installerPath) {
        Remove-Item -LiteralPath $installerPath -Force
    }

    Write-Host "生成安装包：$installerPath"
    $defines = @(
        "/DVERSION=$Version",
        "/DVI_VERSION=$viVersion",
        "/DSTAGE_DIR=$stageRoot",
        "/DPROJECT_ROOT=$ProjectRoot",
        "/DOUTFILE=$installerPath"
    )
    & $makensis /V2 @defines $nsiPath
    if ($LASTEXITCODE -ne 0) {
        throw "NSIS 编译失败（退出码 $LASTEXITCODE）。"
    }
    if (-not (Test-Path -LiteralPath $installerPath)) {
        throw "NSIS 报告成功，但未找到安装包：$installerPath"
    }

    $installer = Get-Item -LiteralPath $installerPath
    if ($installer.Length -lt 1MB) {
        throw "安装包体积异常（$($installer.Length) 字节），可能未正确打包。"
    }
    $sha256 = Get-Sha256 -Path $installerPath
    $shaFile = "$installerPath.sha256"
    "$sha256  $($installer.Name)" | Set-Content -LiteralPath $shaFile -Encoding Ascii

    $gitCommit = ''
    if (Get-Command git.exe -ErrorAction SilentlyContinue) {
        # 标记未提交改动，避免测试包被误认为完全对应某个提交。
        $gitCommit = (& git.exe -C $ProjectRoot describe --always --dirty 2>$null)
        if ($LASTEXITCODE -ne 0) {
            $gitCommit = ''
        }
    }
    $nsisVersionText = (& $makensis /VERSION 2>$null)

    $buildInfo = @"
简阅 Windows 测试安装包
========================
版本:        $Version
目标:        $Target ($arch)
编译配置:    release，$(if ($useStaticCrt) { '静态 CRT' } else { '动态 CRT' })
构建时间:    $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz')
Git 提交:    $(if ($gitCommit) { $gitCommit } else { 'unknown' })
NSIS:        $nsisVersionText
安装包:      $($installer.Name)
大小:        $([math]::Round($installer.Length / 1MB, 2)) MiB
SHA256:      $sha256
说明:        未签名测试构建。按当前用户安装，无需管理员权限。
"@
    $buildInfoPath = Join-Path $OutputDir 'BUILD-INFO.txt'
    Set-Content -LiteralPath $buildInfoPath -Value $buildInfo -Encoding UTF8

    if (-not $KeepStage) {
        Remove-Item -LiteralPath $stageRoot -Recurse -Force -ErrorAction SilentlyContinue
    }

    Write-Host ''
    Write-Host '安装包已生成：' -ForegroundColor Green
    Write-Host "  $installerPath"
    Write-Host ("  大小   : {0:N2} MiB" -f ($installer.Length / 1MB))
    Write-Host "  SHA256 : $sha256"
    Write-Host "  校验   : $shaFile"
    Write-Host "  构建信息: $buildInfoPath"
    Write-Host ''
    Write-Host '双击安装包即可测试；静默安装示例（路径不要加引号，/D 必须最后）：'
    Write-Host "  & '$installerPath' /S '/D=$env:LOCALAPPDATA\Programs\JianYue'"
} finally {
    Pop-Location
}
