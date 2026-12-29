#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Visible','Hidden','Pinned','Links','References')][string] $Case = 'All',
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
$base = Join-Path $root ('.local\compare-selection-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-SnapshotCheckProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['USERPROFILE']=$homeDir
    $vars['TEMP']=$tempDir
    $vars['TMP']=$tempDir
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

function Invoke-SnapshotCheckGit([string[]] $Arguments) {
    $info = New-SnapshotCheckProcess $git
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

function Wait-SnapshotCheckEvent([string]$Event, [int]$Count=1) {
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

function Read-SnapshotCheckLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}

function Invoke-SnapshotCheckButton(
    [string]$Id, [switch]$Right, [switch]$CheckOnly, [switch]$Enter,
    [ValidateSet('commit-info-ready','diff-ready')][string]$WaitFor, [switch]$PassBounds
) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    # History controls remain in the layout behind an occluding plan.
    # Guard just these modal transitions, not the rapid message gestures.
    $with=@()
    $without=@('palette-input','dismiss-palette')
    $covers='graph-close','base-close','close-hub','compare-ref-close','plan-cancel','history-options-close',
        'history-mark-done','history-mark-copy','history-ref-cancel'
    $noPopup=$covers+'commit-info'+'commit-rail'+'commit-head'
    if ($PassBounds -and !$CheckOnly) {throw 'Only a read-only check can return control bounds.'}
    if ($Id -cmatch '^commit-(\d+)$') {
        $with=@("graph-row-$($Matches[1])",'history-select','details')
        $without+=$noPopup
        if ($Right) {
            if ($Id -cne "commit-$bRow" -or $ids[$bRow] -cne $b -or $b -ceq $head) {throw 'Expected the non-HEAD topic commit.'}
            # Returning from the metadata card starts a deferred file read.
            # The graph row keeps its bounds but the old detail generation
            # cannot authorize its menu. Wait for the actual file view.
            $without+='show-commit-files','commit-hosted','commit-message-links','leave-compare','diff-loading','diff-read-failed'
            if ($Mode -eq 'Links') {
                $with+='diff-empty-commit','empty-commit-details'
                $without+='file-0'
            } else {
                $with+='file-0','diff-focus'
                $without+='diff-empty-commit'
            }
        }
    }
    switch ($Id) {
        'details' {$with='history-select','commit-0'; $without+=$noPopup+'show-commit-files'}
        'commit-message-links' {$with='details','show-commit-files','commit-hosted'; $without+=$noPopup+'retry-details'}
        'show-commit-files' {
            $with='details','commit-hosted','history-select'
            $without+=$noPopup+'retry-details'+'diff-empty-commit'
            if ($CheckOnly) {$without+='commit-message-links'} else {$with+='commit-message-links'}
        }
        'commit-head' {
            $with='commit-info','commit-rail','commit-parent','compare'
            $without+=$covers
            if ($Mode -eq 'Links') {
                $with+='copy-id','copy-id-subject','copy-commit-message'
                $without+='commit-branch','commit-mail','commit-tag','reset-commit'
            }
        }
        'compare-endpoint-a' {$with='leave-compare','swap','compare-endpoint-b'; $without+=$noPopup}
        'history-search-mode' {
            $with='history-search','history-select','details'
            $without+=$noPopup+'leave-compare'+'history-clear'
        }
        '全仓 ID' {
            $with='history-search','history-options-close','history-search-mode'
            $without+='close-hub','base-close','commit-rail','graph-close'
        }
        'manage-branches' {
            if ($Mode -in 'Links','Hidden') {
                $with='history-search','history-clear','commit-0','history-select'
                $without+=$noPopup+'commit-1'+'leave-compare'
            }
        }
        'history-forward' {
            if ($Mode -eq 'Links') {
                $with='leave-compare','compare-endpoint-b','history-clear'
                $without+=$noPopup
            }
        }
        # Only main is checked out in these fixtures. Its detail card can
        # briefly occupy the very same action coordinates as topic's card.
        'hub-row-1' {
            if ($Mode -in 'Hidden','Links') {
                $with='hub-filter','close-hub','ref-compare','ref-tree-details'
                $without+='base-close','compare-ref-close'
            }
        }
        'ref-compare' {
            $with='hub-filter','close-hub','hub-row-1'
            $without+='ref-tree-details','compare-ref-close','compare-ref-filter'
        }
        'ref-compare-other' {if (!$CheckOnly) {$without+='ref-tree-details'}}
        'highlight' {
            $with='leave-compare','history-search'
            $without+='close-hub','hub-filter','base-close','commit-info','history-options-close'
        }
        '所选祖先' {$with='highlight','history-options-close'; $without+='close-hub','base-close'}
        'base-apply' {$with='base-close','base-swap'; $without+='close-hub','compare-ref-close'}
        'base-close' {$with='base-apply','base-swap'; $without+='close-hub','compare-ref-close'}
        'history-back' {$with=@('history-search'); $without+='base-close','close-hub','compare-ref-close','history-options-close'}
        'viewer-bases' {$with='leave-compare','swap'; $without+='base-close','graph-close','close-hub','plan-cancel'}
        'viewer-direct' {$with='leave-compare','swap'; $without+='base-close','graph-close','close-hub'}
        'swap' {$with='leave-compare','viewer-direct'; $without+='base-close','graph-close','close-hub'}
        'compare-endpoint-b' {$with='leave-compare','swap','compare-endpoint-a'; $without+=$noPopup+'hub-filter'}
        'compare-endpoint-base' {$with='leave-compare','viewer-direct','compare-endpoint-b'; $without+=$noPopup}
        'plan-preview'    { $with='plan-cancel','text-input-ready'; $without+='plan-confirm' }
        'plan-confirm'    { $with=@('plan-cancel'); $without+='plan-preview' }
        'plan-cancel'     { $with=@('plan-confirm'); $without+='plan-preview' }
        'graph-relations' { $with=@('history-select'); $without+='plan-cancel','plan-confirm','plan-preview','graph-close','base-close' }
        'graph-close'     { $with='graph-swap','graph-refresh'; $without+='plan-cancel','base-close' }
        'graph-focus-a-0' {$with='graph-close','graph-swap','graph-refresh'; $without+='plan-cancel','base-close'}
        'graph-focus-b-0' {$with='graph-close','graph-swap','graph-refresh'; $without+='plan-cancel','base-close'}
    }
    # The history toolbar continues to be painted under both the manager and
    # its B picker. Restrict these guards to References so the deliberate
    # rapid link gestures in other cases keep their original timing.
    $candidate=$Id -cmatch '^compare-ref-item-\d+$'
    if ($Enter -and (!$candidate -or $Right -or $CheckOnly)) {throw 'Enter requires one reference result.'}
    if ($Mode -eq 'References') {
        $outside='close-hub','hub-filter','compare-ref-close','compare-ref-filter','base-close','graph-close','所选祖先'
        switch -Regex ($Id) {
            '^manage-(branches|tags)$' {
                $with='history-search','commit-0'; $without+=$outside; break
            }
            '^(hub-row-\d+|ref-compare-other|ref-upstream-notice|close-hub)$' {
                $with='hub-filter','close-hub','ref-compare-other'
                $without+='compare-ref-close','compare-ref-filter','base-close'; break
            }
            '^(ref-include|ref-(compare|include|exclude)-upstream)$' {
                $with='hub-filter','close-hub','ref-compare-upstream','ref-include-upstream','ref-exclude-upstream'
                $without+='compare-ref-close','compare-ref-filter'; break
            }
            '^compare-ref-(close|filter|item-\d+)$' {
                $with='compare-ref-filter','compare-ref-close'
                $without+='hub-filter','close-hub','ref-compare-other'
                if ($candidate) {$with+='text-input-ready'}
                break
            }
            '^base-apply$' {$with='base-close','base-swap'; $without+='close-hub','compare-ref-close'; break}
            '^(swap|viewer-bases|viewer-direct|history-search|history-clear|highlight)$' {
                $with='leave-compare','history-search-mode','history-search'
                $without+=$outside
                if ($Id -in 'history-search','highlight') {$without+='history-clear'}
                break
            }
            '^history-(back|forward)$' {$with=@('history-search'); $without+=$outside; break}
        }
    }
    if ($with.Count) {
        $paint=[ordered]@{Control=$Id;CheckOnly=[bool]$CheckOnly;BlockedBy=[ordered]@{};Target=$null;Client=$null}
        $report.ModalFrames.Add($paint)
        $previous=''
    }
    do {
        $probe.Observe()
        $frame=Read-SnapshotCheckLayout
        if ($null -eq $probe.WindowMs -or !$frame.Count) {
            $previous=''
            [Threading.Thread]::Sleep(65)
            continue
        }
        $bounds=$frame[$Id]
        $ready=$bounds -and $bounds.Count -eq 4 -and $bounds[2] -gt 4 -and $bounds[3] -gt 4
        if ($with.Count) {
            $client=$probe.ClientSizeDips()
            foreach ($key in $without) {
                if ($frame.Contains($key)) { $paint.BlockedBy[$key]=$frame[$key]; $ready=$false }
            }
            $signature=$client -join ','
            foreach ($key in (@($Id)+$with)) {
                $box=$frame[$key]
                if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4 -or
                    $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {
                    $ready=$false
                    break
                }
                $signature+='/'+($box -join ',')
            }
            if ($candidate -and $ready) {
                $found=@($frame.Keys -cmatch '^compare-ref-item-')
                $field=$frame['compare-ref-filter']
                $handler=$frame['text-input-ready']
                $ready=$found.Count -eq 1 -and $found[0] -ceq $Id -and
                    [math]::Abs($handler[0]-$field[0])+2 -lt $field[2]/2 -and
                    [math]::Abs($handler[1]-$field[1])+2 -lt $field[3]/2
            }
            if (!$ready) { $previous='' }
            elseif ($previous -cne $signature) { $previous=$signature; $ready=$false }
            else { $paint.Target=$bounds; $paint.Client=$client }
        }
        if ($ready) {
            if ($Enter) {
                $probe.Key(0x0d)
                $report.Controls.Add("$Id-enter")
                return
            }
            $pairedFilter=$Mode -eq 'References' -and !$CheckOnly -and $Id -in 'ref-include-upstream','ref-exclude-upstream'
            if ($pairedFilter) {
                $prior=@([RevGroveProbe]::ReadRecords($timing) -match '\tupstream-filter$').Count
            }
            if ($WaitFor) {
                $beforeRead=@([RevGroveProbe]::ReadRecords($timing) -match "\t$WaitFor$").Count
            }
            if (!$CheckOnly) {$probe.Click($bounds[0], $bounds[1], $Right.IsPresent)}
            $report.Controls.Add($Id)
            if ($PassBounds) {return ,$bounds}
            if ($WaitFor) {Wait-SnapshotCheckEvent $WaitFor ($beforeRead+1)}
            if ($pairedFilter) {
                Wait-SnapshotCheckEvent 'upstream-filter' ($prior+1)
            }
            if ($Mode -eq 'References' -and !$CheckOnly -and ($pairedFilter -or $Id -in 'close-hub','ref-include')) {
                Wait-SgHistoryFrame $probe $layout $until -Present 'history-search','history-search-mode' -Absent 'hub-filter','close-hub','ref-compare-other','compare-ref-filter','compare-ref-close'
            } elseif ($Id -eq 'graph-relations') {
                Wait-SgHistoryFrame $probe $layout $until -Present 'graph-close','graph-refresh' -Absent 'plan-cancel'
            } elseif ($Id -in 'graph-close','plan-cancel') {
                Wait-SgHistoryFrame $probe $layout $until -Present 'graph-relations','history-select' -Absent 'graph-close','plan-cancel','plan-confirm','plan-preview','palette-input','dismiss-palette'
            } elseif ($Id -eq 'commit-head') {
                Wait-SgHistoryFrame $probe $layout $until -Present 'leave-compare','swap','compare-endpoint-a','compare-endpoint-b' -Absent $noPopup
            } elseif ($Id -in 'compare-endpoint-a','compare-endpoint-b','compare-endpoint-base') {
                Wait-SgHistoryFrame $probe $layout $until -Present 'details','history-back','history-select' -Absent ($noPopup+'leave-compare')
            }
            [Threading.Thread]::Sleep(145)
            return
        }
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No visible control $Id. See $layout"
}


function Wait-SnapshotCheckState([string]$Event, [string]$File=$state) {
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
                if ($entry.event -eq $Event) {
                    $report.Events.Add($entry)
                    if ($File -eq $relations -and $Event -eq 'ready' -and ($entry.failed -or !$entry.ready)) {
                        throw "Relationship lookup failed in $Mode. See $File"
                    }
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

function Get-SnapshotCheckSnapshot {
    $objects=Get-ChildItem -LiteralPath "$repo\.git\objects" -File -Recurse | Sort-Object FullName | ForEach-Object {$_.FullName}
    $snapshot=[ordered]@{
        Objects=$objects
        Head=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
        Branch=Invoke-SnapshotCheckGit @('symbolic-ref','HEAD')
        Config=(Get-FileHash -LiteralPath "$repo\.git\config").Hash
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Refs=Invoke-SnapshotCheckGit @('show-ref')
        Log=Invoke-SnapshotCheckGit @('reflog','show','--format=%H','HEAD')
    }
    return ($snapshot|ConvertTo-Json -Compress)
}

function Wait-SnapshotPalette([string] $Name, [ValidateSet('Closed','Input','Query','Edited')] [string] $Stage) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        $ui = Read-SnapshotCheckLayout
        $hasInput = $ui.Contains('palette-input')
        $hasDismiss = $ui.Contains('dismiss-palette')
        $hasQuery = $ui.Contains("palette-query-$Name")
        if ($Stage -eq 'Closed') {
            # The toolbar itself is also painted behind a modal. Require a
            # real frame with the old popup and preview gone before clicking.
            if ($ui.Contains('palette') -and !$hasInput -and !$hasDismiss -and !$ui.Contains('plan-cancel')) {
                return $ui
            }
        } elseif ($ui.Contains('plan-cancel')) {
            throw "Unexpected action form while checking $Name at $Stage."
        } elseif ($hasInput -and $hasDismiss) {
            $field=$ui['palette-input']
            $handler=$ui['text-input-ready']
            $focused=$handler -and $handler.Count -eq 4 -and $handler[2] -gt 2 -and $handler[3] -gt 2 -and
                [Math]::Abs($handler[0]-$field[0])+2 -le $field[2]/2 -and
                [Math]::Abs($handler[1]-$field[1])+2 -le $field[3]/2
            if (($Stage -eq 'Input' -and $focused) -or ($Stage -eq 'Query' -and $hasQuery) -or ($Stage -eq 'Edited' -and !$hasQuery)) {
                return $ui
            }
        }
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    $rows = @($ui.Keys -match '^palette-row-\d+$').Count
    throw "No $Stage paint for $Name (input=$hasInput, committed=$hasQuery, rows=$rows). See $layout"
}

function Get-SnapshotCommandTargets([int] $Start) {
    [RevGroveProbe]::ReadRecords($trace) | Select-Object -Skip $Start | Where-Object {
        $_ -match '"event":"start"' -and $_.Contains('rev-parse') -and $_.EndsWith('}')
    } | ForEach-Object {
        foreach ($arg in ($_ | ConvertFrom-Json).argv) {
            if ($arg -cmatch '^([0-9a-f]{40}|[0-9a-f]{64})\^\{commit\}$') { $Matches[1] }
        }
    } | Sort-Object -Unique
}

function Test-SnapshotCommands([string]$Expected,[string]$Phase){
    # BranchHere and TagHere are the exact command routes used by the
    # SourceGit-style keyboard bindings. Preview only. Never confirm.
    foreach ($name in 'BranchHere','TagHere') {
        $start=[RevGroveProbe]::ReadRecords($trace).Count
        $null=Wait-SnapshotPalette $name 'Closed'
        Invoke-SnapshotCheckButton 'palette'
        $null=Wait-SnapshotPalette $name 'Input'
        $probe.Text(">$name")
        $ui=Wait-SnapshotPalette $name 'Query'
        $command="palette-command-$name"
        $rows=@($ui.Keys -match '^palette-row-\d+$')
        $commands=@($ui.Keys -match '^palette-command-(BranchHere|TagHere)$')
        $record=[ordered]@{Phase=$Phase;Name=$name;QueryPainted=$true;Rows=$rows.Count;Commands=$commands}
        $report.PreviewTargets.Add($record)
        if (!$Expected) {
            if ($ui.Contains($command)) {throw "$name was enabled despite the hidden comparison target."}
            if ($rows.Count -or $commands.Count) {throw "Unexpected palette result for hidden $name."}
            # Both keys are posted to the same window. The next edit must
            # remove the exact query marker while keeping the palette open.
            # This proves Enter did not navigate or open an action form.
            $probe.Key(0x0d)
            $probe.Key(0x08)
            $null=Wait-SnapshotPalette $name 'Edited'
            $probe.Key(0x1b)
            $null=Wait-SnapshotPalette $name 'Closed'
            $record.Targets=@(Get-SnapshotCommandTargets $start)
            if ($record.Targets.Count) {throw "Hidden $name unexpectedly checked a target commit."}
            $record.Disabled=$true
            $record.EnterKeptPalette=$true
            continue
        }
        if ($rows.Count -ne 1 -or !$ui.Contains('palette-row-0') -or
            $commands.Count -ne 1 -or !$ui.Contains($command) -or
            ($ui[$command] -join ',') -cne ($ui['palette-row-0'] -join ',')) {
            throw "Expected exactly one $name route at the only painted command row."
        }
        Invoke-SnapshotCheckButton $command
        Invoke-SnapshotCheckButton 'plan-preview' -CheckOnly
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
            -Present 'plan-field-0','plan-preview','plan-cancel' -Focused 'plan-field-0' `
            -Absent 'palette-input','dismiss-palette','plan-confirm'
        $probe.Text("inspect-$name")
        [Threading.Thread]::Sleep(160)
        Invoke-SnapshotCheckButton 'plan-preview'
        Invoke-SnapshotCheckButton 'plan-confirm' -CheckOnly
        $targets=@(Get-SnapshotCommandTargets $start)
        Invoke-SnapshotCheckButton 'plan-cancel'
        $record.Targets=$targets
        if ($targets.Count -ne 1 -or $targets[0] -cne $Expected) {
            $report.Mismatches.Add("$Phase $name expected $Expected, got $($targets -join ',')")
        }
    }
}

function Assert-SnapshotSelection($record,[string]$left,[string]$right,[int]$visits,[bool]$based=$false){
    if (($record.compared -join ',') -cne "$left,$right" -or $record.ancestor_mode -ne $based) {
        throw "Wrong range or ancestry mode for $($record.event)"
    }
    if ($Mode -eq 'Hidden') {
        if ($record.selected -or $record.base -or $record.visible -ne 1 -or $record.first -ne $baseId) {
            throw 'A hidden comparison selected a different visible result.'
        }
    } elseif ($record.selected -cne $right -or $record.base -cne $left) {
        throw "Diff is $left -> $right but selection is $($record.base) -> $($record.selected)"
    }
    if ($record.travel[0] -ne $visits -or $record.travel[1]) {throw 'Unexpected duplicate or missing history entry.'}
}

function Test-SnapshotRelations([string]$Expected) {
    Invoke-SnapshotCheckButton 'graph-relations'
    $rel=Wait-SnapshotCheckState 'ready' $relations
    if ($rel.id -ne $Expected) {throw 'The relation inspector and the right endpoint disagree.'}
    if ($Mode -eq 'Pinned' -and ($rel.pair -join ',') -cne "$baseId,$head") {throw 'An unrelated pinned pair was overwritten.'}
    Invoke-SnapshotCheckButton 'graph-close'
}

function Invoke-MessageId([ValidateSet('Rapid','Normal','Right','Across','Bottom')][string]$Gesture='Normal') {
    $rect=Invoke-SnapshotCheckButton 'commit-message-links' -CheckOnly -PassBounds
    # Test messages begin with the ID, except for the last line reached
    # by scrolling. All coordinates use the visible GPUI bounds, in DIPs.
    $x=[int]($rect[0]-$rect[2]/2+18)
    $y=[int]$rect[1]
    $report.Controls.Add("message-$Gesture")
    if ($Gesture -eq 'Rapid') {
        # Deliberately consecutive button-down and button-up. Do not insert
        # a frame between them: that masked a missed primary click.
        $probe.Click($x,$y,$false)
        return
    }
    if ($Gesture -eq 'Bottom') {
        $x=[int]($rect[0]-$rect[2]/2+82)
        $y=[int]($rect[1]+$rect[3]/2-10)
    }
    $probe.Pointer(0x200,$x,$y,0)
    if ($Gesture -eq 'Right') {
        $probe.Pointer(0x204,$x,$y,2)
        [Threading.Thread]::Sleep(100)
        $probe.Pointer(0x205,$x,$y,0)
        return
    }
    $probe.Pointer(0x201,$x,$y,1)
    [Threading.Thread]::Sleep(95)
    if ($Gesture -eq 'Across') {
        $x+=165
        $probe.Pointer(0x200,$x,$y,1)
    }
    $probe.Pointer(0x202,$x,$y,0)
}

function Test-SnapshotLinks {
    Invoke-SnapshotCheckButton 'details'
    Wait-SnapshotCheckEvent 'commit-info-ready'
    $baseline=[RevGroveProbe]::ReadRecords($trace).Count
    foreach ($kind in 'Right','Across') {
        Invoke-MessageId $kind
        [Threading.Thread]::Sleep(350)
        if ([RevGroveProbe]::ReadRecords($timing) -match '\tlocal-commit-') {
            throw "$kind must not follow a message link."
        }
        if ([RevGroveProbe]::ReadRecords($trace)|Select-Object -Skip $baseline|Where-Object { $_.Contains('--disambiguate=') }) {
            throw "$kind unexpectedly looked up a local object."
        }
    }
    Invoke-MessageId Rapid
    Wait-SnapshotCheckEvent 'local-commit-located'
    if ((Wait-SnapshotCheckState 'jump' $history).selected -ne $b) {throw 'A commit in the message resolved to the wrong ID.'}
    Invoke-SnapshotCheckButton 'history-back' -WaitFor 'commit-info-ready'
    if ((Wait-SnapshotCheckState 'recalled' $history).selected -ne $head) {throw 'Back lost the source message.'}
    Invoke-SnapshotCheckButton 'commit-message-links' -CheckOnly
    $number=0
    foreach ($source in $messageTag,$messageMissing) {
        $number++
        $row=[array]::IndexOf($ids,$source)
        Invoke-SnapshotCheckButton "commit-$row" -WaitFor 'commit-info-ready'
        $picked=Wait-SnapshotCheckState 'visit' $history
        if ($picked.selected -ne $source) {throw 'Wrong source row.'}
        Invoke-MessageId
        Wait-SnapshotCheckEvent 'local-commit-refused' $number
        $last=[RevGroveProbe]::ReadRecords($history)|Where-Object {$_.EndsWith('}')}|Select-Object -Last 1|ConvertFrom-Json
        if ($last.selected -ne $source -or ($last.travel -join ',') -ne ($picked.travel -join ',')) {throw 'A rejected object changed the visit history.'}
    }
    Invoke-SnapshotCheckButton "commit-$([array]::IndexOf($ids,$messageMalformed))" -WaitFor 'commit-info-ready'
    if ((Wait-SnapshotCheckState 'visit' $history).selected -cne $messageMalformed) {throw 'Wrong malformed message source.'}
    Invoke-SnapshotCheckButton 'show-commit-files' -CheckOnly
    if ((Read-SnapshotCheckLayout).Contains('commit-message-links')) {throw 'A path, option or revision expression was offered as a commit.'}
    Invoke-SnapshotCheckButton "commit-$([array]::IndexOf($ids,$messageLong))" -WaitFor 'commit-info-ready'
    if ((Wait-SnapshotCheckState 'visit' $history).selected -cne $messageLong) {throw 'Wrong wrapped message source.'}
    Invoke-SnapshotCheckButton 'commit-message-links' -CheckOnly
    if ((Read-SnapshotCheckLayout).Contains('parent-0')) {throw 'The multi-line message was not long enough to scroll.'}
    $until=$probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $bounds=(Read-SnapshotCheckLayout)['commit-message-links']
        if ($bounds) {$null=$probe.WheelAt($bounds[0],$bounds[1],-8)}
        [Threading.Thread]::Sleep(140)
        $lastLine=(Read-SnapshotCheckLayout)['parent-0']
    } until (($lastLine -and $lastLine[3] -ge 20) -or $probe.Clock.Elapsed.TotalSeconds -gt $until)
    if (!$lastLine -or $lastLine[3] -lt 20) {throw 'Cannot reach the last line of the message.'}
    Invoke-MessageId Bottom
    Wait-SnapshotCheckEvent 'local-commit-located' 2
    if ((Wait-SnapshotCheckState 'jump' $history).selected -ne $baseId) {throw 'Wrapped Chinese message resolved to the wrong commit.'}
    Invoke-SnapshotCheckButton 'history-back' -WaitFor 'commit-info-ready'
    if ((Wait-SnapshotCheckState 'recalled' $history).selected -ne $messageLong) {throw 'Back lost the long message.'}
    Invoke-SnapshotCheckButton 'show-commit-files'
    Invoke-SnapshotCheckButton "commit-$bRow" -Right
    Invoke-SnapshotCheckButton 'commit-head'
    Wait-SnapshotCheckEvent 'compare-snapshots'
    $clicks=2
    foreach($end in 'a','b','base') {
        $expected=if($end -eq 'a'){$head}elseif($end -eq 'b'){$b}else{$baseId}
        if ($end -eq 'base'){
            Invoke-SnapshotCheckButton 'viewer-bases'
            $null=Wait-SnapshotCheckState 'ready'
            Invoke-SnapshotCheckButton 'base-apply'
            $null=Wait-SnapshotCheckState 'base-compare' $history
        }
        Invoke-SnapshotCheckButton "compare-endpoint-$end"
        $clicks++
        Wait-SnapshotCheckEvent 'local-commit-located' $clicks
        $jump=Wait-SnapshotCheckState 'jump' $history
        if ($jump.selected -ne $expected -or $jump.compared){throw "Wrong endpoint $end"}
        Invoke-SnapshotCheckButton 'history-back'
        $back=Wait-SnapshotCheckState 'recalled' $history
        $first=if ($end -eq 'base'){$baseId}else{$head}
        if (($back.compared -join ',') -ne "$first,$b" -or $back.ancestor_mode -ne ($end -eq 'base')){
            throw "Back did not restore the original comparison for $end."
        }
    }
    Invoke-SnapshotCheckButton 'viewer-bases'
    $original=Wait-SnapshotCheckState 'ready'
    if ($original.a -ne $head -or $original.b -ne $b) {throw 'The chosen base displaced the original A.'}
    Invoke-SnapshotCheckButton 'base-close'
    # Neither endpoint is visible in an ID-only search. Opening B should
    # locate it, and Back should restore the original one-row filter and
    # comparison with both row selections empty.
    Invoke-SnapshotCheckButton 'history-back'
    $null=Wait-SnapshotCheckState 'recalled' $history
    Invoke-SnapshotCheckButton 'history-search-mode'
    Invoke-SnapshotCheckButton '全仓 ID'
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $baseId -IdTrace $trace
    if ((Wait-SnapshotCheckState 'complete' $history).selected -ne $baseId) {throw 'Cannot prepare the one-row filter.'}
    Invoke-SnapshotCheckButton 'manage-branches'
    Wait-SnapshotCheckEvent 'refs-ready'
    Invoke-SnapshotCheckButton 'hub-row-1'
    Invoke-SnapshotCheckButton 'ref-compare'
    Invoke-SnapshotCheckButton 'compare-endpoint-b'
    Wait-SnapshotCheckEvent 'local-commit-located' ($clicks+1)
    $found=Wait-SnapshotCheckState 'complete' $history
    if ($found.selected -ne $b -or $found.compared) {throw 'Hidden B resolved to the wrong row.'}
    Invoke-SnapshotCheckButton 'history-back'
    $hidden=Wait-SnapshotCheckState 'recalled' $history
    if ($hidden.first -ne $baseId -or $hidden.visible -ne 1 -or $hidden.selected -or $hidden.base -or ($hidden.compared -join ',') -ne "$head,$b") {
        throw 'Back replaced a hidden comparison endpoint or lost the query.'
    }
    Invoke-SnapshotCheckButton 'history-forward'
    $again=Wait-SnapshotCheckState 'recalled' $history
    if ($again.selected -ne $b -or $again.compared) {throw 'Forward did not return to B.'}
}

function Select-ComparisonReference([string]$FullName, [switch]$Keyboard) {
    $index=[array]::IndexOf($refs,$FullName)
    if ($index -lt 0) {throw "Missing comparison reference $FullName"}
    Invoke-SnapshotCheckButton 'compare-ref-filter'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'compare-ref-filter','compare-ref-close' -Focused 'compare-ref-filter' `
        -Absent 'close-hub','hub-filter','ref-compare-other','dismiss-palette'
    $probe.Text($FullName)
    Invoke-SnapshotCheckButton "compare-ref-item-$index" -Enter:$Keyboard
}

function Open-ComparisonSource([string]$FullName,[int]$Count) {
    $tags=$FullName.StartsWith('refs/tags/')
    $page=if ($tags) {'manage-tags'} else {'manage-branches'}
    $visible=@($refs|Where-Object {$_.StartsWith('refs/tags/') -eq $tags})
    $prior=@([RevGroveProbe]::ReadRecords($timing) -match '\trefs-ready$').Count
    Invoke-SnapshotCheckButton $page
    Wait-SnapshotCheckEvent 'refs-ready' ([math]::Max($Count,$prior+1))
    Invoke-SnapshotCheckButton "hub-row-$([array]::IndexOf($visible,$FullName))"
    Invoke-SnapshotCheckButton 'ref-compare-other'
    Invoke-SnapshotCheckButton 'compare-ref-close' -CheckOnly
    $source="compare-ref-item-$([array]::IndexOf($refs,$FullName))"
    $offers=@('compare-ref-close','compare-ref-filter')+@(for ($i=0;$i -lt $refs.Count;$i++) {
        if ("compare-ref-item-$i" -cne $source) {"compare-ref-item-$i"}
    })
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present $offers -Focused 'compare-ref-filter' -Absent 'hub-filter','close-hub',$source
    if ((Read-SnapshotCheckLayout).Contains($source)) {throw "The reference picker also offered its source."}
}

function Open-UpstreamBranch([string]$Name) {
    $visible=@($refs | Where-Object { !$_.StartsWith('refs/tags/') })
    $row=[array]::IndexOf($visible,"refs/heads/$Name")
    if ($row -lt 0) {throw "Missing local branch $Name"}
    $prior=@([RevGroveProbe]::ReadRecords($timing) -match '\trefs-ready$').Count
    Invoke-SnapshotCheckButton 'manage-branches'
    Wait-SnapshotCheckEvent 'refs-ready' ($prior+1)
    Invoke-SnapshotCheckButton "hub-row-$row"
    Invoke-SnapshotCheckButton 'ref-compare-other' -CheckOnly
}

function Test-UpstreamComparison {
    foreach ($pair in @(
        @{Name='topic';Left=$baseId;Right=$b},
        @{Name='main';Left=$b;Right=$head}
    )) {
        Open-UpstreamBranch $pair.Name
        Invoke-SnapshotCheckButton 'ref-compare-upstream'
        $record=Wait-SnapshotCheckState 'upstream-compare' $history
        Assert-SnapshotSelection $record $pair.Left $pair.Right 1
        Invoke-SnapshotCheckButton 'history-back'
        $back=Wait-SnapshotCheckState 'recalled' $history
        if ($back.compared -or $back.travel[0]) {throw 'Leaving an upstream comparison required a second Back.'}
    }
    Open-UpstreamBranch 'synced'
    $prior=@([RevGroveProbe]::ReadRecords($timing) -match '\tcompare-snapshots$').Count
    $refusals=@([RevGroveProbe]::ReadRecords($timing) -match '\tupstream-action-refused$').Count
    Invoke-SnapshotCheckButton 'ref-compare-upstream'
    Wait-SnapshotCheckEvent 'upstream-action-refused' ($refusals+1)
    Invoke-SnapshotCheckButton 'ref-upstream-notice' -CheckOnly
    if (@([RevGroveProbe]::ReadRecords($timing) -match '\tcompare-snapshots$').Count -ne $prior) {
        throw 'An equal upstream tip silently opened a comparison.'
    }
    Invoke-SnapshotCheckButton 'close-hub'
    Open-UpstreamBranch 'gone'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'ref-include','ref-exclude','ref-compare-other' `
        -Absent 'ref-compare-upstream','ref-include-upstream','ref-exclude-upstream'
    Invoke-SnapshotCheckButton 'close-hub'
}

function Test-UpstreamFilters {
    # Keep the original single-name action independent. Extending it with
    # both ends adds the exact upstream once, even with a same-name tag.
    Open-UpstreamBranch 'topic'
    Invoke-SnapshotCheckButton 'ref-include'
    $one=Wait-SnapshotCheckState 'complete' $history
    if ($one.reference_filter[0] -or $one.reference_filter[1] -ne 1 -or
        $one.rows -ne 2 -or $one.first -cne $b -or $one.last -cne $baseId) {
        throw 'Single-name include selected another ref or included an upstream implicitly.'
    }
    Open-UpstreamBranch 'topic'
    Invoke-SnapshotCheckButton 'ref-include-upstream'
    $pair=Wait-SnapshotCheckState 'complete' $history
    if ($pair.reference_filter[0] -or $pair.reference_filter[1] -ne 2 -or
        $pair.rows -ne 2 -or $pair.first -cne $b -or $pair.last -cne $baseId) {
        throw 'The non-current branch and its mapped upstream were not included together.'
    }
    Open-UpstreamBranch 'main'
    Invoke-SnapshotCheckButton 'ref-include-upstream'
    $extended=Wait-SnapshotCheckState 'complete' $history
    if ($extended.reference_filter[0] -or $extended.reference_filter[1] -ne 3 -or $extended.rows -ne 3) {
        throw 'The local upstream was not merged with the existing inclusion set.'
    }
    Open-UpstreamBranch 'main'
    Invoke-SnapshotCheckButton 'ref-exclude-upstream'
    $excluded=Wait-SnapshotCheckState 'complete' $history
    if (!$excluded.reference_filter[0] -or $excluded.reference_filter[1] -ne 2 -or $excluded.rows -ne 3) {
        throw 'Pair exclusion lost reachable tags or carried over inclusion names.'
    }
    Invoke-SnapshotCheckButton 'history-back'
    $back=Wait-SnapshotCheckState 'recalled' $history
    if ($back.reference_filter[0] -or $back.reference_filter[1] -ne 3) {
        throw 'One Back must restore the full scope before pair exclusion.'
    }
    Invoke-SnapshotCheckButton 'history-forward'
    $forward=Wait-SnapshotCheckState 'recalled' $history
    if (!$forward.reference_filter[0] -or $forward.reference_filter[1] -ne 2) {
        throw 'One Forward must reapply both exclusions.'
    }
    Open-UpstreamBranch 'synced'
    Invoke-SnapshotCheckButton 'ref-include-upstream'
    $same=Wait-SnapshotCheckState 'complete' $history
    if ($same.reference_filter[0] -or $same.reference_filter[1] -ne 2 -or
        $same.rows -ne 1 -or $same.first -cne $baseId) {
        throw 'Equal tips must keep two reference names and one traversal tip.'
    }
    foreach ($line in [RevGroveProbe]::ReadRecords($trace)) {
        if (!$line.EndsWith('}')) {continue}
        $event=$line | ConvertFrom-Json -AsHashtable
        if ($event.event -ceq 'start' -and
            ($event.argv -cmatch '^(fetch|pull|push|switch|checkout|update-ref|reset|merge|clone)$')) {
            throw 'Unexpected transport or write command while inspecting local references.'
        }
    }
}

function Test-SnapshotReferences {
    $branch='refs/heads/topic'
    $tag='refs/tags/topic'
    Open-ComparisonSource $branch 1
    $probe.Key(0x1b)
    Invoke-SnapshotCheckButton 'ref-compare-other'
    Select-ComparisonReference 'refs/tags/alias'
    Wait-SnapshotCheckEvent 'reference-compare-refused'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'compare-ref-close','compare-ref-filter' -Focused 'compare-ref-filter' -Absent 'hub-filter','close-hub'
    Invoke-SnapshotCheckButton 'compare-ref-close'
    if ([RevGroveProbe]::ReadRecords($timing) -match '\tcompare-snapshots$') {throw 'Cancelling or choosing the same commit opened a comparison.'}
    Invoke-SnapshotCheckButton 'ref-compare-other'
    Select-ComparisonReference $tag
    $pair=Wait-SnapshotCheckState 'reference-compare' $history
    Assert-SnapshotSelection $pair $b $head 1
    Invoke-SnapshotCheckButton 'viewer-bases'
    $bases=Wait-SnapshotCheckState 'ready'
    if ($bases.chosen -ne $baseId -or $bases.a -ne $b -or $bases.b -ne $head) {throw 'Wrong common ancestor or reference direction.'}
    Invoke-SnapshotCheckButton 'base-apply'
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'base-compare' $history) $baseId $head 1 $true
    Invoke-SnapshotCheckButton 'swap'
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'base-compare' $history) $baseId $b 1 $true
    Invoke-SnapshotCheckButton 'viewer-direct'
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'direct-compare' $history) $head $b 1
    Invoke-SnapshotCheckButton 'history-back'
    $back=Wait-SnapshotCheckState 'recalled' $history
    if ($back.compared -or $back.travel[0] -ne 0) {throw 'Back did not leave the reference comparison in one step.'}
    Open-ComparisonSource $tag 2
    Select-ComparisonReference $branch -Keyboard
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'reference-compare' $history) $head $b 1
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'leave-compare','history-search','swap' -Absent 'compare-ref-filter','compare-ref-close','hub-filter','close-hub'
    $probe.Key(0x74)
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'comparison-resumed' $history) $head $b 1
    Open-ComparisonSource $tag 3
    Select-ComparisonReference 'refs/remotes/demo/follow'
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'reference-compare' $history) $head $baseId 1
    Invoke-SnapshotCheckButton 'history-search'
    $uncovered='close-hub','hub-filter','compare-ref-close','compare-ref-filter','base-close','graph-close','dismiss-palette'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'history-search','history-search-mode','leave-compare','swap' `
        -Absent ($uncovered+'history-clear') -Focused 'history-search'
    $probe.Text('Topic B')
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'history-search','history-clear','leave-compare' -Absent $uncovered
    $only=Wait-SnapshotCheckState 'filtered' $history
    if ($only.visible -ne 1 -or $only.first -ne $b -or $only.selected -or $only.base -or ($only.compared -join ',') -ne "$head,$baseId" -or $only.travel[0] -ne 2) {
        throw 'Quick search bound an unrelated first row to the active comparison.'
    }
    Invoke-SnapshotCheckButton 'history-clear'
    Invoke-SnapshotCheckButton 'highlight'
    Invoke-SnapshotCheckButton '所选祖先'
    # Entering a new search records the prior view once. Clearing it does
    # not add another visit and Back skips the now-identical view.
    Assert-SnapshotSelection (Wait-SnapshotCheckState 'highlight' $history) $head $baseId 2
    Invoke-SnapshotCheckButton 'history-back'
    $prior=Wait-SnapshotCheckState 'recalled' $history
    if ($prior.compared -or $prior.travel[0] -ne 0) {throw 'Clearing a quick filter left a duplicate comparison visit.'}
    Test-UpstreamComparison
    Test-UpstreamFilters
}

function Test-LocalSnapshotCheck([string]$Mode) {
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
    $state=Join-Path $dir 'compare-selection.jsonl'
    $cursor=@{}
    $history=Join-Path $dir 'history.jsonl'
    $relations=Join-Path $dir 'relations.jsonl'
    $trace=Join-Path $dir 'git.jsonl'
    $report=[ordered]@{
        Mode=$Mode
        PreviewTargets=[Collections.Generic.List[object]]::new()
        ModalFrames=[Collections.Generic.List[object]]::new()
        Passed=$false
        Events=[Collections.Generic.List[object]]::new()
        Controls=[Collections.Generic.List[string]]::new()
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
    }
    $probe=[RevGroveProbe]::new()
    try {
        $null=Invoke-SnapshotCheckGit @('init','-q','-b','main','.')
        if ([IO.Path]::GetFullPath((Invoke-SnapshotCheckGit @('rev-parse','--show-toplevel'))) -ne $repo) {
            throw 'Unexpected fixture root.'
        }
        $null=Invoke-SnapshotCheckGit @('config','--local','user.name','SnapshotCheck UI')
        $null=Invoke-SnapshotCheckGit @('config','--local','user.email','review@example.invalid')
        $null=Invoke-SnapshotCheckGit @('config','--local','core.autocrlf','false')
        $seed=Join-Path $repo 'seed.txt'
        [IO.File]::WriteAllText($seed,'original')
        $null=Invoke-SnapshotCheckGit @('add','seed.txt')
        $null=Invoke-SnapshotCheckGit @('commit','-qm','Initial')
        $baseId=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
        $null=Invoke-SnapshotCheckGit @('switch','-qc','topic')
        [IO.File]::WriteAllText($seed,'B')
        $null=Invoke-SnapshotCheckGit @('commit','-qam','Topic B')
        $b=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
        $null=Invoke-SnapshotCheckGit @('switch','-q','main')
        [IO.File]::WriteAllText($seed,'A')
        $null=Invoke-SnapshotCheckGit @('commit','-qam','Current A')
        if ($Mode -eq 'Links'){
            $null=Invoke-SnapshotCheckGit @('tag','-a','tag-only','-m','not a commit',$baseId)
            $tagObject=Invoke-SnapshotCheckGit @('rev-parse','refs/tags/tag-only')
            $longBody=('长正文，自动换行。'*220) + "`n" + ("历史行`n"*21) + "$b`n引用：$baseId。"
            $null=Invoke-SnapshotCheckGit @('commit','-q','--allow-empty','-m','Long message','-m',$longBody)
            $messageLong=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
            $null=Invoke-SnapshotCheckGit @('commit','-q','--allow-empty','-m',"$b^1 refs/$b --$b #12345678")
            $messageMalformed=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
            $null=Invoke-SnapshotCheckGit @('commit','-q','--allow-empty','-m',('0'*40))
            $messageMissing=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
            $null=Invoke-SnapshotCheckGit @('commit','-q','--allow-empty','-m',$tagObject)
            $messageTag=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
            $short=$b.Substring(0,12).ToUpperInvariant()
            $null=Invoke-SnapshotCheckGit @('commit','-q','--allow-empty','-m',"$short $baseId")
        }
        $head=Invoke-SnapshotCheckGit @('rev-parse','HEAD')
        if ($Mode -eq 'References') {
            $null=Invoke-SnapshotCheckGit @('tag','-a','topic','-m','Tag with same short name as branch',$head)
            $null=Invoke-SnapshotCheckGit @('tag','alias',$b)
            $null=Invoke-SnapshotCheckGit @('update-ref','refs/remotes/demo/follow',$baseId)
            $null=Invoke-SnapshotCheckGit @('branch','synced',$baseId)
            $null=Invoke-SnapshotCheckGit @('branch','gone',$b)
            $null=Invoke-SnapshotCheckGit @('config','remote.demo.url','./uncontacted')
            $null=Invoke-SnapshotCheckGit @('config','remote.demo.fetch','+refs/heads/upstream/*:refs/remotes/demo/*')
            $null=Invoke-SnapshotCheckGit @('config','branch.main.remote','.')
            $null=Invoke-SnapshotCheckGit @('config','branch.main.merge','refs/heads/topic')
            foreach ($name in 'topic','synced','gone') {
                $target=if ($name -eq 'gone') {'missing'} else {'follow'}
                $null=Invoke-SnapshotCheckGit @('config',"branch.$name.remote",'demo')
                $null=Invoke-SnapshotCheckGit @('config',"branch.$name.merge","refs/heads/upstream/$target")
            }
            $refs=(Invoke-SnapshotCheckGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes','refs/tags')) -split '\r?\n'
            if ($refs.Count -ne 7 -or (Invoke-SnapshotCheckGit @('rev-parse','refs/tags/topic')) -eq $head) {
                throw 'Expected seven references including a distinct annotated tag object.'
            }
        }
        $ids=(Invoke-SnapshotCheckGit @('rev-list','--date-order','--branches','--remotes','--tags','HEAD','--')) -split '\r?\n'
        $aRow=[array]::IndexOf($ids,$head)
        $bRow=[array]::IndexOf($ids,$b)
        $cRow=[array]::IndexOf($ids,$baseId)
        if (($Mode -ne 'Links' -and $ids.Count -ne 3) -or [Math]::Min($aRow,[Math]::Min($bRow,$cRow)) -lt 0) {throw 'Wrong fixture graph.'}
        $report.Head=$head
        $report.B=$b
        $report.C=$baseId
        $report.Mismatches=[Collections.Generic.List[string]]::new()
        $before=Get-SnapshotCheckSnapshot
        $info=New-SnapshotCheckProcess $exe
        $info.Environment['REVGROVE_DATA_DIR']=$data
        $info.Environment['REVGROVE_TIMINGS']=$timing
        $info.Environment['REVGROVE_HISTORY_TRACE']=$history
        $info.Environment['REVGROVE_RELATIONS_TRACE']=$relations
        $info.Environment['REVGROVE_BASE_TRACE']=$state
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
        if ($Mode -eq 'References') { $info.Environment['GIT_ALLOW_PROTOCOL']='' }
        $probe.Start($info,$repo,($Mode -in 'Links','References'))
        Wait-SnapshotCheckEvent 'history-complete'
        $null=Wait-SnapshotCheckState 'complete' $history
        if ($Mode -eq 'Links') {
            Test-SnapshotLinks
        } elseif ($Mode -eq 'References') {
            Test-SnapshotReferences
        } else {
            if ($Mode -eq 'Pinned') {
                Invoke-SnapshotCheckButton "commit-$cRow" -WaitFor 'diff-ready'
                $null=Wait-SnapshotCheckState 'visit' $history
                Invoke-SnapshotCheckButton 'graph-relations'
                $null=Wait-SnapshotCheckState 'ready' $relations
                Invoke-SnapshotCheckButton 'graph-focus-a-0'
                Invoke-SnapshotCheckButton 'graph-close'
                Invoke-SnapshotCheckButton "commit-$aRow" -WaitFor 'diff-ready'
                $null=Wait-SnapshotCheckState 'visit' $history
                Invoke-SnapshotCheckButton 'graph-relations'
                $null=Wait-SnapshotCheckState 'ready' $relations
                Invoke-SnapshotCheckButton 'graph-focus-b-0'
                Invoke-SnapshotCheckButton 'graph-close'
            }
            if ($Mode -eq 'Hidden') {
                Invoke-SnapshotCheckButton 'history-search-mode'
                Invoke-SnapshotCheckButton '全仓 ID'
                Send-SgHistoryQuery $probe $layout $TimeoutSeconds $baseId -IdTrace $trace
                $prior=Wait-SnapshotCheckState 'complete' $history
                Invoke-SnapshotCheckButton 'manage-branches'
                Wait-SnapshotCheckEvent 'refs-ready'
                Invoke-SnapshotCheckButton 'hub-row-1'
                Invoke-SnapshotCheckButton 'ref-compare'
            } else {
                Invoke-SnapshotCheckButton "commit-$cRow" -WaitFor 'diff-ready'
                $prior=Wait-SnapshotCheckState 'visit' $history
                Invoke-SnapshotCheckButton "commit-$bRow" -Right
                Invoke-SnapshotCheckButton 'commit-head'
            }
            if ($prior.selected -cne $baseId) {throw 'C must be selected before initiating the comparison.'}
            $visits=$prior.travel[0]+1
            Wait-SnapshotCheckEvent 'compare-snapshots'
            # Highlight emits the actual selection on both old and new binaries.
            Invoke-SnapshotCheckButton 'highlight'
            Invoke-SnapshotCheckButton '所选祖先'
            $initial=Wait-SnapshotCheckState 'highlight' $history
            if (($initial.compared -join ',') -cne "$head,$b") {throw 'The fixture did not enter HEAD vs B.'}
            Assert-SnapshotSelection $initial $head $b $visits
            $target=if ($Mode -eq 'Hidden') {''}else{$b}
            Test-SnapshotCommands $target 'initial'
            Test-SnapshotRelations $b
            $probe.Key(0x74)
            $refreshed=Wait-SnapshotCheckState 'comparison-resumed' $history
            Assert-SnapshotSelection $refreshed $head $b $visits
            Test-SnapshotCommands $target 'refreshed'
            if ($report.Mismatches.Count) {throw ($report.Mismatches -join ' / ')}
            if ($Mode -eq 'Pinned') {
                Invoke-SnapshotCheckButton 'viewer-bases'
                $choice=Wait-SnapshotCheckState 'ready'
                if ($choice.chosen -ne $baseId -or $choice.a -ne $head -or $choice.b -ne $b) {throw 'Wrong merge base or original pair.'}
                Invoke-SnapshotCheckButton 'base-apply'
                Assert-SnapshotSelection (Wait-SnapshotCheckState 'base-compare' $history) $baseId $b $visits $true
                Invoke-SnapshotCheckButton 'swap'
                Assert-SnapshotSelection (Wait-SnapshotCheckState 'base-compare' $history) $baseId $head $visits $true
                Test-SnapshotRelations $head
                Invoke-SnapshotCheckButton 'viewer-direct'
                Assert-SnapshotSelection (Wait-SnapshotCheckState 'direct-compare' $history) $b $head $visits
                Test-SnapshotCommands $head 'reverse'
            }
            Invoke-SnapshotCheckButton 'history-back'
            $back=Wait-SnapshotCheckState 'recalled' $history
            if ($back.selected -ne $baseId -or $back.compared -or $back.travel[0] -ne $prior.travel[0]) {throw 'One Back did not return to C.'}
            Invoke-SnapshotCheckButton 'history-forward'
            $forward=Wait-SnapshotCheckState 'recalled' $history
            if ($Mode -eq 'Pinned') {Assert-SnapshotSelection $forward $b $head $visits}
            else {Assert-SnapshotSelection $forward $head $b $visits}
            if ($report.Mismatches.Count) {throw ($report.Mismatches -join ' / ')}
        }
        if ((Get-SnapshotCheckSnapshot) -cne $before -or (Invoke-SnapshotCheckGit @('status','--porcelain'))) {
            throw 'A preview must not change the index, objects, refs, reflog or working tree.'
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

foreach ($mode in 'Visible','Hidden','Pinned','Links','References') {
    if ($Case -eq 'All' -or $Case -eq $mode) {Test-LocalSnapshotCheck $mode}
}
