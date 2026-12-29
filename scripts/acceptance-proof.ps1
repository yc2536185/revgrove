#Requires -Version 7.2
# Local, same-host receipts. Keep the DPAPI key outside the run directory.
# No secrets, command lines or key material are exported to a release report.
function Enter-RgDesktopLane {
    # One matrix or one indivisible performance group per Windows session.
    # A dead owner releases this kernel lease without touching user windows.
    $gate=[Threading.Mutex]::new($false,'Local\RevGrove.Validation.Desktop')
    try {
        try {$acquired=$gate.WaitOne(0)} catch [Threading.AbandonedMutexException] {$acquired=$true}
        if (!$acquired) {throw 'Another desktop validation is active. Wait for that job to finish.'}
        return $gate
    } catch {$gate.Dispose();throw}
}
function Exit-RgDesktopLane($Gate) {
    if ($Gate) {try {$Gate.ReleaseMutex()} finally {$Gate.Dispose()}}
}
function Get-RgTextHash([string]$Text) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Text)))
}
function Assert-RgPlain([string]$Path) {
    if ([IO.File]::GetAttributes($Path) -band [IO.FileAttributes]::ReparsePoint) {throw 'Linked acceptance input or output.'}
}
function Get-RgKey([string]$Directory,[switch]$Create) {
    $id=Split-Path -Leaf $Directory
    if ($id -cnotmatch '^[0-9a-f]{32}$') {throw 'Invalid execution identifier.'}
    $private=Split-Path (Split-Path $Directory)
    $keys=Join-Path $private 'acceptance-keys'
    if ($Create) {[void][IO.Directory]::CreateDirectory($keys)}
    foreach ($p in $private,(Split-Path $Directory),$Directory,$keys) {Assert-RgPlain $p}
    $file=Join-Path $keys "$id.bin"
    $entropy=[Text.Encoding]::UTF8.GetBytes("RevGrove/acceptance/2/$id")
    $scope=[Security.Cryptography.DataProtectionScope]::CurrentUser
    if ($Create) {
        $raw=[Security.Cryptography.RandomNumberGenerator]::GetBytes(32)
        $key=[Security.Cryptography.ProtectedData]::Protect($raw,$entropy,$scope)
        $out=[IO.File]::Open($file,'CreateNew','Write','None')
        try {$out.Write($key,0,$key.Length);$out.Flush($true)} finally {$out.Dispose()}
        return ,$raw
    }
    Assert-RgPlain $file
    return ,([Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($file),$entropy,$scope))
}
function Write-RgAtomic([string]$Path,[string]$Text,[switch]$Replace) {
    $tmp=$Path+'.'+[guid]::NewGuid().ToString('N')+'.tmp'
    $out=[IO.File]::Open($tmp,'CreateNew','Write','None')
    try {
        $bytes=[Text.Encoding]::UTF8.GetBytes($Text)
        $out.Write($bytes,0,$bytes.Length)
        $out.Flush($true)
    } finally {$out.Dispose()}
    for ($retry=0; ; $retry++) {
        try {[IO.File]::Move($tmp,$Path,$Replace.IsPresent);return}
        catch [IO.IOException] {
            # Retry publication only. No child/action is submitted twice.
            if (!$Replace -or $retry -ge 20 -or ($_.Exception.HResult -band 65535) -notin 32,33) {throw}
            [Threading.Thread]::Sleep(50)
        }
    }
}
function Get-RgSeal([byte[]]$Key,[string]$Kind,[string]$Raw) {
    $bytes=[Text.Encoding]::UTF8.GetBytes($Kind+[char]0+$Raw)
    [Convert]::ToHexString([Security.Cryptography.HMACSHA256]::HashData($Key,$bytes))
}
function Write-RgRecord([string]$Directory,[string]$Kind,$Value,[byte[]]$Key) {
    $raw=ConvertTo-Json -InputObject $Value -Compress -Depth 32
    $tag=Get-RgSeal $Key $Kind $raw
    $text=$raw.Substring(0,$raw.Length-1)+',"Seal":"'+$tag+'"}'
    Write-RgAtomic "$Directory\$Kind.json" $text -Replace:($Kind -eq 'report')
}
function Read-RgRecord([string]$Directory,[string]$Kind,[byte[]]$Key) {
    $path=Join-Path $Directory "$Kind.json"
    Assert-RgPlain $path
    $text=[IO.File]::ReadAllText($path,[Text.UTF8Encoding]::new($false,$true))
    $tail=[regex]::Match($text,',"Seal":"([0-9A-F]{64})"\}\z')
    if (!$tail.Success) {throw "Missing $Kind seal. Use a fresh run."}
    $raw=$text.Substring(0,$tail.Index)+'}'
    if ((Get-RgSeal $Key $Kind $raw) -cne $tail.Groups[1].Value) {throw "Invalid $Kind seal. Use a fresh run."}
    $raw | ConvertFrom-Json -AsHashtable -Depth 32
}

function Get-RgUnit([string]$Name) {
    # State carried inside a scenario is never checkpointed. If an explicitly
    # grouped sequence is interrupted, all selected members must run together.
    switch -Regex ($Name) {
        '^(legacy-checkout|profile-compat)$' {return 'profile-migration'}
        '^(checkout-identity|checkout-restart)$' {return 'checkout-restart'}
        '^(history-marks|diff-adjacent|branch-double)(-readonly)?$' {return ($Name -creplace '-readonly$','')}
        default {return $Name}
    }
}
function Get-RgResource([string]$Name) {
    if ($Name -match '^(history-|branch-double|diff-adjacent|reference-review|desktop-|function-keys|sidebar-gestures|checkout|legacy-checkout|profile-compat|workspace|session-|instance|modules|connect|sync|interactive|reset|commit-signature)|-readonly$|^diff-(FullText|Image|Bytes|Binary|Conflict|Mail)') {return 'exclusive'}
    return 'private'
}
function Get-RgCaseSet($Request) {
    $items=@(& "$PSScriptRoot\window-matrix.ps1" -GitWithLfs $Request.GitWithLfs -PreviousExe $Request.PreviousExe |
        Where-Object { ('All' -in $Request.Suite -or $_.Group -in $Request.Suite) -and
            (!$Request.Only.Count -or $_.Label -in $Request.Only) })
    if (!$items.Count) {throw 'No matching scenarios selected'}
    if (@($Request.Only|Sort-Object -Unique).Count -ne $Request.Only.Count) {throw 'Duplicate requested case.'}
    foreach ($name in $Request.Only) {if ($name -cnotin $items.Label) {throw "No matching scenario $name"}}
    $seen=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($item in $items) {
        if (!$seen.Add($item.Label) -or $item.Label -cnotmatch '^[a-zA-Z0-9-]+$') {throw 'Invalid or repeated label.'}
        if ($item.Label -ceq 'workspace') {$item.Flags['ReferenceRepo']=$Request.ReferenceRepo}
        $item
    }
}
function Get-RgInputs($Request,$Cases) {
    $index=& "$PSScriptRoot\window-inputs.ps1"
    $definitions=@(foreach ($item in $Cases) {
        $scriptName=Split-Path -Leaf $item.Script
        if ($scriptName -notmatch '^[a-z0-9-]+-smoke\.ps1$' -or !$index.Contains("scripts/$scriptName")) {throw 'Unbound smoke input.'}
        $flags=[ordered]@{}
        foreach($flag in @($item.Flags.Keys|Sort-Object)) {$flags[$flag]=$item.Flags[$flag]}
        [ordered]@{Label=$item.Label;Group=$item.Group;Script=$scriptName;Flags=$flags
            Unit=Get-RgUnit $item.Label;Resource=Get-RgResource $item.Label}
    })
    $git=Join-Path $Request.Tools 'git\cmd\git.exe'
    if (!(Test-Path -LiteralPath $git -PathType Leaf)) {throw 'Use scripts/setup.ps1 to initialize the private toolchain.'}
    $hostInfo=[ordered]@{
        OS=[Environment]::OSVersion.VersionString;Arch=[Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString()
        Architecture=$env:PROCESSOR_ARCHITECTURE;Processors=[Environment]::ProcessorCount
        Shell=$PSVersionTable.PSVersion.ToString();ShellSha=(Get-FileHash -LiteralPath "$PSHOME\pwsh.exe").Hash
        Runtime=[Runtime.InteropServices.RuntimeInformation]::FrameworkDescription
        Culture=[Globalization.CultureInfo]::CurrentCulture.Name
        UiCulture=[Globalization.CultureInfo]::CurrentUICulture.Name
        TempHash=Get-RgTextHash ([IO.Path]::GetTempPath())
        Git=(Get-FileHash -LiteralPath $git).Hash;GitVersion=(Get-Item -LiteralPath $git).VersionInfo.ProductVersion
        GitCore=$null;Lfs=$null;Reference=$null;Previous=$null
    }
    $core=Join-Path $Request.Tools 'git\mingw64\bin\git.exe'
    if (Test-Path -LiteralPath $core) {$hostInfo.GitCore=(Get-FileHash -LiteralPath $core).Hash}
    $toolset=[ordered]@{}
    foreach ($file in 'rust-toolchain.toml','Cargo.toml','Cargo.lock','app/build.rs','scripts/tools.lock.json','scripts/llvm.lock.json','scripts/sdk.lock.json') {
        $p=Join-Path (Split-Path $PSScriptRoot) $file
        if (Test-Path -LiteralPath $p -PathType Leaf) {$toolset[$file]=(Get-FileHash -LiteralPath $p).Hash}
    }
    $hostInfo.Toolchain=$toolset
    $root=Split-Path $PSScriptRoot
    $stamp=[Text.StringBuilder]::new()
    foreach ($tree in 'crates','app') {
        $folder=Join-Path $root $tree
        if (!(Test-Path -LiteralPath $folder)) {continue}
        foreach ($item in (Get-ChildItem -LiteralPath $folder -Recurse -File |
                Where-Object {$_.Extension -in '.rs','.toml'} | Sort-Object FullName)) {
            Assert-RgPlain $item.FullName
            $rel=[IO.Path]::GetRelativePath($root,$item.FullName).Replace('\','/')
            [void]$stamp.AppendLine($rel+' '+(Get-FileHash -LiteralPath $item.FullName).Hash)
        }
    }
    $hostInfo.RustInputs=Get-RgTextHash $stamp.ToString()
    if ($Request.GitWithLfs) {
        $hostInfo.Lfs=(Get-FileHash -LiteralPath $Request.GitWithLfs).Hash
        $lfsVersion=& $Request.GitWithLfs lfs version
        if ($LASTEXITCODE -or "$lfsVersion" -notmatch 'git-lfs/') {throw 'Git LFS is required by the selection.'}
        $hostInfo.LfsVersion="$lfsVersion"
    }
    if ($Request.PreviousExe) {$hostInfo.Previous=Assert-SgReleaseImage $Request.PreviousExe '0.3.0'}
    if ('workspace' -cin $Cases.Label) {
        $path=$Request.ReferenceRepo
        if (!(Test-Path -LiteralPath (Join-Path $path '.git'))) {throw 'Provide the v2026.26 checkout via -ReferenceRepo.'}
        $hostInfo.Reference=& $git --no-optional-locks -C $path rev-parse HEAD
        if ($LASTEXITCODE -or $hostInfo.Reference -cne '50d7101d461be04c6871f8fbe9a2ed53c7633689') {throw 'Wrong reference checkout.'}
    }
    $exe=Get-Item -LiteralPath $Request.RustExe
    [ordered]@{Schema=2;Request=$Request;Environment=$hostInfo;Cases=$definitions;Inputs=$index
        Version=$exe.VersionInfo.ProductVersion;SHA256=(Get-FileHash -LiteralPath $exe.FullName).Hash}
}
function Test-RgFrozen($Context,$Now) {
    if ($Now.SHA256 -cne $Context.SHA256) {throw 'Tested executable changed. Start a fresh run.'}
    $changed=@($Now.Inputs.Keys|Where-Object {$Now.Inputs[$_] -cne $Context.Inputs[$_]})
    if ($Now.Inputs.Count -ne $Context.Inputs.Count -or $changed.Count) {
        throw "Test inputs changed. Start a fresh run. $($changed -join ', ')"
    }
    $a=ConvertTo-Json -InputObject $Context -Compress -Depth 32
    $b=ConvertTo-Json -InputObject $Now -Compress -Depth 32
    if ($a -cne $b) {throw 'Selection, arguments, environment or tools changed. Start a fresh run.'}
}

function Import-RgWorker($Inputs) {
    $workerHash=$Inputs['scripts/AcceptanceWorker.cs']
    if (!('RevGroveAcceptanceWorker' -as [type])) {
        Add-Type -Path "$PSScriptRoot\AcceptanceWorker.cs"
        [RevGroveAcceptanceWorker]::SourceSha256=$workerHash
    }
    if ([RevGroveAcceptanceWorker]::SourceSha256 -cne $workerHash) {throw 'Worker changed. Use a fresh PowerShell process.'}
}

function Test-RgLedger([string]$Directory,$Manifest,$Report,[switch]$Final,[switch]$Inspect) {
    $frozen=$Manifest.Context
    $id=Split-Path -Leaf $Directory
    if ($id -cne $Manifest.Id -or $id -cne $Report.ExecutionId -or $frozen.Schema -ne 2 -or
        $Report.Schema -ne 2 -or $Report.SHA256 -cne $frozen.SHA256 -or $Report.Version -cne $frozen.Version -or
        $Report.Jobs -ne $frozen.Request.Jobs -or $Report.Requested -ne $frozen.Cases.Count -or
        $Report.ManifestSha256 -cne (Get-FileHash -LiteralPath "$Directory\manifest.json").Hash) {throw 'Run identity changed.'}
    $image="$Directory\revgrove.exe"
    Assert-RgPlain $image
    if ((Get-FileHash -LiteralPath $image).Hash -cne $frozen.SHA256) {throw 'Tested executable changed.'}
    if ($frozen.Environment.Previous -and ((Get-FileHash -LiteralPath "$Directory\previous.exe").Hash -cne $frozen.Environment.Previous)) {throw 'Previous executable changed.'}
    Assert-RgPlain "$Directory\attempts"
    $definitions=@{}
    $latest=@{}
    $lastDone=@{}
    $failures=@{}
    $consecutive=@{}
    $attemptIds=@{}
    $units=@{}
    foreach ($def in $frozen.Cases) {
        if ($def.Label -cnotmatch '^[A-Za-z0-9-]+$' -or $definitions.ContainsKey($def.Label)) {throw 'Invalid manifest label.'}
        $definitions[$def.Label]=$def
        if (!$units.ContainsKey($def.Unit)) {$units[$def.Unit]=@()}
        $units[$def.Unit]+=$def.Label
    }
    foreach ($a in $Report.Attempts) {
        $name=$a.Name
        if (!$definitions.ContainsKey($name) -or $a.Name -cne $definitions[$name].Label -or
            $a.Group -cne $definitions[$name].Group -or $a.Id -cnotmatch '^[0-9a-f]{32}$' -or
            $attemptIds.ContainsKey($a.Id) -or $a.Round -lt 1 -or $a.Round -gt $Report.Round -or
            $a.Status -cnotin 'Running','Interrupted','Failed','Passed') {throw 'Unknown or duplicate attempt.'}
        $attemptIds[$a.Id]=$true
        $prev=$latest[$name]
        if (($prev -and ($prev.Round -ge $a.Round -or $a.Number -ne 1+$prev.Number -or $a.Parent -cne $prev.Id)) -or
            (!$prev -and ($a.Number -ne 1 -or $a.Parent))) {throw "Broken attempt chain for $name"}
        $latest[$name]=$a
        if ($a.Status -in 'Running','Interrupted') {
            if (!$Inspect -and [RevGroveAcceptanceWorker]::HasResidualJob($a.Id)) {throw "Worker still running for $name"}
            $consecutive[$name]=0
            continue
        }
        $path="$Directory\attempts\$($a.Id).log"
        Assert-RgPlain $path
        if ((Get-FileHash -LiteralPath $path).Hash -cne $a.LogSHA256) {throw "Case record or log changed for $name"}
        $traceDir="$Directory\attempts\$($a.Id)"
        Assert-RgPlain $traceDir
        Assert-RgPlain "$traceDir\git-process.ndjson"
        if ((Get-FileHash -LiteralPath "$traceDir\git-process.ndjson").Hash -cne $a.TraceSHA256) {throw "Process trace changed for $name"}
        if (!($a.Seconds -ge 0) -or ![double]::IsFinite($a.Seconds) -or
            ($a.Status -ceq 'Passed') -ne ($a.ExitCode -eq 0)) {throw "Inconsistent exit for $name"}
        if ($a.Status -ceq 'Passed') {
            if (!$a.Drained -or !$a.Assigned -or $a.WorkerExitCode -ne 0 -or $a.RunnerFailure -or
                $a.Processes -lt 1 -or $a.ActiveAtExit -ne 0 -or [RevGroveAcceptanceWorker]::HasResidualJob($a.Id)) {
                throw "Unclean worker exit for $name"
            }
            $consecutive[$name]=1+[int]$consecutive[$name]
        } else {
            $failures[$name]=1+[int]$failures[$name]
            $consecutive[$name]=0
        }
        $lastDone[$name]=$a
    }
    $seen=@{}
    foreach ($row in $Report.Results) {
        $name=$row.Name
        $receipt=$lastDone[$name]
        if (!$receipt -or $seen.ContainsKey($name) -or $row.Name -cne $receipt.Name -or
            $row.Group -cne $receipt.Group -or $row.AttemptId -cne $receipt.Id -or
            $row.Attempts -ne $receipt.Number -or $row.ExitCode -ne $receipt.ExitCode -or
            $row.WorkerExitCode -ne $receipt.WorkerExitCode -or $row.LogSHA256 -cne $receipt.LogSHA256 -or
            $row.Seconds -ne $receipt.Seconds -or $row.RunnerFailure -cne $receipt.RunnerFailure) {
            throw 'Duplicate or unbound scenario result.'
        }
        $seen[$name]=$true
        $log="$Directory\$name.log"
        Assert-RgPlain $log
        if ((Get-FileHash -LiteralPath $log).Hash -cne $row.LogSHA256) {throw "Case record or log changed for $name"}
    }
    if ($Report.Completed -ne $seen.Count -or $Report.Failed -ne @($Report.Results|Where-Object ExitCode -ne 0).Count) {
        throw 'Incorrect scenario counts.'
    }
    $reuse=@{}
    $review=@{}
    foreach ($unit in $units.Keys) {
        $epoch=$null
        $valid=$true
        foreach ($name in $units[$unit]) {
            $a=$latest[$name]
            if (!$a -or $a.Status -cne 'Passed' -or !$seen[$name]) {$valid=$false;continue}
            if ($failures[$name] -and $consecutive[$name] -lt 2) {$review[$name]=$true;$valid=$false}
            if ($null -ne $epoch -and $a.Round -ne $epoch) {$valid=$false}
            $epoch=$a.Round
        }
        if ($valid) {foreach ($name in $units[$unit]) {$reuse[$name]=$true}}
    }
    if ($Final -and (!$Report.Passed -or $Report.State -cne 'Passed' -or $Report.Failed -or
        $Report.Requested -ne $Report.Completed -or $reuse.Count -ne $definitions.Count -or
        $Report.Reused + $Report.Executed -ne $Report.Completed -or
        $Report.Executed -ne @($Report.Attempts |Where-Object Round -eq $Report.Round).Count)) {
        throw 'Incomplete or unresolved execution.'
    }
    [pscustomobject]@{Reuse=$reuse;Review=$review;Failures=$failures;Latest=$latest}
}
