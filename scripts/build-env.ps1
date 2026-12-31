# The one way these scripts call cargo: `Invoke-WinRustCargo @('test', '--locked', '-p', 'topbar')`. Dot-source this file.
# With CargoTools on the PC cargo runs in the session of enter-fleet.ps1, so it uses the network sccache and its keys match
# those of the other PCs. The settings hold for the call only: the caller's environment is not changed. Without CargoTools
# (GitHub's runners, contributors) it is plain cargo.

# $null removes the variable. SetEnvironmentVariable cannot: PowerShell hands it '' for $null, and the empty variable stays.
function Set-WinRustVariable([string]$Name, $Value) {
    if ($null -eq $Value) { Remove-Item "Env:$Name" -ErrorAction SilentlyContinue } else { [Environment]::SetEnvironmentVariable($Name, $Value) }
}

# The variables a cargo call needs here: name -> value, $null for one that must be hidden. Worked out once per process.
function Get-WinRustBuildEnv {
    if ($global:WinRustBuildEnv) { return $global:WinRustBuildEnv }
    $set = @{}
    if (Get-Module -ListAvailable CargoTools) {
        $before = @{}; Get-ChildItem Env: | ForEach-Object { $before[$_.Name] = $_.Value }
        try {
            & "$PSScriptRoot\enter-fleet.ps1" 6>$null | Out-Null
            $after = @{}; Get-ChildItem Env: | ForEach-Object { $after[$_.Name] = $_.Value }
            $cache = Get-SccacheRemoteStatus
            if ($cache.Configured -and (-not $cache.StoreReachable -or $cache.RunningServerLevels -lt 2)) {
                Write-Warning 'The network sccache is not in use: this build shares nothing with the other PCs. See: build.ps1 cache'
            }
        } finally {
            Get-ChildItem Env: | Where-Object { -not $before.ContainsKey($_.Name) } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
            foreach ($n in $before.Keys) { Set-WinRustVariable $n $before[$n] }
        }
        foreach ($n in $after.Keys) { if ($before[$n] -cne $after[$n]) { $set[$n] = $after[$n] } }
        foreach ($n in $before.Keys) { if (-not $after.ContainsKey($n)) { $set[$n] = $null } }
    }
    $global:WinRustBuildEnv = $set
    $set
}

# Runs a block with those variables and puts the caller's back.
function Use-WinRustBuildEnv([scriptblock]$Block) {
    $set = Get-WinRustBuildEnv
    $saved = @{}
    foreach ($n in $set.Keys) { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
    try {
        foreach ($n in $set.Keys) { Set-WinRustVariable $n $set[$n] }
        & $Block
    } finally {
        foreach ($n in $saved.Keys) { Set-WinRustVariable $n $saved[$n] }
    }
}

# An array, not loose arguments: PowerShell would keep the `--` before a test's own arguments for itself.
function Invoke-WinRustCargo([string[]]$CargoArgs) {
    Use-WinRustBuildEnv { & (Get-Command cargo -CommandType Application | Select-Object -First 1).Source @CargoArgs }
}

# Hits and misses of the network level since the cache server started; $null without one.
function Get-WinRustNetworkCache {
    Use-WinRustBuildEnv {
        if ($env:RUSTC_WRAPPER -ne 'sccache') { return }
        $text = (sccache --show-stats 2>$null) -join "`n"
        if ($text -match 'L1 \(.+?\) hits\s+(\d+)') {
            $hits = [long]$matches[1]
            if ($text -match 'L1 \(.+?\) misses\s+(\d+)') { [pscustomobject]@{ Hits = $hits; Misses = [long]$matches[1] } }
        }
    }
}
