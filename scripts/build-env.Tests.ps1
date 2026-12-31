# The one way to call cargo keeps its promises: the right variables for the call, nothing left behind, arguments and exit code intact.
# Without CargoTools, as on GitHub's runners: enter-fleet.ps1 and the cache status are replaced. Run: Invoke-Pester ./scripts/build-env.Tests.ps1
BeforeAll {
    # a copy, so a stand-in for enter-fleet.ps1 can lie beside it
    Copy-Item "$PSScriptRoot/build-env.ps1" $TestDrive
    Set-Content "$TestDrive/enter-fleet.ps1" @'
$env:CARGO_INCREMENTAL = '0'; $env:SCCACHE_BASEDIRS = 'D:\checkout'
Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue; Remove-Item Env:CARGO_USE_LLD -ErrorAction SilentlyContinue
'@
    # a cargo that prints what it was given and saw; `set` lists a variable that is there but empty, which %NAME% does not show
    Set-Content "$TestDrive/cargo.cmd" "@echo args:%*`r`n@echo lld:[%CARGO_USE_LLD%] dir:[%CARGO_TARGET_DIR%] base:[%SCCACHE_BASEDIRS%]`r`n@powershell -NoProfile -Command ""'names:' + ((Get-ChildItem Env:CARGO_*).Name -join ',')""`r`n@exit /b 7"
    function Get-SccacheRemoteStatus {}
    . "$TestDrive/build-env.ps1"
}
Describe 'Invoke-WinRustCargo' {
    BeforeEach {
        $script:saved = @{ Path = $env:Path; SCCACHE_BASEDIRS = $env:SCCACHE_BASEDIRS }
        Get-ChildItem Env:CARGO_* | ForEach-Object { $script:saved[$_.Name] = $_.Value; Remove-Item "Env:$($_.Name)" }
        Remove-Item Env:SCCACHE_BASEDIRS -ErrorAction SilentlyContinue
        $env:Path = "$TestDrive;$env:Path"; $env:CARGO_USE_LLD = '1'; $env:CARGO_TARGET_DIR = 'X:\shared'
        $global:WinRustBuildEnv = $null
        Mock Get-Command { [pscustomobject]@{ Source = "$TestDrive\cargo.cmd" } } -ParameterFilter { $Name -eq 'cargo' }
    }
    AfterEach {
        Get-ChildItem Env:CARGO_* | ForEach-Object { Remove-Item "Env:$($_.Name)" }
        foreach ($n in $script:saved.Keys) { if ($script:saved[$n]) { Set-Item "Env:$n" $script:saved[$n] } }
        $global:WinRustBuildEnv = $null
    }

    It 'hides the switches that split the cache keys, for the call only' {
        Mock Get-Module { @{ Name = 'CargoTools' } }
        Mock Get-SccacheRemoteStatus { [pscustomobject]@{ Configured = $true; StoreReachable = $true; RunningServerLevels = 2 } }
        $out = Invoke-WinRustCargo @('test', '-p', 'topbar', '--', '--ignored')
        $LASTEXITCODE | Should -Be 7
        $out[0] | Should -Be 'args:test -p topbar -- --ignored'
        $out[1].Trim() | Should -Be 'lld:[] dir:[] base:[D:\checkout]'
        # sccache puts the names into its keys as well: a blanked variable split them as much as a set one
        $out[2] | Should -Be 'names:CARGO_INCREMENTAL'
        Test-Path Env:SCCACHE_BASEDIRS | Should -BeFalse
        Test-Path Env:CARGO_INCREMENTAL | Should -BeFalse
        $env:CARGO_USE_LLD | Should -Be '1'
        $env:CARGO_TARGET_DIR | Should -Be 'X:\shared'
    }
    It 'warns when the network cache is set up but not in use' {
        Mock Get-Module { @{ Name = 'CargoTools' } }
        Mock Get-SccacheRemoteStatus { [pscustomobject]@{ Configured = $true; StoreReachable = $true; RunningServerLevels = 1 } }
        Mock Write-Warning {}
        Invoke-WinRustCargo @('build') | Out-Null
        Invoke-WinRustCargo @('build') | Out-Null
        Should -Invoke Write-Warning -Times 1 -Exactly
    }
    It 'is plain cargo without CargoTools' {
        Mock Get-Module {}
        (Invoke-WinRustCargo @('build'))[1].Trim() | Should -Be 'lld:[1] dir:[X:\shared] base:[]'
    }
}
