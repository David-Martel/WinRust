# PowerShell 7 helpers for check.ps1 -Fleet. See docs/agents/build-and-test.md.
# Operator-owned SSH destinations live only in the local Git configuration.
function ConvertTo-WinRustWorker([string]$Entry) {
    if ($Entry -cnotmatch '\A([A-Za-z0-9][A-Za-z0-9._-]*)=([A-Za-z0-9][A-Za-z0-9-]*),([1-9][0-9]{1,3})\z') {
        throw 'Expected winrust.worker = SSH-alias=computer-name,minimum-free-GiB (10 or more)'
    }
    [pscustomobject]@{ Alias=$Matches[1]; Hostname=$Matches[2]; Minimum=[int]$Matches[3] }
}

function Test-WinRustCapacity($Sample, $Expected, $Minimum) {
    foreach ($key in 'Available','Commit','Disk','Cpu','Busy','Tickets') {
        if ($Sample[$key] -isnot [int] -and $Sample[$key] -isnot [long]) { return $false }
    }
    return ($Sample.Hostname -eq $Expected -and $Sample.Cpu -ge 0 -and $Sample.Cpu -le 50 -and
        $Sample.Available -ge $Minimum -and $Sample.Commit -ge ($Minimum + 2) -and
        $Sample.Disk -ge 10 -and $Sample.Busy -eq 0 -and $Sample.Tickets -eq 0)
}

# The queue status command can prune tickets. Count them without modifying them.
function Get-WinRustLoad {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    # A partial sample can only veto. Check again after setup in case another build started.
    $builders = 'cargo','rustc','cl','clang-cl','link','msbuild','cmake','ninja','Runner.Worker'
    $busy = @(Get-Process -Name $builders -ErrorAction SilentlyContinue).Count
    if ($busy) { return @{ Hostname = [Environment]::MachineName; Busy = $busy } }
    Import-Module CargoTools -MinimumVersion 0.9.2
    # Match CargoTools Resolve-CacheRoot. A missing primary falls back directly
    # to machine configuration. Keep this probe self-contained for SSH.
    $cache = if ($env:CARGOTOOLS_CACHE_ROOT) { $env:CARGOTOOLS_CACHE_ROOT } else { $env:PCAI_CACHE_ROOT }
    if ($cache -and ($cache -notmatch '^[a-z]:[\\/]' -or [Management.Automation.WildcardPattern]::ContainsWildcardCharacters($cache))) {
        throw 'Ambiguous cache root'
    }
    if (!$cache -or !(Test-Path -LiteralPath $cache)) { $cache = (Get-MachineConfig).CacheRoot }
    if ($cache -notmatch '^[a-z]:[\\/]') { throw 'Expected an absolute local cache root' }
    $queue = Join-Path $cache 'cargo-queue/tickets'
    if (!(Test-Path -LiteralPath $queue -PathType Container)) { throw 'Missing queue tickets directory' }
    $os = Get-CimInstance Win32_OperatingSystem
    $cpu = (Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average
    if ($null -eq $cpu -or !$os.FreePhysicalMemory -or !$os.FreeVirtualMemory) { throw 'Missing counters' }
    $disk = foreach ($path in $HOME,$cache) {
        [IO.DriveInfo]::new([IO.Path]::GetPathRoot($path)).AvailableFreeSpace
    }
    @{
        Hostname = [Environment]::MachineName
        Cpu = [int][math]::Ceiling($cpu)
        Available = [int][math]::Floor($os.FreePhysicalMemory / 1MB)
        Commit = [int][math]::Floor($os.FreeVirtualMemory / 1MB)
        Disk = [int][math]::Floor(($disk | Measure-Object -Minimum).Minimum / 1GB)
        Tickets = @(Get-ChildItem -LiteralPath $queue -File -Force).Count
        Busy = @(Get-Process -Name $builders -ErrorAction SilentlyContinue).Count
    }
}

# On timeout stop only the transport and leave the submitted job for reconciliation.
function Invoke-WinRustTransport($Tool, $Arguments, [int]$Seconds) {
    $info = [Diagnostics.ProcessStartInfo]::new((Get-Command "$Tool.exe" -CommandType Application | Select-Object -First 1).Source)
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    foreach ($a in @('-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','ConnectTimeout=8',
                      '-o','ServerAliveInterval=15','-o','ServerAliveCountMax=3') + $Arguments) {
        $info.ArgumentList.Add($a)
    }
    $proc = [Diagnostics.Process]::Start($info)
    try {
        $output = $proc.StandardOutput.ReadToEndAsync()
        if (!$proc.WaitForExit($Seconds * 1000)) {
            $proc.Kill()
            throw "$Tool timeout. Check worker state before retry."
        }
        if (!$output.Wait(5000)) { throw "$Tool output timeout. Check worker before retry." }
        $result = $output.GetAwaiter().GetResult()
        if ($proc.ExitCode) { throw "$Tool failed ($($proc.ExitCode)). $result" }
        $result.Trim()
    } finally { $proc.Dispose() }
}

function Invoke-WinRustSsh($Worker, $Code, $Seconds) {
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Code))
    Invoke-WinRustTransport ssh @($Worker.Alias, 'pwsh.exe','-NoProfile','-NonInteractive','-OutputFormat','Text','-EncodedCommand',$encoded) $Seconds
}

function Read-WinRustWorker($Worker) {
    $code = '& {' + (Get-Command Get-WinRustLoad).Definition + '} | ConvertTo-Json -Compress'
    $reply = Invoke-WinRustSsh $Worker $code 22
    $reply | ConvertFrom-Json -AsHashtable
}

function Find-WinRustWorker([string[]]$Entries) {
    $busyHosts = @{}
    foreach ($entry in $Entries) {
        $worker = ConvertTo-WinRustWorker $entry
        if ($worker.Hostname -eq [Environment]::MachineName -or $busyHosts[$worker.Hostname]) { continue }
        try {
            $sample = Read-WinRustWorker $worker
            if (Test-WinRustCapacity $sample $worker.Hostname $worker.Minimum) { return $worker }
            if ($sample.Hostname -is [string] -and $sample.Hostname -eq $worker.Hostname -and
                ($sample.Busy -is [int] -or $sample.Busy -is [long]) -and $sample.Busy -gt 0) {
                $busyHosts[$worker.Hostname] = $true
            }
            Write-Verbose "$($worker.Alias) busy or below reserve"
        } catch { Write-Warning "$($worker.Alias) unavailable. $_" }
    }
}

# Run only from a newly extracted archive, in the SSH child process.
function Invoke-WinRustPackage($Package, $Expected, $Minimum, $State, $Job) {
    $ErrorActionPreference = 'Stop'
    $lease = [IO.File]::Open("$State/worker.lock", 'OpenOrCreate', 'ReadWrite', 'None')
    try {
        [Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal'
        $env:CARGOTOOLS_MAX_ACTIVE_BUILDS = '1'
        $env:CARGOTOOLS_DISABLE_GLOBAL_RUSTFMT_SYNC = '1'
        $env:CARGOTOOLS_AUTO_FIX = '0'
        $env:CARGOTOOLS_SCCACHE_REMOTE_RESTART = 'idle'
        $env:CARGO_AUTO_COPY = '0'
        $env:CARGO_RAW = $env:CARGO_TIMINGS = '0'
        $env:CARGO_NET_OFFLINE = 'true'
        $env:CARGO_USE_NEXTEST = '0'
        $env:CARGO_BUILD_JOBS = $env:CMAKE_BUILD_PARALLEL_LEVEL = '2'
        $env:RUST_TEST_THREADS = $env:NEXTEST_TEST_THREADS = '2'
        Import-Module CargoTools -MinimumVersion 0.9.2
        $null = Test-BuildEnvironment -Detailed 6>&1
        & "$PSScriptRoot/enter-fleet.ps1" -Jobs 2 -HostCargoHome
        $target = "$State/target"
        $env:CARGO_TARGET_DIR = $target
        $common = @('--locked','--offline','-p',$Package,'-j','2','--target-dir',$target)
        foreach ($phase in 'clippy','test') {
            $sample = Get-WinRustLoad
            if (!(Test-WinRustCapacity $sample $Expected $Minimum)) {
                $reason = $sample | ConvertTo-Json -Compress
                throw "Deferred before $phase on $Expected. Worker no longer eligible. $reason"
            }
            $options = if ($phase -eq 'clippy') { @('--all-targets','--','-D','warnings') } else { @('--no-nextest') }
            $log = "$State/$Job-$phase.log"
            $timer = [Diagnostics.Stopwatch]::StartNew()
            try {
                Invoke-CargoWrapper -Command $phase -AdditionalArgs ($common + $options) *> $log
                if ($LASTEXITCODE) { throw "$phase failed ($LASTEXITCODE)" }
            } finally {
                "$phase elapsed $($timer.ElapsedMilliseconds) ms"
                if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Tail 14 }
            }
        }
    } finally { $lease.Dispose() }
}

# Each archive has a unique name. Preserve a failed job for inspection. Remove only
# the files from this archive after success, leaving unexpected outputs untouched.
function Remove-WinRustInputs($Source, $Zip) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Zip)
    try {
        $paths = foreach ($item in $archive.Entries) {
            $path = [IO.Path]::GetFullPath([IO.Path]::Combine($Source,$item.FullName))
            if (!$path.StartsWith($Source + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Outside snapshot' }
            $path.TrimEnd('\')
        }
        # Validate every directory before descending. A test can create outputs or
        # change tracked fixtures, even in the otherwise disposable directory.
        $expected = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($path in $paths) { $null = $expected.Add($path) }
        $pending = [Collections.Generic.Stack[string]]::new()
        $pending.Push($Source)
        while ($pending.Count) {
            $dir = $pending.Pop()
            if ([IO.File]::GetAttributes($dir) -band 0x407) { throw "Protected directory $dir" }
            foreach ($entry in [IO.Directory]::EnumerateFileSystemEntries($dir)) {
                if (!$expected.Remove($entry)) { throw "Unexpected output $entry" }
                $attr = [IO.File]::GetAttributes($entry)
                if ($attr -band 0x407) { throw "Protected entry $entry" }
                if ($attr -band [IO.FileAttributes]::Directory) { $pending.Push($entry) }
            }
        }
        if ($expected.Count) { throw 'Missing inputs' }
        foreach ($item in $archive.Entries) {
            if (!$item.Name) { continue }
            $before = $item.Open()
            $after = [IO.File]::OpenRead([IO.Path]::Combine($Source,$item.FullName))
            try {
                $a = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($before))
                $b = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($after))
                if ($a -ne $b) { throw "Input changed $($item.Name)" }
            } finally { $before.Dispose(); $after.Dispose() }
        }
        foreach ($path in ($paths | Sort-Object -Descending)) {
            if ([IO.Directory]::Exists($path)) { [IO.Directory]::Delete($path, $false) }
            else { [IO.File]::Delete($path) }
        }
        [IO.Directory]::Delete($Source, $false)
    } finally { $archive.Dispose() }
}

# Bootstrap sent over the same pinned SSH alias as the transfer. Validate the bytes
# before loading the worker implementation from the committed source.
$script:WinRustBootstrap = {
    param($Expected, $Minimum, $Job, $Hash, $Package)
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    if ([Environment]::MachineName -ne $Expected) { throw 'Wrong destination' }
    $zip = Join-Path $HOME "$Job.zip"
    if ((Get-FileHash -LiteralPath $zip).Hash -ne $Hash) { throw 'Archive mismatch' }
    $state = Join-Path $HOME '.local/state/WinRust/checks'
    $source = Join-Path $state $Job
    if (Test-Path -LiteralPath $source) { throw 'Duplicate job' }
    [IO.Compression.ZipFile]::ExtractToDirectory($zip,$source)
    Push-Location $source
    try {
        . ./scripts/fleet-check.ps1
        Invoke-WinRustPackage $Package $Expected $Minimum $state $Job
    } catch {
        "$Job failed. $_"
        exit 1
    } finally { Pop-Location }
    try {
        Remove-WinRustInputs $source $zip
        Remove-Item -LiteralPath $zip
    } catch { Write-Warning "Preserved inputs for $Job. $_" }
    "PASS $Job $Hash"
}

function Get-WinRustCommit {
    $commit = git rev-parse --verify HEAD
    if ($LASTEXITCODE -or $commit -notmatch '^[a-f0-9]{40,64}$') { throw 'Missing HEAD' }
    $changes = git status --porcelain --untracked-files=normal
    if ($LASTEXITCODE -or $changes) { throw 'Commit or set aside changes before offloading HEAD.' }
    $commit
}

function Get-WinRustPool {
    $entries = @(git config --local --get-all winrust.worker)
    if ($LASTEXITCODE -or !$entries.Count) { throw 'No local winrust.worker entries. See docs/agents/build-and-test.md.' }
    $entries
}

function New-WinRustArchive($Zip, $Commit) {
    git archive --format=zip --output=$Zip $Commit
    if ($LASTEXITCODE) { throw 'Archive failed' }
    (Get-FileHash -LiteralPath $Zip).Hash
}

function Invoke-WinRustFleetCheck([string]$Package) {
    $ErrorActionPreference = 'Stop'
    if ($Package -cnotmatch '\A[A-Za-z0-9][A-Za-z0-9_-]*\z') { throw 'Specify one workspace package with -p' }
    $commit = Get-WinRustCommit
    $entries = @(Get-WinRustPool)
    $worker = Find-WinRustWorker $entries
    if (!$worker) { throw 'Deferred. No eligible worker. No local build started.' }
    $job = 'winrust-' + [guid]::NewGuid().ToString('N')
    $zip = Join-Path ([IO.Path]::GetTempPath()) "$job.zip"
    if (Test-Path -LiteralPath $zip) { throw 'Archive name collision' }
    Write-Host "WinRust $commit package $Package worker $($worker.Hostname) job $job"
    try {
        $hash = New-WinRustArchive $zip $commit
        $null = Invoke-WinRustTransport scp @('-q',$zip,"$($worker.Alias):$job.zip") 90
        $code = "& { $script:WinRustBootstrap } '$($worker.Hostname)' $($worker.Minimum) '$job' '$hash' '$Package'"
        $reply = Invoke-WinRustSsh $worker $code 1800
        if ((Get-WinRustCommit) -ne $commit) { throw "HEAD moved during $job" }
        if (($reply -split '\r?\n')[-1] -cne "PASS $job $hash") { throw "Missing receipt for $job" }
        $reply
    } finally {
        if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
    }
}
