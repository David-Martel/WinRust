# The one command that says whether a change is good: clippy (warnings are errors) and tests of both Cargo projects.
#   check.ps1              everything
#   check.ps1 -p topbar    only one workspace package
param([Alias('p')][string]$Package, [switch]$DependenciesOnly, [switch]$Fleet)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
. "$PSScriptRoot\build-env.ps1"
if ($Fleet) {
    if ($DependenciesOnly -or !$Package -or $PSVersionTable.PSVersion -lt [version]'7.4') {
        throw 'Use pwsh 7.4+ with -Fleet -p <package> alone. See docs/agents/build-and-test.md.'
    }
    Push-Location $root
    try {
        . "$PSScriptRoot/fleet-check.ps1"
        Invoke-WinRustFleetCheck $Package
    } finally { Pop-Location }
    return
}
# Protects shared dependency versions across Cargo.toml and plugins/rust-search/Cargo.toml.
# Detects missing crates, ambiguous versions and lockfile drift. Needs the pinned Cargo and both locks.
if (-not $Package -or $DependenciesOnly) {
    $prior = $null
    foreach ($dir in $root, "$root\plugins\rust-search") {
        Push-Location $dir
        try {
            $tree = Invoke-WinRustCargo @('tree', '--locked', '--workspace', '--depth', '0', '--prefix', 'none', '-i', 'sha2', '-i', 'zip')
            $versions = @($tree | Where-Object { $_ -match '^(sha2|zip) v' } | Sort-Object)
            if ($LASTEXITCODE -or $versions.Count -ne 2 -or $versions[0] -notlike 'sha2 v*' -or $versions[1] -notlike 'zip v*') {
                throw "Missing or ambiguous shared dependency in $dir"
            }
            if ($prior -and (Compare-Object $prior $versions)) { throw "Shared versions differ: $prior vs $versions" }
            $prior = $versions
        } finally { Pop-Location }
    }
    Write-Host "Shared dependencies: $prior"
    if ($DependenciesOnly) { return }
}
# the installer embeds the plugin exes (build.rs), so it cannot compile with an empty payload\
if (-not $Package -and -not (Test-Path "$root\payload\*.exe")) { & "$PSScriptRoot\build-plugins.ps1"; if ($LASTEXITCODE) { exit 1 } }

# assigned in each branch: an `if` used as a value unrolls `, @(..)`, and -p then ran in a folder named after the first
# letter of the path ("Cannot find path '...\D'")
if ($Package) { $runs = , @($root, @('-p', $Package)) } else {
    $runs = @($root, @('--workspace')), @("$root\plugins\rust-search", @())
}
foreach ($r in $runs) {
    Push-Location $r[0]
    $sel = $r[1]
    Invoke-WinRustCargo (@('clippy', '--locked') + $sel + @('--all-targets', '--', '-D', 'warnings')); $c = $LASTEXITCODE
    if (-not $c) { Invoke-WinRustCargo (@('test', '--locked') + $sel); $c = $LASTEXITCODE }
    Pop-Location
    if ($c) { Write-Host "check: FAILED in $($r[0])" -ForegroundColor Red; exit 1 }
}
Write-Host 'check: OK' -ForegroundColor Green
