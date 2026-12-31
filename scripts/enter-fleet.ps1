# Session configuration only: build.ps1 applies it to each cargo call by itself. Run this by hand, from the checkout in a
# fresh PowerShell process, only for a shell in which you call cargo directly.
# See docs/agents/build-and-test.md for packaging and profiling.
#Requires -Version 5.1
#Requires -Modules CargoTools
# -HostCargoHome keeps the PC's own Cargo home, with its crates and its config.toml (fleet-check.ps1, which builds offline).
param([ValidateRange(1, 256)][int]$Jobs, [switch]$HostCargoHome)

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
    if ((Get-Command cargo -CommandType Application | Select-Object -First 1).Source -ne (Join-Path $bin 'cargo.exe')) {
        throw 'A shell wrapper shadows the rustup Cargo proxy. Start pwsh -NoProfile.'
    }

    $sysroot = rustc --print sysroot
    if ($LASTEXITCODE) { throw 'Cannot resolve the pinned Rust toolchain.' }
    # sccache puts the linker and every CARGO_ variable except CARGO_BUILD_* and CARGO_TARGET_DIR into the key of every crate.
    # One PC with another linker, or with a switch of CargoTools set differently, then never finds what the others built: 0 hits
    # in 4,033 lookups. So the linker is the same everywhere, and cargo sees only the variables that are its own.
    if (Test-Path "$sysroot/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe") {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = 'rust-lld'
    }
    if ($env:RUSTC_WRAPPER -eq 'sccache') { Start-SccacheServer | Out-Null }
    Get-ChildItem Env:CARGO_* | Where-Object Name -notmatch '^CARGO_(HOME|INCREMENTAL|(BUILD|TARGET|PROFILE|REGISTRY|REGISTRIES|NET|HTTP|TERM|UNSTABLE)_\w+)$' |
        ForEach-Object { Remove-Item "Env:$($_.Name)" }
    # A config.toml in the Cargo home outranks this repository: one PC had profile.release with panic = "abort", which the
    # search service must not have, and target rustflags that replaced the static CRT. So the crates get a home without one.
    if (-not $HostCargoHome) {
        $env:CARGO_HOME = Join-Path $env:LOCALAPPDATA 'WinRust-build\cargo-home'
        New-Item -ItemType Directory -Force $env:CARGO_HOME | Out-Null
        if (Test-Path "$env:CARGO_HOME\config*") { throw "$env:CARGO_HOME must not hold a Cargo configuration" }
        if ($env:SCCACHE_BASEDIRS) { $env:SCCACHE_BASEDIRS = "$env:CARGO_HOME;$(Split-Path $PSScriptRoot)" }
    }
    rustc -V
} finally {
    Pop-Location
}
