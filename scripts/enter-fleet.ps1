# Session configuration only. Run from the checkout in a fresh PowerShell 7 process.
# See docs/agents/build-and-test.md for packaging and profiling.
#Requires -Version 7.0
#Requires -Modules CargoTools
param([ValidateRange(1, 256)][int]$Jobs)

$ErrorActionPreference = 'Stop'
if ($env:CARGO_BUILD_TARGET -or $env:RUSTUP_TOOLCHAIN -or $env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS -or
    $env:CARGO_BUILD_RUSTFLAGS -or $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS -or
    $env:CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS) {
    throw 'Use a native shell without target, toolchain or rustflags overrides. WinRust pins Rust and needs the static CRT.'
}

Push-Location (Split-Path $PSScriptRoot)
try {
    $machine = Get-MachineConfig
    $env:CARGO_HOME = $machine.CargoHome
    $env:RUSTUP_HOME = $machine.RustupHome
    $env:CARGOTOOLS_DISABLE_GLOBAL_RUSTFMT_SYNC = '1'
    Initialize-CargoEnv | Out-Null

    # The packaging scripts parse Cargo JSON and validate every executable under its own target.
    $env:CARGO_TARGET_DIR = $null
    $env:CARGO_BUILD_TARGET_DIR = $null
    $env:CARGO_INCREMENTAL = '0'
    if ($Jobs) { $env:CARGO_BUILD_JOBS = $Jobs }
    $bin = Join-Path $env:CARGO_HOME 'bin'
    $env:Path = "$bin;$env:Path"
    if ((Get-Command cargo).Source -ne (Join-Path $bin 'cargo.exe')) {
        throw 'A shell wrapper shadows the rustup Cargo proxy. Start pwsh -NoProfile.'
    }

    $sysroot = rustc --print sysroot
    if ($LASTEXITCODE) { throw 'Cannot resolve the pinned Rust toolchain.' }
    if ($env:CARGO_USE_LLD -eq '1' -and (Test-Path "$sysroot/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe")) {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = 'rust-lld'
    }
    if ($env:RUSTC_WRAPPER -eq 'sccache') { Start-SccacheServer | Out-Null }
    rustc -V
} finally {
    Pop-Location
}
