# The way to build WinRust and its tools. On a PC with CargoTools every compile goes through the network sccache.
#   .\build.ps1                         everything: plugins, payload\, installer (target\release\plugin-launcher.exe)
#   .\build.ps1 plugins                 only the plugins and payload\
#   .\build.ps1 check [-p topbar]       clippy (warnings are errors) and tests; also -DependenciesOnly, -Fleet -p <package>
#   .\build.ps1 cargo <arguments>       any cargo command, e.g. cargo test --locked -p topbar '--' --ignored
#                                       (quote the '--' when you type this in PowerShell, which drops a bare one)
#   .\build.ps1 cache                   is the network cache in use? Exit code 1: it is set up on this PC but not in use
# From Git Bash: ./build.sh with the same words. Close a running plugin-launcher.exe before a full build.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\scripts\build-env.ps1"
$task, $rest = if ($args.Count) { $args[0], @($args | Select-Object -Skip 1) } else { 'all', @() }
if ($task -notin 'all', 'plugins', 'check', 'cargo', 'cache') { throw "Unknown task '$task': all, plugins, check, cargo or cache" }

if ($task -eq 'cache') {
    if (-not (Get-Module -ListAvailable CargoTools)) { 'No CargoTools on this PC: plain cargo, no network cache.'; exit 0 }
    $s = Use-WinRustBuildEnv { Get-SccacheRemoteStatus }
    if (-not $s.Configured) { 'CargoTools has no network cache configured on this PC.'; exit 0 }
    $n = Get-WinRustNetworkCache
    "Network cache: reachable $($s.StoreReachable), levels in use $($s.RunningServerLevels) of 2, $($n.Hits) hits and $($n.Misses) misses since the server started"
    exit [int](-not ($s.StoreReachable -and $s.RunningServerLevels -ge 2))
}

$before = Get-WinRustNetworkCache
$global:LASTEXITCODE = 0
switch ($task) {
    'all' { & "$PSScriptRoot\scripts\build-all.ps1" }
    'plugins' { & "$PSScriptRoot\scripts\build-plugins.ps1" }
    'cargo' { Invoke-WinRustCargo $rest }
    'check' {
        $options = @{} # by name: an array would pass -p and its package by position
        for ($i = 0; $i -lt $rest.Count; $i++) {
            switch -Regex ($rest[$i]) {
                '^-(p|Package)$' { $i++; $options.Package = $rest[$i] }
                '^-DependenciesOnly$' { $options.DependenciesOnly = $true }
                '^-Fleet$' { $options.Fleet = $true }
                default { throw "Unknown option '$($rest[$i])' for check" }
            }
        }
        & "$PSScriptRoot\scripts\check.ps1" @options
    }
}
$code = $LASTEXITCODE
$after = Get-WinRustNetworkCache
if ($before -and $after -and $after.Hits -ge $before.Hits) { # fewer: the server was restarted in between
    Write-Host "network cache: $($after.Hits - $before.Hits) crates reused, $($after.Misses - $before.Misses) not found (all builds on this PC meanwhile)"
}
exit $code
