#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [ValidateRange(15,180)][int]$TimeoutSeconds=90
)
# Only the private local repository and desktop created by this probe. No
# user path, transport, clipboard access or changes to the installed program.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='BranchDistance'
$report.ReadOnly=$ReadOnly.IsPresent
$report.Branches=5000
$report.Queries=[ordered]@{}

function New-DistanceBranches {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Branch Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','branch@example.invalid')
    $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','--allow-empty','-qm','root')
    $script:baseOid=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('switch','-qc','topic')
    $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','--allow-empty','-qm','second side')
    $script:topicOid=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('switch','-q','main')
    foreach ($n in 1,2) {
        $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','--allow-empty','-qm',"main $n")
    }
    $script:mainOid=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('branch','missing',$mainOid)
    $null=Invoke-CheckoutGit @('branch','plain',$mainOid)
    $null=Invoke-CheckoutGit @('branch','synced',$mainOid)
    $null=Invoke-CheckoutGit @('tag','topic',$mainOid)
    $null=Invoke-CheckoutGit @('update-ref','refs/remotes/demo/mapped/team',$mainOid)
    $null=Invoke-CheckoutGit @('config','remote.demo.url','./uncontacted')
    $null=Invoke-CheckoutGit @('config','remote.demo.fetch','+refs/heads/*:refs/remotes/demo/mapped/*')
    $null=Invoke-CheckoutGit @('config','branch.main.remote','.')
    $null=Invoke-CheckoutGit @('config','branch.main.merge','refs/heads/topic')

    # Populate the synthetic packed list once, without 4,995 child processes.
    # Only the very last entry uses base -> main. Looking it up during the
    # initial paint would prove that we walked an unrequested distant tip.
    $packed=[Text.StringBuilder]::new()
    $config=[Text.StringBuilder]::new()
    $names=@('missing','synced','topic') + @(0..4993 | ForEach-Object {'z-batch/{0:D4}' -f $_}) + 'z-batch/4994-末'
    foreach ($name in $names) {
        $target=if ($name -ceq 'missing') {'removed'} else {'team'}
        $null=$config.AppendLine(('[branch "{0}"]' -f $name)).AppendLine('remote = demo').AppendLine("merge = refs/heads/$target")
        if ($name.StartsWith('z-batch/')) {
            $oid=if ($name -ceq 'z-batch/4994-末') {$baseOid} else {$topicOid}
            $null=$packed.Append("$oid refs/heads/$name").Append([char]10)
        }
    }
    $utf8=[Text.UTF8Encoding]::new($false)
    $pack=Join-Path $repo '.git\packed-refs'
    $out=[IO.File]::Open($pack,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
    try {
        $bytes=$utf8.GetBytes($packed.ToString())
        $out.Write($bytes,0,$bytes.Length)
    } finally { $out.Dispose() }
    [IO.File]::AppendAllText((Join-Path $repo '.git\config'),$config.ToString(),$utf8)
    $branches=(Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','--','refs/heads/')) -split '\r?\n'
    Test-CheckoutValue $branches.Count 5000 'exact local branch count'
    Test-CheckoutValue ($branches[0..4] -join ',') 'refs/heads/main,refs/heads/missing,refs/heads/plain,refs/heads/synced,refs/heads/topic' 'visible fixture order'
    Test-CheckoutValue $branches[-1] 'refs/heads/z-batch/4994-末' 'last local branch'
    foreach ($pair in @(@($mainOid,$topicOid,'2,1'),@($topicOid,$mainOid,'1,2'),@($baseOid,$mainOid,'0,2'))) {
        $counts=Invoke-CheckoutGit @('rev-list','--left-right','--count',"$($pair[0])...$($pair[1])",'--')
        Test-CheckoutValue ($counts.Replace([char]9,[char]44)) $pair[2] 'independent local Git count'
    }
}

function Get-DistanceProof {
    [ordered]@{
        Head=Invoke-CheckoutGit @('symbolic-ref','HEAD')
        Tip=Invoke-CheckoutGit @('rev-parse','HEAD')
        Refs=Invoke-CheckoutGit @('show-ref')
        Config=(Get-FileHash -LiteralPath "$repo\.git\config").Hash
        Trees=Invoke-CheckoutGit @('worktree','list','--porcelain')
        Status=Invoke-CheckoutGit @('status','--porcelain')
    } | ConvertTo-Json -Compress
}

function Start-DistanceWindow([string]$Mode,[bool]$Detached) {
    $script:events=Join-Path $run "$Mode-events.tsv"
    $script:layout=Join-Path $run "$Mode-layout.json"
    $script:traceFile=Join-Path $run "$Mode-trace.jsonl"
    $profileDir=Join-Path $run "$Mode-data"
    $null=New-Item -ItemType Directory -Path $profileDir
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']=$profileDir
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['GIT_TRACE2_EVENT']=$traceFile.Replace('\','/')
    $start.Environment['GIT_ALLOW_PROTOCOL']=''
    $probe.Start($start,$repo,$Detached)
    Invoke-CheckoutClick 'side-group-1'
    Wait-CheckoutCondition "$Mode checkout, graph and sidebar ready" {
        (Get-CheckoutCount 'history-complete') -ge 1 -and
            (Get-CheckoutRegion 'manage-branches') -and (Get-CheckoutRegion 'ref-0')
    }
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
}

function Wait-BranchDistance([int]$Row,[string]$Status,[bool]$Mapped=$true) {
    Wait-CheckoutCondition "row $Row, selected detail $Status, tracking controls $Mapped" {
        $ui=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $ui["hub-row-$Row"] -and $ui["hub-selected-$Row"] -and $ui["branch-distance-row-$Row"] -and
            $ui["branch-distance-$Status"] -and !$ui['branch-distance-loading'] -and
            $ui.Contains('ref-compare-upstream') -eq $Mapped -and
            $ui.Contains('ref-include-upstream') -eq $Mapped -and
            $ui.Contains('ref-exclude-upstream') -eq $Mapped
    }
}

function Invoke-DistanceHold([int]$Row,[string]$During,[scriptblock]$Change) {
    $name="hub-row-$Row"
    Wait-CheckoutCondition "visible row before holding across $During" {
        $box=Get-CheckoutRegion $name
        $box -and $box[2] -gt 8 -and $box[3] -gt 8
    }
    $point=Get-CheckoutRegion $name
    $probe.Pointer(0x200,$point[0],$point[1],0)
    $probe.Pointer(0x201,$point[0],$point[1],1)
    try {
        & $Change
        # A mouse-up off the row could conceal a broken identity check.
        $after=Get-CheckoutRegion $name
        if (!$after -or 2*[math]::Abs($after[0]-$point[0]) -ge $after[2] -or
            2*[math]::Abs($after[1]-$point[1]) -ge $after[3]) {
            throw "Held point no longer inside $name during $During"
        }
    } finally { $probe.Pointer(0x202,$point[0],$point[1],0) }
    $report.Clicks.Add("held-$name-$During")
}

function Get-DistanceQueries([string]$Label) {
    $walks=[Collections.Generic.List[string]]::new()
    $pairs=0
    foreach ($record in [RevGroveProbe]::ReadRecords($traceFile)) {
        if (!$record.EndsWith('}') -or !$record.Contains('"start"')) {continue}
        $event=$record | ConvertFrom-Json -AsHashtable
        if ($event.event -cne 'start') {continue}
        $argsList=$event.argv
        if ($argsList -cmatch '^(fetch|pull|push|clone|merge|switch|checkout|update-ref|reset|ls-remote|git-remote-.*)$') {
            throw "Unexpected transport or change during $Label"
        }
        if ($argsList -ccontains 'for-each-ref' -and
            $argsList -ccontains '--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)%00%(upstream)') {
            $pairs++
            $requested=@($argsList -cmatch '^refs/(heads|remotes)/')
            if ($requested.Count -lt 2 -or $requested.Count -gt 32) {throw 'Unbounded tip verification'}
        }
        if ($argsList -ccontains 'rev-list' -and $argsList -ccontains '--left-right' -and $argsList -ccontains '--count') {
            $range=@($argsList -cmatch '^[0-9a-f]{40,64}\.\.\.[0-9a-f]{40,64}$')
            if ($range.Count -ne 1) {throw 'Missing exact count endpoints.'}
            $walks.Add($range[0])
        }
    }
    $rows=0
    foreach ($line in [RevGroveProbe]::ReadRecords($events)) {
        if ($line -match '\tbranch-distance-request rows=(\d+)$') {
            if ([int]$Matches[1] -gt 16) {throw 'UI requested more than one batch.'}
            $rows+=[int]$Matches[1]
        }
    }
    $report.Queries[$Label]=@{Visits=$rows;Checks=$pairs;Walks=$walks.ToArray()}
    return $report.Queries[$Label]
}

try {
    New-DistanceBranches
    $original=Get-DistanceProof
    Start-DistanceWindow 'full' $ReadOnly.IsPresent
    Wait-BranchDistance 0 '2-1'
    Invoke-CheckoutClick 'hub-row-1'
    Wait-BranchDistance 1 'missing' $false
    Invoke-CheckoutClick 'hub-row-2'
    Wait-BranchDistance 2 'unmapped' $false
    Invoke-CheckoutClick 'hub-row-3'
    Wait-BranchDistance 3 '0-0'
    Invoke-CheckoutClick 'hub-row-4'
    Wait-BranchDistance 4 '1-2'
    $first=Get-DistanceQueries 'visible'
    if ($first.Visits -gt 33 -or $first.Checks -lt 2 -or $first.Walks.Count -ne 2 -or
        $first.Walks -cnotcontains "$mainOid...$topicOid" -or $first.Walks -cnotcontains "$topicOid...$mainOid") {
        throw 'Expected just two distinct directed walks on the visible branches.'
    }
    $done=Get-CheckoutCount 'branch-distance-ready'
    Invoke-CheckoutStep 'reload-hub' 'refs-ready'
    Wait-CheckoutCondition 'fresh distance result after reload' {(Get-CheckoutCount 'branch-distance-ready') -gt $done}
    Wait-BranchDistance 4 '1-2'
    $again=Get-DistanceQueries 'reload'
    if ($again.Checks -le $first.Checks -or $again.Walks.Count -ne $first.Walks.Count) {
        throw 'Refreshing must recheck mappings and reuse exact immutable counts.'
    }

    $probe.Key(36) # Home keeps row 2 fixed on screen across reload.
    Wait-BranchDistance 0 '2-1'
    Invoke-DistanceHold 2 'F5' {
        $ready=Get-CheckoutCount 'refs-ready'
        $counts=Get-CheckoutCount 'branch-distance-ready'
        $probe.Key(116)
        Wait-CheckoutCondition 'F5 and fresh mapping validation during the press' {
            (Get-CheckoutCount 'refs-ready') -gt $ready -and (Get-CheckoutCount 'branch-distance-ready') -gt $counts
        }
        Wait-BranchDistance 0 '2-1'
    }
    # Force a new selection frame after release. A leaked click on row 2
    # would cause Down to select row 3.
    $probe.Key(40)
    Wait-BranchDistance 1 'missing' $false

    Invoke-CheckoutClick 'hub-filter'
    # One WM_CHAR has no intermediate query that could legitimately cancel
    # and replay the distant branch's walk before it completed.
    Send-CheckoutFieldText 'hub-filter' 'close-hub' '末'
    Wait-BranchDistance 0 '0-2'
    $last=Get-DistanceQueries 'filtered'
    if ($last.Walks.Count -ne 3 -or $last.Walks[-1] -cne "$baseOid...$mainOid") {
        throw 'Filtering did not read only the previously unseen pair.'
    }
    $probe.Key(8) # Remove the one-character filter.
    Wait-BranchDistance 0 '2-1'
    if (!$ReadOnly) {
        Invoke-CheckoutClick 'branches-batch'
        Wait-CheckoutCondition 'empty batch before held filter' {
            (Get-CheckoutRegion 'branches-all') -and !(Get-CheckoutRegion 'branches-preview')
        }
    }
    Invoke-CheckoutClick 'hub-filter'
    Invoke-DistanceHold 2 'filter' {
        Send-CheckoutFieldText 'hub-filter' 'close-hub' 'z-batch/'
        Wait-CheckoutCondition 'first filtered item comes from source index five' {
            (Get-CheckoutRegion 'hub-selected-0') -and (Get-CheckoutRegion 'hub-selected-source-5')
        }
    }
    $probe.Key(40)
    Wait-CheckoutCondition 'filter release kept selection and picks on the current list' {
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $frame['hub-selected-1'] -and $frame['hub-selected-source-6'] -and
            !$frame['branches-preview'] -and ($frame.Contains('branches-all') -eq !$ReadOnly.IsPresent)
    }
    if (!$ReadOnly) {
        Invoke-CheckoutClick 'hub-row-2'
        Wait-CheckoutCondition 'fresh batch click picked a visible item' {
            (Get-CheckoutRegion 'hub-selected-source-7') -and (Get-CheckoutRegion 'branches-preview')
        }
        Invoke-DistanceHold 0 'space' {
            $probe.Key(32)
            Wait-CheckoutCondition 'Space removed the pick while pressed' {
                (Get-CheckoutRegion 'branches-all') -and (Get-CheckoutRegion 'hub-selected-2') -and
                    !(Get-CheckoutRegion 'branches-preview')
            }
        }
        $probe.Key(38)
        Wait-CheckoutCondition 'release after Space did not select a different branch' {
            (Get-CheckoutRegion 'hub-selected-source-6') -and (Get-CheckoutRegion 'branches-all') -and
                !(Get-CheckoutRegion 'branches-preview')
        }
        Invoke-DistanceHold 0 'escape-batch' {
            $probe.Key(27)
            Wait-CheckoutCondition 'batch ended while pressed' {
                (Get-CheckoutRegion 'branches-batch') -and (Get-CheckoutRegion 'hub-selected-1') -and
                    !(Get-CheckoutRegion 'branches-preview')
            }
        }
        $probe.Key(40)
        Wait-BranchDistance 2 '1-2'
    }
    $null=Get-DistanceQueries 'held'
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode) {throw 'Full window failed to exit.'}
    $probe.Dispose()
    if ($probe.Forced) {throw 'Full window required forced exit.'}
    $script:probe=[RevGroveProbe]::new()
    Test-CheckoutValue (Get-DistanceProof) $original 'full checkout refs, HEAD, config and files unchanged'

    # Add a boundary only to the private fixture while no process has it open.
    $boundary=Join-Path $repo '.git\shallow'
    $stream=[IO.File]::Open($boundary,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
    try {
        $bytes=[Text.Encoding]::ASCII.GetBytes($baseOid+[char]10)
        $stream.Write($bytes,0,$bytes.Length)
    } finally { $stream.Dispose() }
    $shallowProof=Get-DistanceProof
    Start-DistanceWindow 'shallow' $true
    Wait-BranchDistance 0 'shallow'
    $incomplete=Get-DistanceQueries 'shallow'
    Test-CheckoutValue $incomplete.Walks.Count 0 'no distance walks across a shallow boundary'
    Test-CheckoutValue (Get-DistanceProof) $shallowProof 'shallow checkout stayed untouched'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally { Stop-CheckoutWindow }
if (!$report.Passed) {throw 'Branch distance fixture did not close cleanly.'}
Write-Host "PASS $($report.Checks.Count) branch distance checks."
