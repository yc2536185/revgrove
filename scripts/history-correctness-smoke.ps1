#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Invalid','Deleted','Upstream','Unset','Gone','Periods','Head')][string] $Case = 'All',
    [ValidateRange(10,300)] [int] $TimeoutSeconds = 90
)

# Only generated repositories on a private Windows desktop. No interactive
# repository path and no global mouse, keyboard, clipboard or profile changes.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
. "$PSScriptRoot\history-probe.ps1"
$root = Split-Path -Parent $PSScriptRoot
$base = Join-Path $root ('.local\history-correctness-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-HistoryAuditProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['GIT_CEILING_DIRECTORIES'] = $dir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    if ($fixtureDate -and $File -eq $git) {$vars['GIT_AUTHOR_DATE']=$fixtureDate}
    return $info
}

function Invoke-HistoryAuditGit([string[]] $Arguments) {
    $info = New-HistoryAuditProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode))" }
        return $output.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

function Wait-HistoryAuditEvent([string]$Event, [int]$Count=1) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        if (Test-Path -LiteralPath $timing) {
            $matches = @([RevGroveProbe]::ReadRecords($timing) -match "\t$Event$")
            if ($matches.Count -ge $Count) {
                [Threading.Thread]::Sleep(140)
                return
            }
        }
        [Threading.Thread]::Sleep(80)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No $Event occurrence $Count. See $timing"
}

function Read-HistoryAuditLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}

function Invoke-HistoryAuditButton([string]$Id, [switch]$Right, [switch]$Graph) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    $names=@($Id)
    $absent=@()
    if ($Graph) {
        # Loading also paints a scope button, at a position that can later
        # belong to "open patch". These generated histories fit on one page.
        $state=Get-HistoryAuditState 'complete'
        $n=$state.visible
        if ($n -le 0 -or $n -gt 7 -or $state.columns -le 0) {throw 'Expected a small complete graph'}
        $width=[math]::Max(38,14*$state.columns+10)
        $names+=@('commit-0','graph-row-0',"commit-$($n-1)","graph-row-$($n-1)",'history-scope','history-ref-picker','graph-relations')
        $absent+=@("commit-$n",'history-ref-apply','graph-close','problem','history-clear')
    }
    $last=''
    do {
        $probe.Observe()
        $frame=Read-HistoryAuditLayout
        $boxes=[ordered]@{}
        $ready=$true
        foreach ($name in $names) {
            $b=$frame[$name]
            if (!$b -or $b.Count -ne 4 -or $b[2] -le 4 -or $b[3] -le 4) {$ready=$false;break}
            $boxes[$name]=$b
        }
        foreach ($name in $absent) {if ($frame.Contains($name)) {$ready=$false;break}}
        if ($ready -and $Graph -and ($boxes['graph-row-0'][2] -ne $width -or
            [math]::Abs($boxes['graph-row-0'][1]-$boxes['commit-0'][1]) -gt 1)) {$ready=$false}
        if ($ready) {
            $key=$boxes|ConvertTo-Json -Compress
            if ($key -ceq $last) {
                if ($Graph) {$report["Graph$($report.Controls.Count)"]=$boxes}
                $bounds=$boxes[$Id]
                $probe.Click($bounds[0], $bounds[1], $Right.IsPresent)
                $report.Controls.Add($Id)
                [Threading.Thread]::Sleep(145)
                return
            }
            $last=$key
        } else {$last=''}
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No stable control $Id on the expected surface. See $layout"
}

# A pin installs a new immutable relation frame even if the compare
# control stays at the very same pixel. Match the reply to this fixture's
# ordered parents and to a painted pair of pin indicators before clicking.
function Wait-ParentReview([ValidateRange(0,3)][int]$Step) {
    $events=@('ready','pin','pin','compare')
    $button=@('graph-parent-a-0','graph-parent-b-1','graph-compare','文件历史')[$Step]
    $slots=[math]::Min($Step,2)
    $second=if ($slots -eq 2) {$right} else {$merge}
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $previous=''
    do {
        $probe.Observe()
        $prev=$previous
        $previous=''
        if (Test-Path -LiteralPath $relations) {
            $lines=@([RevGroveProbe]::ReadRecords($relations) | Where-Object {$_.EndsWith('}')})
            if ($lines.Count -gt ($Step+1)) {throw "Duplicate or out-of-order relation input at step $Step"}
            if ($lines.Count -eq ($Step+1)) {
                $state=$lines[$Step]|ConvertFrom-Json
                if ($state.event -cne $events[$Step] -or !$state.ready -or $state.failed -or
                    $state.id -cne $merge -or ($state.parents -join ',') -cne "$left,$right" -or
                    ($state.pair -join ',') -cne "$left,$second" -or
                    $state.pinned[0] -ne ($slots -ge 1) -or $state.pinned[1] -ne ($slots -eq 2)) {
                    throw "Unexpected relation state at $Step. See $relations"
                }
                $ui=Read-HistoryAuditLayout
                $ready=$true
                if ($Step -lt 3) {
                    $names=@('graph-close','graph-endpoint-0','graph-endpoint-1',
                        'graph-parent-a-0','graph-parent-b-1','graph-compare')
                    foreach ($slot in 0,1) {
                        if ($slot -lt $slots) {$names+="graph-unpin-$slot"}
                        elseif ($ui.Contains("graph-unpin-$slot")) {$ready=$false}
                    }
                } else {
                    $names=@('leave-compare','文件历史','追溯')
                    if ($ui.Contains('graph-close') -or $ui.Contains('graph-compare')) {$ready=$false}
                }
                $boxes=[ordered]@{}
                foreach ($name in $names) {
                    $box=$ui[$name]
                    if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4) {$ready=$false;break}
                    $boxes[$name]=$box
                }
                if ($ready) {
                    $previous=$boxes|ConvertTo-Json -Compress
                    if ($prev -ceq $previous) {
                        $report["Parent$Step"]=[ordered]@{State=$state;Geometry=$boxes}
                        return $boxes[$button]
                    }
                }
            }
        }
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No painted control $button after relation event $Step. See $layout"
}

function Invoke-ParentReview([ValidateRange(0,3)][int]$Step) {
    $box=Wait-ParentReview $Step
    $probe.Click($box[0],$box[1],$false)
    $report.Controls.Add(@('graph-parent-a-0','graph-parent-b-1','graph-compare','文件历史')[$Step])
}

function Get-HistoryAuditSnapshot {
    $objects=Get-ChildItem -LiteralPath "$repo\.git\objects" -File -Recurse | Sort-Object FullName | ForEach-Object {$_.FullName}
    $snapshot=[ordered]@{
        Objects=$objects
        Head=Invoke-HistoryAuditGit @('rev-parse','HEAD')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Refs=Invoke-HistoryAuditGit @('show-ref')
        Log=Invoke-HistoryAuditGit @('reflog','show','--format=%H','HEAD')
    }
    return ($snapshot|ConvertTo-Json -Compress)
}

function Get-HistoryAuditState([string]$Event) {
    $e=[RevGroveProbe]::ReadRecords($history)|Where-Object {$_.EndsWith('}')}|ConvertFrom-Json|Where-Object event -eq $Event|Select-Object -Last 1
    if (!$e) {throw "No recorded history event $Event"}
    return $e
}

function Wait-HistoryReport([string]$Event,[int]$Number){
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do{
        $probe.Observe()
        if(Test-Path $records){
            $rows=@([RevGroveProbe]::ReadRecords($records)|Where-Object {$_.EndsWith('}')}|ConvertFrom-Json|Where-Object event -eq $Event)
            if ($rows.Count -ge $Number){
                [Threading.Thread]::Sleep(145)
                return $rows[$Number-1]
            }
        }
        [Threading.Thread]::Sleep(70)
    }while($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Missing report $Event number $Number"
}

function Test-InvalidHistoryRegex {
    $probe.Resize(930,720)
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $client=$probe.ClientSizeDips()
        $edge=(Read-HistoryAuditLayout)['preferences']
        if ($edge -and $client[0] -lt 1080) {
            $gap=$client[0]-$edge[0]-$edge[2]/2
            if ($gap -ge -1 -and $gap -le 32) {break}
        }
        if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'Narrow toolbar not painted'}
        [Threading.Thread]::Sleep(60)
    } while ($true)
    Invoke-HistoryAuditButton 'history-search-mode'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present '改动行','改动行正则','全仓 ID','history-options-close'
    $report.RegexClientDips=$probe.ClientSizeDips()
    Invoke-HistoryAuditButton '改动行正则'
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds '['
    $stale=@('commit-0','graph-relations','history-locate','history-select','details','more')
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-regex-run','history-clear' -Absent $stale
    if ([RevGroveProbe]::ReadRecords($trace) -match '"-G\[') {throw 'Incomplete regex ran before explicit submission'}
    Invoke-HistoryAuditButton 'history-regex-run'
    Wait-HistoryAuditEvent 'error History' 2
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-regex-retry','problem','history-clear' -Absent $stale
    $errorState=Get-HistoryAuditState 'query-failed'
    if ($errorState.selected -or $errorState.compared -or $errorState.rows -or $errorState.visible) {
        throw 'Bad regex kept the previous selection or displayed unfiltered history'
    }
    # Neither Enter on the error nor refreshing the checkout may replay the
    # failed argument. Back/Forward returns its text as an unsubmitted edit.
    $probe.Key(0x0d)
    $probe.Key(0x74)
    Wait-HistoryAuditEvent 'repository-open' 2
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-regex-retry','history-back' -Absent $stale
    Invoke-HistoryAuditButton 'history-back'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'commit-0','history-forward' -Absent 'history-regex-retry','history-clear'
    Invoke-HistoryAuditButton 'history-forward'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-regex-run','history-clear' -Absent $stale
    Invoke-HistoryAuditButton 'history-search'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-search','history-regex-run' -Absent $stale -Focused 'history-search'
    $probe.Key(0x23)
    $probe.Text('l]eft file$')
    $complete=@([RevGroveProbe]::ReadRecords($timing) -match '\thistory-complete$').Count
    $probe.Key(0x0d)
    Wait-HistoryAuditEvent 'history-complete' ($complete+1)
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'commit-0','history-clear' -Absent 'problem','history-regex-retry','history-regex-run'
    $fixed=Get-HistoryAuditState 'complete'
    if ($fixed.visible -ne 1 -or $fixed.selected -cne $left -or $fixed.graph) {throw 'Correcting the regex did not locate the left commit'}
    $calls=@([RevGroveProbe]::ReadRecords($trace)|Where-Object { $_.Contains('"event":"start"') -and $_.Contains('-G') } |
        ForEach-Object {$_|ConvertFrom-Json}|Where-Object {$_.argv -ccontains 'log' -and ($_.argv -clike '-G*')})
    if ($calls.Count -ne 2 -or $calls[0].argv -cnotcontains '-G[' -or $calls[1].argv -cnotcontains '-G[l]eft file$') {
        throw 'Unexpected repeated, truncated or automatically invoked regex'
    }
    $report.RegexQueries=$calls.Count
    Invoke-HistoryAuditButton 'history-clear'
    Wait-HistoryAuditEvent 'history-complete' ($complete+2)
    if ((Get-HistoryAuditState 'complete').visible -ne 4) {throw 'Clearing the regex did not restore the graph'}
}

function Test-HistoryCopyChoices {
    # Exercise only menu display and dismissal. Never send a copy command
    # to the system clipboard, even when the process has a private desktop.
    $choices=@('commit-rail','copy-id','copy-id-subject','copy-subject')
    $single=@('commit-info','commit-relations','commit-browse','bisect-commit','commit-parent','compare','copy-commit-message')
    $writes=@('history-mark-mail','history-mark-replay','commit-branch','commit-mail','reset-commit',
        'commit-tag','commit-worktree','commit-publish','commit-custom','commit-detach','commit-merge',
        'commit-rebase','interactive-rebase','commit-pick','commit-revert')
    $closed=$choices+$single+$writes+'commit-head'
    $rows=@('graph-row-0','commit-0')
    $normal=$rows+'history-select'
    $marked=$rows+'history-mark-all'+'history-mark-copy'+'history-mark-done'
    $noMarks=$closed+@('history-mark-all','history-mark-copy','history-mark-done','history-mark-count-1','history-mark-count-4')
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $normal -Absent ($noMarks+'history-clear')
    $initial=Get-HistoryAuditState 'complete'
    if ($initial.first -cne $merge -or $initial.selected -cne $left) {throw 'Expected a selected commit distinct from the first row at HEAD'}
    Invoke-HistoryAuditButton 'history-select'
    # Selecting all can replace the button handlers without moving the controls.
    # Wait for the new painted count as well as checking the trace.
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present ($marked+'history-mark-count-1') -Absent ($closed+'history-select')
    if ((Get-HistoryAuditState 'marked').marked -ne 1) {throw 'Entering multi-select did not mark the selected commit'}
    Invoke-HistoryAuditButton 'history-mark-all'
    $allMarked=$marked+'history-mark-count-4'
    $noMenu=$closed+'history-select'+'history-mark-count-1'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $allMarked -Absent $noMenu
    if ((Get-HistoryAuditState 'marked').marked -ne 4) {throw 'Unexpected selection before opening copy choices'}
    foreach ($source in 'history-mark-copy','commit-0') {
        Invoke-HistoryAuditButton $source -Right:($source -eq 'commit-0')
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $choices -Absent ($single+$writes+'commit-head')
        $probe.Key(0x1b)
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $allMarked -Absent $noMenu
    }
    Invoke-HistoryAuditButton 'history-mark-done'
    # commit-0 remains visible across both modes. Its old right-click handler
    # correctly rejects a mode change even after the marked trace says null.
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $normal -Absent $noMarks
    $after=Get-HistoryAuditState 'marked'
    if ($null -ne $after.marked -or $after.selected -cne $initial.selected -or $after.first -cne $initial.first -or $after.compared) {
        throw 'Leaving multi-select did not restore the original single selection'
    }
    Invoke-HistoryAuditButton 'commit-0' -Right
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present ($choices+$single) -Absent ($writes+'commit-head')
    $probe.Key(0x1b)
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $normal -Absent $noMarks
    $report.CopyChoices='button, marked row and single row, without invoking copy'
}

function Test-AuthorWidthReset {
    $probe.Resize(1480,920)
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $ui=Read-HistoryAuditLayout
        $grip=$ui['author-resize']
        $cell=$ui['history-author-0']
        if ($grip -and $cell -and $grip[0] -gt 960 -and [math]::Abs($cell[2]-134) -le 1) {break}
        if ($probe.Clock.Elapsed.TotalSeconds -ge $until) {throw 'The default author column did not appear'}
        [Threading.Thread]::Sleep(55)
    } while ($true)
    $report.AuthorWidths=@($cell[2])
    $probe.Pointer(0x200,$grip[0],$grip[1],0)
    $probe.Pointer(0x201,$grip[0],$grip[1],1)
    $probe.Pointer(0x200,($grip[0]-70),$grip[1],1)
    $probe.Pointer(0x202,($grip[0]-70),$grip[1],0)
    foreach ($want in 204,134) {
        $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
        do {
            $probe.Observe()
            $ui=Read-HistoryAuditLayout
            $grip=$ui['author-resize']
            $cell=$ui['history-author-0']
            if ($grip -and $cell -and [math]::Abs($cell[2]-$want) -le 2) {break}
            if ($probe.Clock.Elapsed.TotalSeconds -ge $until) {throw "Expected author column width $want after drag or reset"}
            [Threading.Thread]::Sleep(55)
        } while ($true)
        $report.AuthorWidths+=$cell[2]
        if ($want -eq 204) {
            $probe.Click($grip[0],$grip[1],$false)
            $probe.Click($grip[0],$grip[1],$false)
        }
    }
}

function Test-HistoryHead {
    $probe.Resize(930,720)
    $tipRow='commit-0'
    $headRow="commit-$depth"
    $first=Get-HistoryAuditState 'complete'
    if ($first.first -cne $tip -or $first.selected -cne $merge) {throw 'HEAD must be different from the first displayed commit'}
    # The local group follows the folded worktree group. "newer" sorts
    # before team/feature/current, so its two folders occupy rows 3 and 4.
    Invoke-HistoryAuditButton 'side-group-1'
    Invoke-HistoryAuditButton 'ref-folder-3'
    Invoke-HistoryAuditButton 'ref-folder-4'
    Invoke-HistoryAuditButton 'history-top'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $tipRow,'history-head','ref-1' -Absent $headRow
    $top=Get-HistoryAuditState 'scroll-top'
    if ($top.selected -cne $merge -or ($top.travel -join ',') -cne ($first.travel -join ',')) {throw 'Returning to the top changed the selection or history'}
    Invoke-HistoryAuditButton $tipRow
    $picked=Get-HistoryAuditState 'visit'
    if ($picked.selected -cne $tip) {throw 'Could not select the newer branch'}

    # Both a closed namespace and a filter hide the checked out branch.
    Invoke-HistoryAuditButton 'ref-folder-4'
    Invoke-HistoryAuditButton 'ref-folder-3'
    Invoke-HistoryAuditButton 'side-group-1'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'side-filter' -Absent 'ref-1'
    Invoke-HistoryAuditButton 'side-filter'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'side-filter' -Focused 'side-filter'
    $probe.Text('newer')
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'side-clear','ref-0' -Absent 'ref-1'
    Invoke-HistoryAuditButton 'history-head'
    Wait-HistoryAuditEvent 'history-head'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $headRow,'ref-1','side-current-selected' -Absent $tipRow,'side-clear'
    $jump=Get-HistoryAuditState 'jump'
    $ui=Read-HistoryAuditLayout
    if ($jump.selected -cne $merge -or ($ui['ref-1'] -join ',') -cne ($ui['side-current-selected'] -join ',')) {
        throw 'HEAD did not reveal the exact local branch'
    }
    Invoke-HistoryAuditButton 'history-top'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $tipRow -Absent $headRow
    $again=Get-HistoryAuditState 'scroll-top'
    if ($again.selected -cne $merge -or ($again.travel -join ',') -cne ($jump.travel -join ',')) {throw 'Scroll-only action added a visit'}
    Invoke-HistoryAuditButton 'history-back'
    if ((Get-HistoryAuditState 'recalled').selected -cne $tip) {throw 'Back did not recover the prior selection'}
    Invoke-HistoryAuditButton 'history-forward'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $headRow -Absent $tipRow

    # A matching filter shows both the local branch and a same-named tag.
    Invoke-HistoryAuditButton 'side-filter'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'side-filter' -Focused 'side-filter'
    $probe.Text('team/feature')
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'ref-1','ref-3','side-clear'
    Invoke-HistoryAuditButton 'history-search-mode'
    Invoke-HistoryAuditButton '全仓 ID'
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $tip -IdTrace $trace
    Wait-HistoryAuditEvent 'history-complete' 2
    Invoke-HistoryAuditButton 'history-head'
    Wait-HistoryAuditEvent 'history-head' 2
    Wait-HistoryAuditEvent 'history-complete' 3
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $headRow,'side-current-selected','side-clear','ref-3' -Absent 'history-clear'
    if ((Get-HistoryAuditState 'complete').selected -cne $merge) {throw 'HEAD was lost while leaving a sparse result'}
    Invoke-HistoryAuditButton 'history-back'
    Wait-HistoryAuditEvent 'history-complete' 4
    $back=Get-HistoryAuditState 'recalled'
    if ($back.selected -cne $tip -or $back.visible -ne 1 -or $back.graph) {throw 'Back lost the sparse result'}
    $report.Head=$merge
    $report.NewerTip=$tip
    $report.HeadRow=$depth
}

function Test-LocalHistoryAudit([string]$Mode) {
    $fixtureDate=$null
    $dir=Join-Path $base $Mode
    $repo=Join-Path $dir 'main'
    $data=Join-Path $dir 'data'
    $template=Join-Path $dir 'empty'
    $homeDir=Join-Path $dir 'home'
    $tempDir=Join-Path $dir 'temp'
    $null=New-Item -ItemType Directory -Path $repo,$homeDir,$data,$template,$tempDir
    $config=Join-Path $dir 'empty.gitconfig'
    $null=New-Item -ItemType File -Path $config
    $layout=Join-Path $dir 'layout.json'
    $timing=Join-Path $dir 'events.tsv'
    $history=Join-Path $dir 'history.jsonl'
    $relations=Join-Path $dir 'relations.jsonl'
    $trace=Join-Path $dir 'git.jsonl'
    $records=Join-Path $dir 'reports.jsonl'
    $report=[ordered]@{
        Mode=$Mode
        Passed=$false
        Controls=[Collections.Generic.List[string]]::new()
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
    }
    $probe=[RevGroveProbe]::new()
    try {
        $null=Invoke-HistoryAuditGit @('init','-q','-b','main','.')
        if ([IO.Path]::GetFullPath((Invoke-HistoryAuditGit @('rev-parse','--show-toplevel'))) -ne $repo) {
            throw 'Unexpected fixture root.'
        }
        $null=Invoke-HistoryAuditGit @('config','--local','user.name','HistoryAudit UI')
        $null=Invoke-HistoryAuditGit @('config','--local','user.email','review@example.invalid')
        $null=Invoke-HistoryAuditGit @('config','--local','core.autocrlf','false')
        if ($Mode -eq 'Periods') {$fixtureDate='2001-01-05T00:01:00+00:00'}
        $seed=Join-Path $repo 'seed.txt'
        [IO.File]::WriteAllText($seed,'original')
        $null=Invoke-HistoryAuditGit @('add','seed.txt')
        $null=Invoke-HistoryAuditGit @('commit','-qm','Initial')
        $baseId=Invoke-HistoryAuditGit @('rev-parse','HEAD')
        $null=Invoke-HistoryAuditGit @('switch','-qc','topic')
        $name='a-left-only.txt'
        [IO.File]::WriteAllText((Join-Path $repo $name),'left file')
        $null=Invoke-HistoryAuditGit @('add','-A')
        $null=Invoke-HistoryAuditGit @('commit','-qm','Left')
        $left=Invoke-HistoryAuditGit @('rev-parse','HEAD')
        $null=Invoke-HistoryAuditGit @('switch','-q','main')
        [IO.File]::WriteAllText($seed,'right side')
        $null=Invoke-HistoryAuditGit @('commit','-qam','Right')
        $right=Invoke-HistoryAuditGit @('rev-parse','HEAD')
        $tree=Invoke-HistoryAuditGit @('rev-parse','HEAD^{tree}')
        if ($Mode -eq 'Periods') {$fixtureDate=$null}
        $merge=Invoke-HistoryAuditGit @('commit-tree',$tree,'-p',$left,'-p',$right,'-m','Inspect parents')
        $null=Invoke-HistoryAuditGit @('update-ref','refs/heads/main',$merge,$right)
        if ($Mode -eq 'Head') {
            $null=Invoke-HistoryAuditGit @('branch','-m','team/feature/current')
            $null=Invoke-HistoryAuditGit @('update-ref','refs/tags/team/feature/current',$baseId)
            $depth=32
            $tip=$merge
            for ($n=0; $n -lt $depth; $n++) {
                $tip=Invoke-HistoryAuditGit @('commit-tree',$tree,'-p',$tip,'-m',"Other branch $n")
            }
            $null=Invoke-HistoryAuditGit @('update-ref','refs/heads/newer',$tip)
        }
        if ($Mode -in 'Upstream','Unset','Gone') {
            $tracked=Invoke-HistoryAuditGit @('commit-tree',"$left^{tree}",'-p',$baseId,'-m','upstream-only-target')
            $unrelated=Invoke-HistoryAuditGit @('commit-tree',$tree,'-p',$baseId,'-m','unrelated')
            $null=Invoke-HistoryAuditGit @('update-ref','refs/remotes/origin/feature',$unrelated)
            if ($Mode -ne 'Unset'){
                $null=Invoke-HistoryAuditGit @('config','remote.origin.url','./uncontacted')
                $null=Invoke-HistoryAuditGit @('config','remote.origin.fetch','+refs/heads/*:refs/remotes/origin/team/*')
                $null=Invoke-HistoryAuditGit @('config','branch.main.remote','origin')
                $null=Invoke-HistoryAuditGit @('config','branch.main.merge','refs/heads/feature')
            }
            if ($Mode -eq 'Upstream') {$null=Invoke-HistoryAuditGit @('update-ref','refs/remotes/origin/team/feature',$tracked)}
            $report.Head=$merge
            $report.ExpectedTracking=$tracked
        }
        if ($Mode -eq 'Periods') {
            $null=Invoke-HistoryAuditGit @('commit','-qm','Past','--allow-empty','--author=Past <past@example.invalid>','--date=2001-04-15T00:01:00+00:00')
            $null=Invoke-HistoryAuditGit @('commit','-qm','Now 1','--allow-empty','--author=Current <current@example.invalid>')
            $null=Invoke-HistoryAuditGit @('commit','-qm','Now 2','--allow-empty','--author=Current <current@example.invalid>')
            $report.Latest=Invoke-HistoryAuditGit @('rev-parse','HEAD')
        }
        $before=Get-HistoryAuditSnapshot
        $report.Left=$left
        $report.Right=$right
        $info=New-HistoryAuditProcess $exe
        $info.Environment['TMP']=$tempDir
        $info.Environment['TEMP']=$tempDir
        $info.Environment['REVGROVE_DATA_DIR']=$data
        $info.Environment['REVGROVE_TIMINGS']=$timing
        $info.Environment['REVGROVE_HISTORY_TRACE']=$history
        if ($Mode -eq 'Deleted') {$info.Environment['REVGROVE_RELATIONS_TRACE']=$relations}
        $info.Environment['REVGROVE_REVISION_TRACE']=$records
        $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        $probe.Start($info,$repo,$true)
        Wait-HistoryAuditEvent 'history-complete'
        if ($Mode -eq 'Head') {
            Test-HistoryHead
        } elseif ($Mode -eq 'Periods') {
            Invoke-HistoryAuditButton 'open-stats' -Graph
            $whole=Wait-HistoryReport 'stats' 1
            if ($whole.visible -ne 3 -or $whole.statistics.total -ne 7) {throw 'Unexpected full sample.'}
            Invoke-HistoryAuditButton 'stats-week'
            $week=Wait-HistoryReport 'stats' 2
            $report.Week=$week
            if ($week.visible -ne 2 -or $week.statistics.total -ne 3) {throw 'Author table still includes inactive authors.'}
            if (($week.statistics.display_counts -join ',') -ne '2,1') {throw 'Period counts are not in descending order.'}
            Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'revision-entry-0','revision-entry-1' -Absent 'revision-entry-2'
            $ui=Read-HistoryAuditLayout
            if ($ui.Contains('revision-entry-2') -or $ui['revision-entry-1'][1] -ge $ui['revision-entry-0'][1]) {throw 'Period author order is stale.'}
            Invoke-HistoryAuditButton 'revision-entry-1'
            $selected=Wait-HistoryReport 'stats' 3
            if ($selected.statistics.total -ne 2 -or $selected.statistics.author -ne 1 -or $selected.visible -ne 2) {throw 'Wrong author after period sort.'}
            Invoke-HistoryAuditButton 'stats-bar-0'
            $detail=Wait-HistoryReport 'stats-drill' 1
            if ($detail.statistics.rows -ne 2 -or $detail.statistics.first -ne $report.Latest) {throw 'The selected author opened a different bucket.'}
            Invoke-HistoryAuditButton 'stats-month'
            $month=Wait-HistoryReport 'stats' 4
            if ($month.visible -ne 2 -or $month.statistics.total -ne 3 -or $null -ne $month.statistics.author -or
                $month.statistics.rows -or ($month.statistics.display_counts -join ',') -ne '2,1') {throw 'Switching period retained a stale author or drill-down.'}
            Invoke-HistoryAuditButton 'stats-months'
            $back=Wait-HistoryReport 'stats' 5
            if ($back.visible -ne 3 -or ($back.statistics.display_counts -join ',') -ne '4,2,1') {throw 'Full sample counts did not return.'}
            Invoke-HistoryAuditButton 'revision-close'
        } elseif ($Mode -eq 'Invalid') {
            Invoke-HistoryAuditButton 'history-search-mode' -Graph
            Invoke-HistoryAuditButton '全仓 ID'
            Send-SgHistoryQuery $probe $layout $TimeoutSeconds $left -IdTrace $trace
            Wait-HistoryAuditEvent 'history-complete' 2
            $hit=[RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object event -eq 'complete'|Select-Object -Last 1
            if ($hit.selected -ne $left -or $hit.visible -ne 1) {throw 'First query did not locate the unique commit.'}
            $probe.Text('x')
            Wait-HistoryAuditEvent 'error History'
            Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-clear','history-search' -Absent 'commit-0','graph-relations','history-locate','history-select','details' -Focused 'history-search'
            $ui=Read-HistoryAuditLayout
            $report.Stale=@('commit-0','graph-relations','history-locate','history-select','details'|Where-Object {$ui.Contains($_)})
            if ($report.Stale.Count) {throw "Invalid query retained controls for the previous commit $($report.Stale -join ', ')"}
            $probe.Key(0x08)
            Wait-HistoryAuditEvent 'history-complete' 3
            $restored=[RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object event -eq 'complete'|Select-Object -Last 1
            if ($restored.selected -ne $left -or $restored.visible -ne 1) {throw 'Correcting the invalid query lost its target.'}
            Invoke-HistoryAuditButton 'history-clear'
            Wait-HistoryAuditEvent 'history-complete' 4
            Test-InvalidHistoryRegex
            Test-HistoryCopyChoices
            Test-AuthorWidthReset
        } elseif ($Mode -eq 'Deleted') {
            Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'graph-relations','commit-0','graph-row-0' -Absent 'graph-close'
            Invoke-HistoryAuditButton 'graph-relations' -Graph
            Invoke-ParentReview 0
            Invoke-ParentReview 1
            Invoke-ParentReview 2
            Wait-HistoryAuditEvent 'compare-snapshots'
            $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
            while (([RevGroveProbe]::ReadShared($timing) -split '\tcompare-snapshots')[-1] -notmatch '\tdiff-ready') {
                if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'No comparison preview.'}
                $probe.Observe()
                [Threading.Thread]::Sleep(75)
            }
            Invoke-ParentReview 3
            $comparison=Get-HistoryAuditState 'graph-compare'
            if (($comparison.compared -join ',') -cne "$left,$right" -or $comparison.base -cne $left -or $comparison.selected -cne $right) {
                throw 'The displayed comparison is not the pinned pair of merge parents.'
            }
            Wait-HistoryAuditEvent 'inspect-ready rows=[0-9]+ blame=false'
            Invoke-HistoryAuditButton '追溯'
            Wait-HistoryAuditEvent 'inspect-ready rows=[0-9]+ blame=true'
            $commands=@([RevGroveProbe]::ReadRecords($trace)|Where-Object {$_ -match '"event":"start"' -and $_.Contains($name)}|ConvertFrom-Json)
            $report.Follow=@($commands|Where-Object {$_.argv -contains '--follow'}|ForEach-Object {$_.argv -join ' '})
            $report.Blame=@($commands|Where-Object {$_.argv -contains 'blame'}|ForEach-Object {$_.argv -join ' '})
            $events=[RevGroveProbe]::ReadShared($timing)
            if ($report.Blame.Count -ne 1 -or !$report.Blame[0].Contains($left) -or $events -notmatch '\tinspect-ready rows=1 blame=true') {
                throw 'Check the selected file and blame baseline.'
            }
            if ($report.Follow.Count -ne 1 -or !$report.Follow[0].Contains($left) -or $events -notmatch '\tinspect-ready rows=1 blame=false') {
                throw 'Deleted file history did not use the left snapshot.'
            }
        } else {
            $all=Get-HistoryAuditState 'complete'
            Invoke-HistoryAuditButton 'history-scope' -Graph
            Wait-HistoryAuditEvent 'history-complete' 2
            $current=Get-HistoryAuditState 'complete'
            if (!$current.current -or $current.rows -ne 4 -or $current.graph -ne 4) {throw 'Current no longer means HEAD only.'}
            Invoke-HistoryAuditButton 'history-ref-picker' -Graph
            Invoke-HistoryAuditButton 'history-current-upstream'
            if ($Mode -eq 'Upstream') {
                Wait-HistoryAuditEvent 'history-complete' 3
                $pair=Get-HistoryAuditState 'complete'
                $report.Observed=$pair
                if (($pair.tracked -join ',') -ne "$merge,$tracked" -or $pair.graph -ne 5 -or
                    $pair.rows -ne 5 -or $pair.current -or $all.rows -ne 6) {throw 'Unexpected upstream roots or unrelated tip.'}
                Invoke-HistoryAuditButton 'history-search-mode' -Graph
                Invoke-HistoryAuditButton '提交消息'
                Send-SgHistoryQuery $probe $layout $TimeoutSeconds 'upstream-only-target'
                Wait-HistoryAuditEvent 'history-complete' 4
                $hit=Get-HistoryAuditState 'complete'
                if ($hit.selected -ne $tracked -or $hit.visible -ne 1 -or ($hit.tracked -join ',') -ne "$merge,$tracked") {
                    throw 'Search did not use the full configured upstream.'
                }
                Invoke-HistoryAuditButton 'history-clear'
                Wait-HistoryAuditEvent 'history-complete' 5
                $rows=@([RevGroveProbe]::ReadRecords($trace)|Where-Object {$_ -match '"event":"start"'}|ConvertFrom-Json)
                $walks=@($rows|Where-Object {$_.argv -contains 'log' -and ($_.argv -join ' ').Contains("$merge $tracked --")})
                if ($walks.Count -lt 3) {throw 'Expected exact IDs for graph, search and restored graph.'}
                if (@($rows|Where-Object {$_.argv -contains 'fetch' -or $_.argv -contains 'ls-remote'}).Count) {
                    throw 'An upstream view attempted remote access.'
                }
            } else {
                Wait-HistoryAuditEvent 'error History'
                Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'problem','history-scope' -Absent 'graph-relations','history-ref-apply','commit-0'
                $failure=Get-HistoryAuditState 'query-failed'
                $ui=Read-HistoryAuditLayout
                if (!$ui.Contains('problem') -or $failure.visible -or $failure.selected -or $ui.Contains('graph-relations')) {
                    throw 'Missing upstream was silently downgraded to another scope.'
                }
                Invoke-HistoryAuditButton 'history-scope'
                Wait-HistoryAuditEvent 'history-complete' 3
                if ((Get-HistoryAuditState 'complete').rows -ne $all.rows) {throw 'Could not return to all refs.'}
            }
        }
        if ((Get-HistoryAuditSnapshot) -cne $before -or (Invoke-HistoryAuditGit @('status','--porcelain'))) {throw 'Read-only scenario changed checkout.'}
        $report.Passed=$true
    } catch {
        $report.Failure=$_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null=$probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) {$report.ExitCode=$probe.Child.ExitCode}
            }
        } finally {$probe.Dispose()}
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report['ExitCode'] -ne 0) {$report.Passed=$false}
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
    }
    if (!$report.Passed){throw "$Mode did not exit normally."}
    Write-Host "PASS $Mode"
}

foreach ($mode in 'Invalid','Deleted','Upstream','Unset','Gone','Periods','Head') {
    if ($Case -eq 'All' -or $Case -eq $mode) {Test-LocalHistoryAudit $mode}
}
