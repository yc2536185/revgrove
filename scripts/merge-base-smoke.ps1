#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Unique','Multiple','Unrelated','Ancestor','Candidates')][string] $Case = 'All',
    [switch] $Narrow,
    [switch] $Navigation,
    [switch] $Cache,
    [switch] $QuickCache,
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
$base = Join-Path $root ('.local\merge-base-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-BaseCompareProcess([string] $File) {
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
    return $info
}

function Invoke-BaseCompareGit([string[]] $Arguments) {
    $info = New-BaseCompareProcess $git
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

function Wait-BaseCompareEvent([string]$Event, [int]$Count=1) {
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

function Read-BaseCompareLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}

function Invoke-BaseCompareButton([string]$Id, [switch]$Right) {
    # Popup windows occlude the viewer without removing its toolbar from
    # the layout trace. A data event may arrive a frame before dismissal.
    $hidden = switch -Regex ($Id) {
        '^(base-|candidate-|neighbour-)' {break}
        '^graph-(?!relations$)' {'base-close','neighbour-close','candidates-close';break}
        default {'base-close','graph-close','neighbour-close','candidates-close'}
    }
    $previous=''
    $sample=[ordered]@{Control=$Id;Polls=0;Blocked=[ordered]@{};Bounds=$null}
    $report.ButtonFrames.Add($sample)
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        $sample.Polls++
        $v=Read-BaseCompareLayout
        $bounds=$v[$Id]
        $ready=$bounds -and $bounds.Count -eq 4 -and $bounds[2] -gt 4 -and $bounds[3] -gt 4
        foreach ($layer in $hidden) {
            if ($v.Contains($layer)) {
                $sample.Blocked[$layer]=$v[$layer]
                $ready=$false
            }
        }
        if ($ready) {
            $position=$bounds -join ','
            if ($position -ceq $previous) {
                $sample.Bounds=$bounds
                break
            }
            $previous=$position
        } else { $previous='' }
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    if (!$sample.Bounds) {throw "No unobstructed control $Id. See $layout"}
    $probe.Click($sample.Bounds[0], $sample.Bounds[1], $Right.IsPresent)
    $report.Controls.Add($Id)
    [Threading.Thread]::Sleep(145)
}

function Wait-BaseCompareState([string]$Event, [string]$File=$state) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        if (Test-Path -LiteralPath $File) {
            if (!$cursor.ContainsKey($File)) {$cursor[$File]=0}
            try { $rows=[RevGroveProbe]::ReadRecords($File) } catch [IO.IOException] { $rows=@() }
            while ($cursor[$File] -lt $rows.Count) {
                $row=$rows[$cursor[$File]]
                if (!$row.EndsWith('}')) {break}
                $cursor[$File]++
                $entry=$row|ConvertFrom-Json
                if ($Event -eq 'comparison-resumed' -and $entry.event -eq 'complete' -and
                    $entry.selected -eq $baseId -and $entry.compared -and $entry.compared[1] -ne $entry.selected) {
                    $report.Events.Add($entry)
                    throw 'Restored the original diff but selected the unrelated first result instead of the hidden B.'
                }
                if ($Event -eq 'comparison-resumed' -and $entry.event -eq 'filtered' -and
                    $entry.selected -eq $baseId -and !$entry.compared) {
                    $report.Events.Add($entry)
                    throw 'The resumed quick filter replaced a hidden comparison with the first result.'
                }
                if ($entry.event -eq $Event) {
                    $report.Events.Add($entry)
                    Write-Host "$Mode $Event"
                    [Threading.Thread]::Sleep(150)
                    return $entry
                }
                if ($entry.PSObject.Properties["failed"] -and $entry.failed) {throw "Unexpected failure in $Mode, see $state"}
            }
        }
        [Threading.Thread]::Sleep(80)
    }
    throw "Timed out waiting for $Event in $File"
}

function Get-BaseCompareSnapshot {
    $objects=Get-ChildItem -LiteralPath "$repo\.git\objects" -File -Recurse | Sort-Object FullName | ForEach-Object {$_.FullName}
    $snapshot=[ordered]@{
        Objects=$objects
        Head=Invoke-BaseCompareGit @('rev-parse','HEAD')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Refs=Invoke-BaseCompareGit @('show-ref')
        Log=Invoke-BaseCompareGit @('reflog','show','--format=%H','HEAD')
    }
    return ($snapshot|ConvertTo-Json -Compress)
}

function Set-NarrowComparison {
    # Resize can be DPI-virtualized. Measure the client in GPUI's units
    # and wait for the right-hand toolbar to be painted at the same width.
    $width=890
    $height=765
    for ($i=0;$i -lt 4;$i++) {
        $probe.Resize($width,$height)
        [Threading.Thread]::Sleep(250)
        $probe.Observe()
        $client=$probe.ClientSizeDips()
        $report.ClientDips=$client
        $anchor=(Read-BaseCompareLayout)['preferences']
        if ($anchor -and $client[0] -ge 842 -and $client[0] -le 926 -and $client[1] -ge 660) {
            $gap=$client[0]-$anchor[0]-$anchor[2]/2
            if ($gap -ge -1 -and $gap -le 32) {return}
        }
        $width=[int]($width*885/$client[0])
        $height=[int]($height*755/$client[1])
    }
    throw "Narrow layout not painted in the measured client $client"
}

function Assert-ComparisonHeader([bool]$FromBase) {
    $ui=Read-BaseCompareLayout
    $client=$probe.ClientSizeDips()
    $controls=@('toggle-files','viewer-candidates','viewer-bases')
    if ($FromBase) {$controls+='viewer-direct'}
    $controls+=@('swap','leave-compare','diff-focus')
    $edge=0
    foreach ($id in $controls) {
        $rect=$ui[$id]
        if (!$rect -or $rect[2] -lt 5 -or $rect[0]-$rect[2]/2 -lt $edge-1 -or $rect[0]+$rect[2]/2 -gt $client[0]+1) {
            throw "Missing, clipped or overlapping comparison header control $id"
        }
        $edge=$rect[0]+$rect[2]/2
    }
    $start=$ui['toggle-files']
    $report.ButtonSpanDips=$edge-($start[0]-$start[2]/2)
}

function Assert-BaseComparison([string]$Event, [string]$Left, [string]$Right, [int]$Number) {
    $selection=Wait-BaseCompareState $Event $history
    if (($selection.compared -join ',') -cne "$Left,$Right" -or $selection.selected -cne $Right) {
        throw "Unexpected diff target $($selection.compared) or history selection $($selection.selected)"
    }
    $empty=$Left -ceq $Right
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $commands=@([RevGroveProbe]::ReadRecords($trace) | Where-Object {
            $_ -match '"event":"start"' -and $_.Contains($Left) -and $_.EndsWith('}')
        } | ForEach-Object {$_|ConvertFrom-Json} | Where-Object {
            $_.argv -contains 'diff' -and ($_.argv -join ' ').Contains("$Left $Right --")
        })
        $files=@($commands|Where-Object {$_.argv -contains '--name-status'})
        $patches=@($commands|Where-Object {$_.argv -contains '--patch'})
        $frame=[RevGroveProbe]::ReadShared($timing) -split '\tcompare-snapshots'
        if ($files.Count -and $frame.Count -gt $Number) {
            if (($empty -and !$patches.Count) -or ($patches.Count -and
                $frame[$Number] -match '(?s)\tdiff-ready.*\tdiff-layout rows=[1-9]' -and
                @((Read-BaseCompareLayout).Keys -match '^diff-cell-\d+$').Count)) {
                Assert-ComparisonHeader ($Event -eq 'base-compare')
                return
            }
        }
        [Threading.Thread]::Sleep(85)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Git command or rendered patch missing for $Left -> $Right"
}

function Test-ComparisonRoundTrip([string]$Left,[string]$Right,[bool]$Based,[string]$PinA,[string]$PinB) {
    $evictions=@([RevGroveProbe]::ReadRecords($timing) -match "\ttab-evicted$").Count
    $starts=[RevGroveProbe]::ReadRecords($trace).Count
    Invoke-BaseCompareButton 'tab-1'
    $landing=Wait-BaseCompareState 'complete' $history
    if ($landing.selected -ne $otherHead -or $landing.compared) {throw 'Comparison leaked to the second repository.'}
    Invoke-BaseCompareButton 'tab-0'
    Wait-BaseCompareEvent 'tab-evicted' ($evictions+2)
    $returned=Wait-BaseCompareState 'comparison-resumed' $history
    if ($returned.selected -or $returned.visible -ne 1 -or $returned.first -ne $baseId -or
        ($returned.compared -join ',') -cne "$Left,$Right" -or $returned.ancestor_mode -ne $Based) {
        throw 'A reloaded comparison lost its immutable range, direction, mode or hidden selection.'
    }
    if (($Left -eq $baseId -and $returned.base -ne $Left) -or ($Left -ne $baseId -and $returned.base)) {
        throw 'The visible left endpoint is not the actual comparison base.'
    }
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $commands=@([RevGroveProbe]::ReadRecords($trace)|Select-Object -Skip $starts|Where-Object {
            $_ -match '"event":"start"' -and $_.Contains($Left) -and $_.EndsWith('}')
        }|ForEach-Object {$_|ConvertFrom-Json}|Where-Object {
            $_.argv -contains 'diff' -and ($_.argv -join ' ').Contains("$Left $Right --")
        })
        $files=@($commands|Where-Object {$_.argv -contains '--name-status'})
        $patches=@($commands|Where-Object {$_.argv -contains '--patch'})
        if ($files.Count -and ($Left -eq $Right -or $patches.Count)) {break}
        if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'No fresh Git comparison after cache eviction.'}
        [Threading.Thread]::Sleep(75)
    } while ($true)
    Invoke-BaseCompareButton 'graph-relations'
    $relation=Wait-BaseCompareState 'ready' $relations
    if ($relation.id -ne $Right -or ($relation.pair -join ',') -ne "$PinA,$PinB") {
        throw 'Relationships reopened on an unrelated fallback row or lost the original pins.'
    }
    Invoke-BaseCompareButton 'graph-close'
}

function Test-BaseCandidateJump([switch]$FromBase, [switch]$Hidden) {
    # The first visit shows base → B. Later visits show B → A and may
    # have both endpoints hidden by a query that only matches the root.
    $start=[RevGroveProbe]::ReadRecords($trace).Count
    Invoke-BaseCompareButton 'viewer-candidates'
    $lists=Wait-BaseCompareState 'candidates'
    $expectedPair=if ($FromBase) {"$a,$b"} else {"$b,$a"}
    if ($lists.failed -or ($lists.pair -join ',') -cne $expectedPair -or $lists.sides.Count -ne 2) {
        throw 'Missing candidates, substituted base or reversed endpoints.'
    }
    $one=if ($FromBase) {0} else {1}
    $two=1-$one
    if ($lists.sides[$one].total -ne 2 -or $lists.sides[$two].total -ne 4 -or
        $lists.sides[$one].truncated -or $lists.sides[$two].truncated -or
        ($lists.sides[$one].ids -join ',') -cne $left -or ($lists.sides[$two].ids -join ',') -cne "$tip,$right") {
        throw 'The candidate rows include a merge, an equivalent patch or the wrong order.'
    }
    $walks=@([RevGroveProbe]::ReadRecords($trace) | Select-Object -Skip $start | Where-Object {
        $_.Contains('"event":"start"') -and $_.Contains('--cherry-pick') -and $_.EndsWith('}')
    } | ForEach-Object {$_ | ConvertFrom-Json} | Where-Object {
        $_.argv -contains 'log' -and $_.argv -contains '--topo-order' -and
        $_.argv -contains '--no-merges' -and $_.argv -contains '--right-only'
    })
    if ($walks.Count -ne 2 -or $walks.argv -notcontains "$a...$b" -or $walks.argv -notcontains "$b...$a") {
        throw 'Expected two independent right-only Git queries against the original pair.'
    }
    $secondRow=if ($FromBase) {'candidate-b-1'} else {'candidate-a-1'}
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    Wait-SgHistoryFrame $probe $layout $deadline -Present 'candidate-a-0','candidate-b-0',$secondRow,'candidates-close'
    $ui=Read-BaseCompareLayout
    $rowA=$ui['candidate-a-0']
    $rowB=$ui['candidate-b-0']
    if ($rowA[0]+$rowA[2]/2 -gt $rowB[0]-$rowB[2]/2+1) {throw 'The two candidate columns overlap.'}
    $start=[RevGroveProbe]::ReadRecords($trace).Count
    $ticks=[RevGroveProbe]::ReadRecords($timing).Count
    if ($FromBase) {
        $target=$right
        $probe.Key(0x27)
        $probe.Key(0x28)
        $probe.Key(0x0d)
    } elseif ($Hidden) {
        $target=$right
        Invoke-BaseCompareButton 'candidate-a-1'
    } else {
        $target=$tip
        Invoke-BaseCompareButton 'candidate-a-0'
    }
    $event=if ($Hidden -and !$QuickCache) {'complete'} else {'jump'}
    $found=Wait-BaseCompareState $event $history
    if ($found.selected -cne $target -or $found.compared -or $found.base -or $found.ancestor_mode) {
        throw "Expected a single graph selection at $target"
    }
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    Wait-SgHistoryFrame $probe $layout $deadline -Present 'history-back' -Absent 'viewer-candidates','candidates-close'
    do {
        $probe.Observe()
        $diff=@([RevGroveProbe]::ReadRecords($trace) | Select-Object -Skip $start | Where-Object {
            $_.Contains('"event":"start"') -and $_.Contains($target) -and $_.EndsWith('}')
        } | ForEach-Object {$_ | ConvertFrom-Json} | Where-Object {
            $_.argv -contains 'diff-tree' -and $_.argv -contains $target
        })
        $frames=([RevGroveProbe]::ReadRecords($timing) | Select-Object -Skip $ticks) -join "`n"
        if ($diff.Count -ge 2 -and $diff.argv -contains '--name-status' -and $diff.argv -contains '--patch' -and
            $frames -match '(?s)\tdiff-ready.*\tdiff-layout rows=[1-9]' -and
            @((Read-BaseCompareLayout).Keys -match '^diff-cell-\d+$').Count) {break}
        if ($probe.Clock.Elapsed.TotalSeconds -gt $deadline) {throw "No fresh, painted single-commit patch for $target"}
        [Threading.Thread]::Sleep(75)
    } while ($true)
    Invoke-BaseCompareButton 'history-back'
    $return=Wait-BaseCompareState 'recalled' $history
    $range=if ($FromBase) {"$chosen,$b"} else {"$b,$a"}
    if (($return.compared -join ',') -cne $range -or $return.ancestor_mode -ne $FromBase.IsPresent) {
        throw 'Back lost the active comparison direction or chosen base.'
    }
    if ($Hidden) {
        if ($return.visible -ne 1 -or $return.first -ne $baseId -or $return.selected -or $return.base) {
            throw 'Back replaced the hidden endpoints or lost the original query.'
        }
    } elseif ("$($return.base),$($return.selected)" -cne $range) {
        throw 'The restored graph rows do not match the displayed comparison.'
    }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'viewer-candidates','viewer-bases'
}

function Test-LocalBaseCompare([string]$Mode) {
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
    $state=Join-Path $dir 'merge-base.jsonl'
    $cursor=@{}
    $history=Join-Path $dir 'history.jsonl'
    $relations=Join-Path $dir 'relations.jsonl'
    $trace=Join-Path $dir 'git.jsonl'
    $report=[ordered]@{
        Mode=$Mode
        Passed=$false
        Events=[Collections.Generic.List[object]]::new()
        Controls=[Collections.Generic.List[string]]::new()
        ButtonFrames=[Collections.Generic.List[object]]::new()
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
    }
    $probe=[RevGroveProbe]::new()
    try {
        $null=Invoke-BaseCompareGit @('init','-q','-b','main','.')
        if ([IO.Path]::GetFullPath((Invoke-BaseCompareGit @('rev-parse','--show-toplevel'))) -ne $repo) {
            throw 'Unexpected fixture root.'
        }
        $null=Invoke-BaseCompareGit @('config','--local','user.name','BaseCompare UI')
        $null=Invoke-BaseCompareGit @('config','--local','user.email','review@example.invalid')
        $null=Invoke-BaseCompareGit @('config','--local','core.autocrlf','false')
        $seed=Join-Path $repo 'seed.txt'
        [IO.File]::WriteAllText($seed,'original')
        $null=Invoke-BaseCompareGit @('add','seed.txt')
        $null=Invoke-BaseCompareGit @('commit','-qm','Initial')
        $baseId=Invoke-BaseCompareGit @('rev-parse','HEAD')
        $null=Invoke-BaseCompareGit @('switch','-qc','topic')
        if ($Mode -eq 'Candidates') {
            [IO.File]::WriteAllText((Join-Path $repo 'shared.txt'),'same patch')
            $null=Invoke-BaseCompareGit @('add','shared.txt')
            $null=Invoke-BaseCompareGit @('commit','-qm','Equivalent A')
        }
        [IO.File]::WriteAllText((Join-Path $repo '左侧.txt'),'A')
        $null=Invoke-BaseCompareGit @('add','-A')
        $null=Invoke-BaseCompareGit @('commit','-qm','Left only')
        $left=Invoke-BaseCompareGit @('rev-parse','HEAD')
        $null=Invoke-BaseCompareGit @('switch','-q','main')
        if ($Mode -eq 'Candidates') {
            [IO.File]::WriteAllText((Join-Path $repo 'shared.txt'),'same patch')
            $null=Invoke-BaseCompareGit @('add','shared.txt')
            $null=Invoke-BaseCompareGit @('commit','-qm','Equivalent B')
        }
        [IO.File]::WriteAllText((Join-Path $repo '右侧.txt'),'B')
        $null=Invoke-BaseCompareGit @('add','-A')
        $null=Invoke-BaseCompareGit @('commit','-qm','Right only')
        $right=Invoke-BaseCompareGit @('rev-parse','HEAD')
        [IO.File]::WriteAllText($seed,'later')
        $null=Invoke-BaseCompareGit @('commit','-qam','Right again')
        $tip=Invoke-BaseCompareGit @('rev-parse','HEAD')
        $tree=Invoke-BaseCompareGit @('rev-parse','HEAD^{tree}')
        $a=$left
        $b=$tip
        $expected=@($baseId)
        switch ($Mode) {
            Candidates {
                # A has one equivalent patch and one unique commit. B adds a
                # second unique commit and an otherwise redundant merge.
                $b=Invoke-BaseCompareGit @('commit-tree',$tree,'-p',$tip,'-p',$baseId,'-m','Merge on B')
            }
            Multiple {
                # Crossed merge parents, deliberately distinct trees in both directions.
                $a=Invoke-BaseCompareGit @('commit-tree',"$baseId^{tree}",'-p',$left,'-p',$right,'-m','one merge')
                $b=Invoke-BaseCompareGit @('commit-tree',$tree,'-p',$right,'-p',$left,'-m','other merge')
                $expected=@(@($left,$right)|Sort-Object)
            }
            Unrelated {
                $b=Invoke-BaseCompareGit @('commit-tree',$tree,'-m','unrelated root')
                $expected=@()
            }
            Ancestor {
                $a=$tip
                $b=$right
                $expected=@($right)
            }
        }
        $merge=Invoke-BaseCompareGit @('commit-tree',$tree,'-p',$a,'-p',$b,'-m','Inspect parents')
        $null=Invoke-BaseCompareGit @('update-ref','refs/heads/main',$merge,$tip)
        $before=Get-BaseCompareSnapshot
        $info=New-BaseCompareProcess $exe
        $info.Environment['TMP']=$tempDir
        $info.Environment['TEMP']=$tempDir
        $info.Environment['REVGROVE_DATA_DIR']=$data
        $info.Environment['REVGROVE_TIMINGS']=$timing
        $info.Environment['REVGROVE_BASE_TRACE']=$state
        $info.Environment['REVGROVE_HISTORY_TRACE']=$history
        $info.Environment['REVGROVE_RELATIONS_TRACE']=$relations
        $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        if ($Cache -or $QuickCache) {
            $other=Join-Path $dir 'other'
            $null=New-Item -ItemType Directory -Path $other
            $null=Invoke-BaseCompareGit @('-C',$other,'init','-q','-b','second','.')
            [IO.File]::WriteAllText((Join-Path $other 'secondary.txt'),'independent checkout')
            $null=Invoke-BaseCompareGit @('-C',$other,'add','secondary.txt')
            $null=Invoke-BaseCompareGit @('-C',$other,'-c','user.name=Second','-c','user.email=second@example.invalid','commit','-qm','Different history')
            $otherHead=Invoke-BaseCompareGit @('-C',$other,'rev-parse','HEAD')
            $otherIndex=(Get-FileHash -LiteralPath "$other\.git\index").Hash
            @{warm_tabs=1;tabs=@($repo,$other);active=0}|ConvertTo-Json -Compress |
                Set-Content -LiteralPath "$data\session.json" -Encoding utf8NoBOM
            $probe.Start($info,'',$true)
        } else {$probe.Start($info,$repo,$true)}
        Wait-BaseCompareEvent 'history-complete'
        if ($Navigation) {
            Invoke-BaseCompareButton 'history-parent'
            $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
            while (!(Read-BaseCompareLayout).Contains('neighbour-item-1')) {
                if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'No merge-parent chooser.'}
                $probe.Observe()
                [Threading.Thread]::Sleep(65)
            }
            $probe.Key(0x28)
            $probe.Key(0x0d)
            if ((Wait-BaseCompareState 'graph-jump' $history).selected -ne $b) {throw 'Lost the second parent.'}
            Invoke-BaseCompareButton 'history-child'
            # The Ancestor fixture has two direct children of B. Its merge
            # precedes A in topological order and requires an explicit choice.
            if ($Mode -eq 'Ancestor') {Invoke-BaseCompareButton 'neighbour-item-0'}
            if ((Wait-BaseCompareState 'graph-jump' $history).selected -ne $merge) {throw 'Wrong direct child.'}
            Invoke-BaseCompareButton 'history-parent'
            Invoke-BaseCompareButton 'neighbour-close'
        }
        if ($Narrow) {Set-NarrowComparison}
        Invoke-BaseCompareButton 'graph-relations'
        $parents=Wait-BaseCompareState 'ready' $relations
        if ($parents.id -cne $merge -or ($parents.parents -join ',') -cne "$a,$b") {throw 'Unexpected fixture topology.'}
        Invoke-BaseCompareButton 'graph-parent-a-0'
        Invoke-BaseCompareButton 'graph-parent-b-1'
        Invoke-BaseCompareButton 'graph-bases'
        $ready=Wait-BaseCompareState 'ready'
        if ($ready.failed -or $ready.a -cne $a -or $ready.b -cne $b -or ($ready.bases -join ',') -cne ($expected -join ',')) {
            throw 'Unexpected bases or reversed endpoints.'
        }
        if ($expected.Count -ne 1 -and ($null -ne $ready.chosen -or (Read-BaseCompareLayout).Contains('base-apply'))) {
            throw 'An ambiguous or absent base was selected automatically.'
        }
        if ($expected.Count -eq 1 -and $ready.chosen -cne $expected[0]) {throw 'Unique base was lost.'}
        if ($Mode -eq 'Unique') {
            if ($ready.left -ne 1 -or $ready.right -ne 2) {throw 'Unexpected divergent counts.'}
            Invoke-BaseCompareButton 'base-swap'
            $swap=Wait-BaseCompareState 'swap'
            if ($swap.a -cne $b -or $swap.b -cne $a -or $swap.left -ne 2 -or $swap.right -ne 1) {throw 'Counts did not follow the swapped pair.'}
            $probe.Key(0x1b)
            Invoke-BaseCompareButton 'graph-bases'
            $resume=Wait-BaseCompareState 'ready'
            if ($resume.a -cne $a -or $resume.b -cne $b) {throw 'Cancelling wrote pending pins.'}
        }
        if ($Mode -eq 'Unrelated') {
            Invoke-BaseCompareButton 'base-direct'
            Assert-BaseComparison 'direct-compare' $a $b 1
            Invoke-BaseCompareButton 'swap'
            Assert-BaseComparison 'direct-compare' $b $a 2
        } else {
            $chosen=$expected[0]
            if ($Mode -eq 'Multiple') {
                Invoke-BaseCompareButton 'base-choice-1'
                $choice=Wait-BaseCompareState 'choose'
                $chosen=$expected[1]
                if ($choice.chosen -cne $chosen) {throw 'The second best base was lost.'}
            }
            Invoke-BaseCompareButton 'base-apply'
            Assert-BaseComparison 'base-compare' $chosen $b 1
            if ($Mode -eq 'Candidates') {
                if ($ready.left -ne 2 -or $ready.right -ne 4) {throw 'The raw reachability counts changed.'}
                Test-BaseCandidateJump -FromBase
            } elseif ($Mode -eq 'Multiple') {
                Invoke-BaseCompareButton 'viewer-candidates'
                $empty=Wait-BaseCompareState 'candidates'
                if ($empty.failed -or ($empty.pair -join ',') -cne "$a,$b" -or $empty.sides.Count -ne 2) {
                    throw 'The candidate list replaced a cross-merge endpoint with the chosen base.'
                }
                foreach ($side in $empty.sides) {
                    if ($side.total -ne 1 -or $side.ids.Count -or $side.truncated) {
                        throw 'Merge-only sides must retain raw counts and have no candidates.'
                    }
                }
                $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
                Wait-SgHistoryFrame $probe $layout $deadline -Present 'candidates-close' -Absent 'candidate-a-0','candidate-b-0'
                $probe.Key(0x0d)
                $probe.Key(0x1b)
                Wait-SgHistoryFrame $probe $layout $deadline -Present 'viewer-candidates','viewer-direct' -Absent 'candidates-close'
            }
            Invoke-BaseCompareButton 'commit-0'
            $away=Wait-BaseCompareState 'visit' $history
            if ($away.selected -cne $merge -or $away.compared) {throw 'Navigating away retained a stale comparison.'}
            Invoke-BaseCompareButton 'history-back'
            $back=Wait-BaseCompareState 'recalled' $history
            # Equal endpoints still compare two identical objects. There is
            # only one selected row and no second highlighted base row.
            $expectedBaseRow=if ($chosen -cne $b) { $chosen } else { $null }
            if (($back.compared -join ',') -cne "$chosen,$b" -or !$back.ancestor_mode -or
                $back.base -cne $expectedBaseRow -or $back.selected -cne $b) {
                throw 'History Back lost the selected base or the comparison mode.'
            }
            $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
            Wait-SgHistoryFrame $probe $layout $deadline -Present 'viewer-direct','viewer-bases','leave-compare'
            Invoke-BaseCompareButton 'viewer-bases'
            $resumed=Wait-BaseCompareState 'ready'
            if ($resumed.a -cne $a -or $resumed.b -cne $b) {throw 'Back replaced the original A with the chosen base.'}
            Invoke-BaseCompareButton 'base-close'
            Invoke-BaseCompareButton 'swap'
            Assert-BaseComparison 'base-compare' $chosen $a 2
            Invoke-BaseCompareButton 'viewer-direct'
            Assert-BaseComparison 'direct-compare' $b $a 3
            if ($Mode -eq 'Candidates') {Test-BaseCandidateJump}
        }
        Invoke-BaseCompareButton 'graph-relations'
        $pins=Wait-BaseCompareState 'ready' $relations
        if (!$pins.pinned[0] -or !$pins.pinned[1] -or ($pins.pair -join ',') -cne "$b,$a") {throw 'Pinned pair did not follow direction.'}
        Invoke-BaseCompareButton 'graph-close'
        Invoke-BaseCompareButton 'viewer-bases'
        $again=Wait-BaseCompareState 'ready'
        if ($again.a -cne $b -or $again.b -cne $a) {throw 'Viewer used a displayed base as the new A endpoint.'}
        Invoke-BaseCompareButton 'base-close'
        Invoke-BaseCompareButton 'leave-compare'
        # The displayed B is in the unrestricted history at this point.
        # Require the ordinary commit view before changing the search mode.
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-search-mode','history-search' -Absent 'base-close','graph-close','leave-compare','viewer-bases','compare-endpoint-a','compare-endpoint-b'
        if ($Navigation -or $Cache -or $QuickCache) {
            Invoke-BaseCompareButton 'history-search-mode'
            if ($QuickCache) {
                Invoke-BaseCompareButton '已加载'
                Send-SgHistoryQuery $probe $layout $TimeoutSeconds 'Initial'
                $isolated=Wait-BaseCompareState 'filtered' $history
            } else {
                Invoke-BaseCompareButton '全仓 ID'
                Send-SgHistoryQuery $probe $layout $TimeoutSeconds $baseId -IdTrace $trace
                $isolated=Wait-BaseCompareState 'complete' $history
            }
            if ($isolated.visible -ne 1 -or $isolated.selected -ne $baseId -or $isolated.compared) {throw 'Wrong search scope or stale comparison.'}
            Invoke-BaseCompareButton 'graph-relations'
            $null=Wait-BaseCompareState 'ready' $relations
            Invoke-BaseCompareButton 'graph-compare'
            $hidden=Wait-BaseCompareState 'graph-compare' $history
            if ($hidden.selected -or ($hidden.compared -join ',') -ne "$b,$a") {throw 'Expected two hidden endpoints.'}
            if ($Cache -or $QuickCache) {Test-ComparisonRoundTrip $b $a $false $b $a}
            if ($Mode -eq 'Candidates') {Test-BaseCandidateJump -Hidden}
            Invoke-BaseCompareButton 'leave-compare'
            $found=Wait-BaseCompareState $(if ($QuickCache) {'jump'}else{'complete'}) $history
            if ($found.selected -ne $a -or $found.compared -or $found.first -ne $merge -or $found.tip) {
                throw 'Returning from comparison lost the original B or the surrounding graph.'
            }
            Invoke-BaseCompareButton 'history-back'
            $back=Wait-BaseCompareState 'recalled' $history
            if ($back.selected -or $back.visible -ne 1 -or ($back.compared -join ',') -ne "$b,$a") {
                throw 'Back lost the hidden comparison.'
            }
            if ($Cache -or $QuickCache) {
                Invoke-BaseCompareButton 'history-forward'
                $next=Wait-BaseCompareState 'recalled' $history
                if ($next.selected -ne $a -or $next.compared) {throw 'Forward lost B.'}
                Invoke-BaseCompareButton 'history-back'
                $null=Wait-BaseCompareState 'recalled' $history
                if ($Mode -ne 'Unrelated') {
                    Invoke-BaseCompareButton 'viewer-bases'
                    $null=Wait-BaseCompareState 'ready'
                    if ($Mode -eq 'Multiple') {Invoke-BaseCompareButton 'base-choice-1'}
                    Invoke-BaseCompareButton 'base-apply'
                    $null=Wait-BaseCompareState 'base-compare' $history
                    Test-ComparisonRoundTrip $chosen $a $true $b $a
                    Invoke-BaseCompareButton 'swap'
                    $null=Wait-BaseCompareState 'base-compare' $history
                    Test-ComparisonRoundTrip $chosen $b $true $a $b
                    $probe.Key(0x74)
                    $refresh=Wait-BaseCompareState 'comparison-resumed' $history
                    if ($refresh.selected -or !$refresh.ancestor_mode -or ($refresh.compared -join ',') -ne "$chosen,$b") {
                        throw 'F5 changed the active comparison.'
                    }
                    Invoke-BaseCompareButton 'viewer-direct'
                    $direct=Wait-BaseCompareState 'direct-compare' $history
                    if ($direct.ancestor_mode -or ($direct.compared -join ',') -ne "$a,$b") {throw 'Direct comparison lost the real A after eviction.'}
                }
                if ((Invoke-BaseCompareGit @('-C',$other,'rev-parse','HEAD')) -ne $otherHead -or
                    (Get-FileHash -LiteralPath "$other\.git\index").Hash -ne $otherIndex -or
                    (Invoke-BaseCompareGit @('-C',$other,'status','--porcelain'))) {throw 'Second repository changed.'}
            }
        }
        if ((Get-BaseCompareSnapshot) -cne $before -or (Invoke-BaseCompareGit @('status','--porcelain'))) {
            throw 'Read-only mode changed the index, objects, refs, reflog or worktree.'
        }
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

foreach ($mode in 'Unique','Multiple','Unrelated','Ancestor','Candidates'){
    if ($Case -eq 'All' -or $Case -eq $mode) {Test-LocalBaseCompare $mode}
}
