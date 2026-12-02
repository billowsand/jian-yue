param([ValidateSet('check','test','build','release','fmt','clippy')][string]$Task='release',[string]$Target='')
$ErrorActionPreference='Stop'
# PowerShell 7.3+ 会把原生程序写到 stderr 的警告当成错误；cargo 的警告不应中断构建。
if (Test-Path variable:PSNativeCommandUseErrorActionPreference) {
    $PSNativeCommandUseErrorActionPreference = $false
}
$projectRoot=Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    if (Test-Path -LiteralPath "$projectRoot\tools\cargo\bin\cargo.exe") {
        $env:RUSTUP_HOME="$projectRoot\tools\rustup"
        $env:CARGO_HOME="$projectRoot\tools\cargo"
        $cargo="$projectRoot\tools\cargo\bin\cargo.exe"
        $env:PATH="$projectRoot\tools\cargo\bin;$env:PATH"
        if (Test-Path -LiteralPath "$projectRoot\tools\mingw64\bin\gcc.exe") {
            $env:PATH="$projectRoot\tools\mingw64\bin;$env:PATH"
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$projectRoot\tools\mingw64\bin\gcc.exe"
        }
    } else { $cargo='cargo' }
    $cargoArgs=switch($Task) {
        'release' { @('build','--release','--locked') }
        'test' { @('test','--locked') }
        'fmt' { @('fmt','--all','--','--check') }
        'clippy' { @('clippy','--all-targets','--locked','--','-D','warnings') }
        default { @($Task,'--locked') }
    }
    if ($Target -and $Task -notin @('fmt','clippy')) { $cargoArgs+=@('--target',$Target) }
    # Windows PowerShell 5.1 在 ErrorActionPreference=Stop 时会把原生 stderr
    # 当成终止错误；cargo 的 warning 不应中断构建，退出码另行检查。
    $oldPreference=$ErrorActionPreference
    $ErrorActionPreference='Continue'
    try { & $cargo @cargoArgs } finally { $ErrorActionPreference=$oldPreference }
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed: $LASTEXITCODE" }
} finally { Pop-Location }
