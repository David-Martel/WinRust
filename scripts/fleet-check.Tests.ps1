# Run with Invoke-Pester ./scripts/fleet-check.Tests.ps1 on PowerShell 7.
BeforeAll {
    . "$PSScriptRoot/fleet-check.ps1"
    function New-QuietSample {
        @{ Hostname='builder'; Cpu=20; Available=24; Commit=31; Disk=40; Busy=0; Tickets=0 }
    }
}

Describe 'WinRust package check placement' {
    # Protects busy hosts from setup cost. Detects premature imports or admission on a partial sample.
    # Needs mocked processes and module loading. Breadcrumb: scripts/fleet-check.ps1 Get-WinRustLoad.
    It 'rejects a busy host before setup and still requires setup on a quiet host' {
        Mock Import-Module { throw 'full probe required' } -ParameterFilter { $Name -contains 'CargoTools' }
        Mock Get-Process { 'runner' } -ParameterFilter { $Name -contains 'Runner.Worker' }
        $sample = Get-WinRustLoad
        $sample.Busy | Should -Be 1
        $sample.Hostname | Should -Be ([Environment]::MachineName)
        Test-WinRustCapacity $sample $sample.Hostname 10 | Should -BeFalse
        Should -Invoke Import-Module -Times 0 -Exactly -ParameterFilter { $Name -contains 'CargoTools' }
        Mock Get-Process {} -ParameterFilter { $Name -contains 'Runner.Worker' }
        { Get-WinRustLoad } | Should -Throw '*full probe required*'
    }

    # Protects interactive workers. Detects unsafe admission or a gate that always rejects.
    # Needs only PowerShell. Breadcrumb: scripts/fleet-check.ps1 Test-WinRustCapacity.
    It 'requires matching identity, complete counters and room for the configured reserve' {
        $s = New-QuietSample
        Test-WinRustCapacity $s builder 24 | Should -BeTrue
        Test-WinRustCapacity $s other 24 | Should -BeFalse
        foreach ($pair in @(@('Cpu',51),@('Busy',1),@('Tickets',1),@('Available',23),@('Disk',9),@('Commit',25))) {
            $bad = $s.Clone()
            $bad[$pair[0]] = $pair[1]
            Test-WinRustCapacity $bad builder 24 | Should -BeFalse
        }
        foreach ($key in $s.Keys) {
            $bad = $s.Clone()
            $bad.Remove($key)
            Test-WinRustCapacity $bad builder 10 | Should -BeFalse
        }
    }

    # Protects the SSH destination and input contract. Detects malformed aliases or missing reserves.
    # Needs no network. Breadcrumb: scripts/fleet-check.ps1 ConvertTo-WinRustWorker.
    It 'accepts only explicit aliases and bounded numeric memory requirements' {
        (ConvertTo-WinRustWorker 'fast-usb=builder,12').Alias | Should -Be 'fast-usb'
        foreach ($entry in '-bad=builder,12','fast=builder,0','fast=builder','fast=builder,10 rest','fast=bad;cmd,12') {
            { ConvertTo-WinRustWorker $entry } | Should -Throw
        }
    }

    # Protects existing work. Detects probes of this computer and needless probes after selection.
    # Needs mocked probes. Breadcrumb: scripts/fleet-check.ps1 Find-WinRustWorker.
    It 'passes a busy worker, preserves preference and defers if nobody qualifies' {
        Mock Read-WinRustWorker {
            $s = New-QuietSample
            if ($Worker.Alias -eq 'busy') { $s.Tickets = 1 }
            if ($Worker.Alias -eq 'offline') { throw 'unavailable' }
            $s
        }
        $pool = @('offline=builder,10','busy=builder,10','ready=builder,10','later=builder,10')
        (Find-WinRustWorker $pool).Alias | Should -Be 'ready'
        Find-WinRustWorker @("self=$([Environment]::MachineName),10") | Should -BeNullOrEmpty
        Should -Invoke Read-WinRustWorker -Exactly -Times 0 -ParameterFilter { $Worker.Alias -eq 'self' }
        Find-WinRustWorker $pool[0..1] | Should -BeNullOrEmpty
        Should -Invoke Read-WinRustWorker -Exactly -Times 0 -ParameterFilter { $Worker.Alias -eq 'later' }
    }
}

Describe 'Committed source dispatch' {
    BeforeEach {
        Mock Get-WinRustCommit { 'a' * 40 }
        Mock Get-WinRustPool { 'ready=builder,10' }
        Mock Find-WinRustWorker { ConvertTo-WinRustWorker 'ready=builder,10' }
        Mock New-WinRustArchive { 'b' * 64 }
        Mock Invoke-WinRustTransport {}
        Mock Invoke-WinRustSsh { throw 'lost reply' }
    }

    # Protects callers from a false green or double build. Detects a retry after an ambiguous exit.
    # Needs only mocked transfers. Breadcrumb: scripts/fleet-check.ps1 Invoke-WinRustFleetCheck.
    It 'requires the exact final receipt and never resubmits the job' {
        { Invoke-WinRustFleetCheck sample } | Should -Throw '*lost reply*'
        Should -Invoke Invoke-WinRustTransport -Times 1 -Exactly
        Should -Invoke Invoke-WinRustSsh -Times 1 -Exactly
        Mock Invoke-WinRustSsh { "PASS old old" }
        { Invoke-WinRustFleetCheck sample } | Should -Throw '*receipt*'
        Mock Invoke-WinRustSsh { "PASS $job $hash" + [Environment]::NewLine + 'unexpected' }
        { Invoke-WinRustFleetCheck sample } | Should -Throw '*receipt*'
        Mock Invoke-WinRustSsh { "PASS $job $hash" }
        Invoke-WinRustFleetCheck sample | Should -Match '^PASS winrust-'
    }

    # Protects an interactive machine. Detects work starting when the pool is unavailable.
    # Needs mocked placement. Breadcrumb: scripts/fleet-check.ps1 Invoke-WinRustFleetCheck.
    It 'stops before staging on deferral or invalid package input' {
        Mock Find-WinRustWorker { $null }
        { Invoke-WinRustFleetCheck sample } | Should -Throw '*Deferred*'
        { Invoke-WinRustFleetCheck '--workspace' } | Should -Throw '*one workspace*'
        Should -Invoke New-WinRustArchive -Times 0 -Exactly
        Should -Invoke Invoke-WinRustTransport -Times 0 -Exactly
    }
}

Describe 'Disposable snapshot' {
    # Protects generated work. Detects cleanup of modified files even when lengths match.
    # Needs a temporary ZIP. Breadcrumb: scripts/fleet-check.ps1 Remove-WinRustInputs.
    It 'preserves modifications and retires an unchanged snapshot' {
        $src = Join-Path $TestDrive src
        $archive = Join-Path $TestDrive sample.zip
        $null = New-Item $src -ItemType Directory
        $file = Join-Path $src lib.rs
        [IO.File]::WriteAllText($file,'original')
        [IO.Compression.ZipFile]::CreateFromDirectory($src,$archive)
        [IO.File]::WriteAllText($file,'modified')
        { Remove-WinRustInputs $src $archive } | Should -Throw '*changed*'
        [IO.File]::ReadAllText($file) | Should -Be 'modified'
        [IO.File]::WriteAllText($file,'original')
        Remove-WinRustInputs $src $archive
        Test-Path $src | Should -BeFalse
    }
}
