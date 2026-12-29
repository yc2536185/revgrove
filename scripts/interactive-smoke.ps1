#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Rewrite','Conflict','Stale')][string] $Case = 'All',
    [ValidateRange(10,300)] [int] $TimeoutSeconds = 90
)

# Only generated repositories on a private Windows desktop. No interactive
# repository path and no global mouse, keyboard, clipboard or profile changes.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
$root = Split-Path -Parent $PSScriptRoot
$base = Join-Path $root ('.local\interactive-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-RewriteProcess([string] $File) {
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

function Invoke-RewriteGit([string[]] $Arguments) {
    $info = New-RewriteProcess $git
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

function Wait-RewriteEvent([string]$Event, [int]$Count=1) {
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

function Read-RewriteLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}

function Read-RewriteRecords {
    if (Test-Path -LiteralPath $state) { return ,([RevGroveProbe]::ReadRecords($state)) }
    return ,@()
}

function Invoke-RewriteButton(
    [string]$Id, [switch]$Right, [string[]]$With=@(), [string[]]$Without=@(),
    [string]$Focused, [switch]$ObserveOnly
) {
    # A disabled Squash/Fixup has a button rectangle too. Match the painted
    # revision and original commit, then require the enabled action on that row.
    $current=$cursor.Current
    $required=@($Id)+$With
    if ($current) {
        $required+="ir-frame-$($current.revision)"
        if ($current.target) {
            $required+=@('ir-approval','ir-back',$cursor.Review)
            $Without+='ir-preview'
        } else {
            $required+=@('ir-preview',"ir-selected-$($current.selected)","ir-source-$($current.source)",
                "ir-choice-$($current.choice)-$($current.selected)")
            $Without+=@('ir-approval','ir-confirm','ir-back')
            if ($Id -in 'ir-pick','ir-reword','ir-squash','ir-fixup','ir-drop') {
                $required+="ir-enabled-$($Id.Substring(3))-$($current.selected)"
            }
        }
    }
    if ($Focused) { $required+=@($Focused,'text-input-ready') }
    $previous=''
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $v=Read-RewriteLayout
        $client=$probe.ClientSizeDips()
        $valid=$true
        $geometry=@(foreach ($key in $required) {
            $box=$v[$key]
            if (!$box -or $box.Count -ne 4 -or $box[2] -lt 3 -or $box[3] -lt 3 -or
                $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {
                $valid=$false
                break
            }
            $box -join ','
        })
        foreach ($key in $Without) { if ($v.Contains($key)) { $valid=$false; break } }
        if ($valid -and $Focused) {
            $ready=$v['text-input-ready']
            $field=$v[$Focused]
            $valid=[math]::Abs($ready[0]-$field[0])+2 -le $field[2]/2 -and
                [math]::Abs($ready[1]-$field[1])+2 -le $field[3]/2
        }
        $bounds=$v[$Id]
        $signature=if ($valid -and $bounds[2] -gt 4 -and $bounds[3] -gt 4) { $geometry -join '/' } else { '' }
        if ($signature -and $signature -ceq $previous) {
            # All prior events must already be accounted for. Never issue a
            # second click when the first one didn't produce its expected event.
            if ((Read-RewriteRecords).Count -ne $cursor.Line) { throw "Unexpected event before $Id in $state" }
            if ($ObserveOnly) { return }
            $probe.Click($bounds[0],$bounds[1],$Right.IsPresent)
            $report.Controls.Add($Id)
            return
        }
        $previous=$signature
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Missing stable frame for $Id with $($required -join ', ') without $($Without -join ', '). See $layout"
}

function Wait-RewriteState([string]$Event,[int]$Selected=-1,[int]$Source=-1,[string]$Choice) {
    $previous=$cursor.Current
    if ($previous) {
        if ($Selected -lt 0) { $Selected=$previous.selected }
        if ($Source -lt 0) { $Source=$previous.source }
        if (!$Choice) { $Choice=$previous.choice }
    }
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        try { $rows=Read-RewriteRecords } catch [IO.IOException] { $rows=@() }
        if ($cursor.Line -lt $rows.Count) {
            # ReadRecords only returns newline-terminated entries. Consume in
            # order even when the write finished before 'confirmed' was read.
            $entry=$rows[$cursor.Line] | ConvertFrom-Json
            if ($entry.event -cne $Event -or $entry.selected -ne $Selected -or
                $entry.source -ne $Source -or $entry.choice -cne $Choice) {
                throw "Expected $Event at row $Selected source $Source choice $Choice, received $($rows[$cursor.Line])"
            }
            if ($Event -in 'ir-results','ir-files','ir-removed','confirmed','published' -and
                $entry.target -cne $previous.target) { throw "Preview changed before $Event" }
            if ($Event -in 'ir-results','ir-files','ir-removed') {
                if ($entry.revision -ne $previous.revision) { throw "Unexpected preview revision for $Event" }
                $cursor.Review="$Event-active"
            } elseif ($Event -eq 'preview') {
                $cursor.Review=if ($entry.dropped) { 'ir-removed-active' } else { 'ir-results-active' }
            }
            if ($previous -and $Event -notin 'ir-results','ir-files','ir-removed','published','closed' -and
                $entry.revision -le $previous.revision) { throw "Stale revision for $Event" }
            $cursor.Line++
            $cursor.Current=$entry
            $report.Events.Add($entry)
            Write-Host "$Mode $Event row=$Selected source=$Source choice=$Choice outputs=$($entry.outputs) dropped=$($entry.dropped)"
            return $entry
        }
        [Threading.Thread]::Sleep(80)
    }
    throw "Timed out waiting for $Event in $state"
}

function Get-RewriteSnapshot {
    $objects=Get-ChildItem -LiteralPath "$repo\.git\objects" -File -Recurse | Sort-Object FullName | ForEach-Object {$_.FullName}
    $snapshot=[ordered]@{
        Objects=$objects
        Head=Invoke-RewriteGit @('rev-parse','HEAD')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Refs=Invoke-RewriteGit @('show-ref')
        Log=Invoke-RewriteGit @('reflog','show','--format=%H','HEAD')
    }
    return ($snapshot|ConvertTo-Json -Compress)
}

function Test-LocalRewrite([string]$Mode) {
    $dir=Join-Path $base $Mode
    $repo=Join-Path $dir 'main'
    $data=Join-Path $dir 'data'
    $template=Join-Path $dir 'empty'
    $homeDir=Join-Path $dir 'home'
    $tempDir=Join-Path $dir 'temp'
    $sibling=Join-Path $dir 'other'
    $null=New-Item -ItemType Directory -Path $repo,$homeDir,$data,$template,$tempDir
    $config=Join-Path $dir 'empty.gitconfig'
    $null=New-Item -ItemType File -Path $config
    $layout=Join-Path $dir 'layout.json'
    $timing=Join-Path $dir 'events.tsv'
    $state=Join-Path $dir 'rewrite.jsonl'
    $cursor=@{Line=0;Current=$null;Review=''}
    $report=[ordered]@{
        Mode=$Mode
        Passed=$false
        Events=[Collections.Generic.List[object]]::new()
        Controls=[Collections.Generic.List[string]]::new()
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
    }
    $probe=[RevGroveProbe]::new()
    try {
        $null=Invoke-RewriteGit @('init','-q','-b','main','.')
        if ([IO.Path]::GetFullPath((Invoke-RewriteGit @('rev-parse','--show-toplevel'))) -ne $repo) {
            throw 'Unexpected fixture root.'
        }
        $null=Invoke-RewriteGit @('config','--local','user.name','Rewrite UI')
        $null=Invoke-RewriteGit @('config','--local','user.email','review@example.invalid')
        $null=Invoke-RewriteGit @('config','--local','core.autocrlf','false')
        $seed=Join-Path $repo 'seed.txt'
        [IO.File]::WriteAllText($seed,'original')
        $null=Invoke-RewriteGit @('add','seed.txt')
        $null=Invoke-RewriteGit @('commit','-qm','Initial')
        $baseId=Invoke-RewriteGit @('rev-parse','HEAD')
        $count=if ($Mode -eq 'Rewrite') {5} else {2}
        foreach ($i in 1..$count) {
            $file=if ($Mode -eq 'Conflict') {$seed} else {Join-Path $repo "修改 $i.txt"}
            [IO.File]::WriteAllText($file,"value $i")
            $null=Invoke-RewriteGit @('add','-A')
            $null=Invoke-RewriteGit @('commit','-qm',"Subject $i","--author=Author $i <test$i@example.invalid>")
        }
        $old=Invoke-RewriteGit @('rev-parse','HEAD')
        $null=Invoke-RewriteGit @('tag','old-tag')
        $null=Invoke-RewriteGit @('worktree','add','-q','-b','sibling',$sibling,'HEAD')
        [IO.File]::WriteAllText("$sibling\seed.txt",'uncommitted in sibling')
        $null=Invoke-RewriteGit @('config','sequence.editor','echo unexpected >.git/editor-ran')
        $null=Invoke-RewriteGit @('config','core.editor','echo unexpected >.git/editor-ran')
        $before=Get-RewriteSnapshot
        $info=New-RewriteProcess $exe
        $info.Environment['TMP']=$tempDir
        $info.Environment['TEMP']=$tempDir
        $info.Environment['REVGROVE_DATA_DIR']=$data
        $info.Environment['REVGROVE_TIMINGS']=$timing
        $info.Environment['REVGROVE_REWRITE_TRACE']=$state
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        $probe.Start($info,$repo)
        Wait-RewriteEvent 'history-complete'
        Invoke-RewriteButton "commit-$count" -Right
        Invoke-RewriteButton 'interactive-rebase'
        $loaded=Wait-RewriteState 'loaded' 0 0 'pick'
        if ($loaded.rows -ne $count) {throw 'Incorrect ancestor range'}
        if ($Mode -eq 'Conflict') {
            Invoke-RewriteButton 'ir-down'
            $null=Wait-RewriteState 'moved' 1 0 'pick'
            Invoke-RewriteButton 'ir-preview'
            $null=Wait-RewriteState 'rejected'
            Invoke-RewriteButton 'ir-undo' -ObserveOnly
            if ((Get-RewriteSnapshot) -cne $before -or (Read-RewriteLayout).Contains('ir-confirm')) {throw 'A conflicted trial wrote state or enabled confirmation'}
            Invoke-RewriteButton 'ir-undo'
            $null=Wait-RewriteState 'undo' 0 0 'pick'
        }
        if ($Mode -eq 'Rewrite') {
            Invoke-RewriteButton 'ir-row-1'
            $null=Wait-RewriteState 'selected' 1 1 'pick'
            Invoke-RewriteButton 'ir-up'
            $null=Wait-RewriteState 'moved' 0 1 'pick'
        }
        Invoke-RewriteButton 'ir-reword'
        $null=Wait-RewriteState 'choice' -Choice 'reword'
        Invoke-RewriteButton 'ir-clear' -Focused 'ir-editor' -With 'ir-editor-filled'
        $null=Wait-RewriteState 'cleared'
        Invoke-RewriteButton 'ir-editor' -Focused 'ir-editor' -With 'ir-editor-empty' -ObserveOnly
        $probe.Text('重排结果')
        Invoke-RewriteButton 'ir-editor' -Focused 'ir-editor' -With 'ir-editor-filled' -ObserveOnly
        if ($Mode -eq 'Rewrite') {
            Invoke-RewriteButton 'ir-row-1'
            $null=Wait-RewriteState 'selected' 1 0 'pick'
            Invoke-RewriteButton 'ir-squash'
            $null=Wait-RewriteState 'choice' -Choice 'squash'
            Invoke-RewriteButton 'ir-row-2'
            $null=Wait-RewriteState 'selected' 2 2 'pick'
            Invoke-RewriteButton 'ir-fixup'
            $null=Wait-RewriteState 'choice' -Choice 'fixup'
            Invoke-RewriteButton 'ir-row-3'
            $null=Wait-RewriteState 'selected' 3 3 'pick'
            Invoke-RewriteButton 'ir-drop'
            $null=Wait-RewriteState 'choice' -Choice 'drop'
        }
        Invoke-RewriteButton 'ir-preview'
        $preview=Wait-RewriteState 'preview'
        Invoke-RewriteButton 'ir-approval' -With 'ir-approval-empty' -Without 'ir-confirm' -ObserveOnly
        if ((Get-RewriteSnapshot) -cne $before) {throw 'Preview changed refs, index or objects.'}
        if ((Read-RewriteLayout).Contains('ir-confirm')) {throw 'Confirmation enabled by default.'}
        if ($Mode -eq 'Rewrite') {
            if ($preview.dropped -ne 1 -or $preview.outputs -ne 2 -or $preview.files -ne 1) {throw 'Incorrect preview.'}
            foreach ($id in 'ir-results','ir-files','ir-removed') {
                Invoke-RewriteButton $id -With 'ir-approval-empty' -Without 'ir-confirm'
                $null=Wait-RewriteState $id
            }
            Invoke-RewriteButton 'ir-approval' -With 'ir-approval-empty' -Without 'ir-confirm'
            Invoke-RewriteButton 'ir-approval' -Focused 'ir-approval' -With 'ir-approval-empty' -Without 'ir-confirm' -ObserveOnly
            $probe.Text($preview.target.Substring(0,10))
            Invoke-RewriteButton 'ir-approval' -Focused 'ir-approval' -With 'ir-approval-target-only' -Without 'ir-confirm' -ObserveOnly
            if ((Read-RewriteLayout).Contains('ir-confirm')) {throw 'Drop count was not confirmed.'}
            Invoke-RewriteButton 'ir-back' -With 'ir-approval-target-only' -Without 'ir-confirm'
            $null=Wait-RewriteState 'editing'
            Invoke-RewriteButton 'ir-preview'
            $preview=Wait-RewriteState 'preview'
            Invoke-RewriteButton 'ir-approval' -With 'ir-approval-empty' -Without 'ir-confirm' -ObserveOnly
            if ($preview.dropped -ne 1 -or $preview.outputs -ne 2 -or $preview.files -ne 1) {throw 'Incorrect second preview.'}
            if ((Read-RewriteLayout).Contains('ir-confirm')) {throw 'Approval was reused after returning to edit.'}
        }
        if ($Mode -eq 'Conflict') {
            Invoke-RewriteButton 'ir-close'
            $null=Wait-RewriteState 'closed'
            if ((Get-RewriteSnapshot) -cne $before) {throw 'Exit after trial changed the source repository.'}
        } else {
            Invoke-RewriteButton 'ir-approval' -With 'ir-approval-empty' -Without 'ir-confirm'
            $approval=$preview.target.Substring(0,10)
            if ($preview.dropped) {$approval="DROP $($preview.dropped) $approval"}
            Invoke-RewriteButton 'ir-approval' -Focused 'ir-approval' -With 'ir-approval-empty' -Without 'ir-confirm' -ObserveOnly
            $probe.Text($approval)
            Invoke-RewriteButton 'ir-confirm' -Focused 'ir-approval' -With 'ir-approval-matched' -ObserveOnly
            if ($Mode -eq 'Stale') { [IO.File]::WriteAllText($seed,'externally saved') }
            Invoke-RewriteButton 'ir-confirm' -Focused 'ir-approval' -With 'ir-approval-matched'
            $null=Wait-RewriteState 'confirmed'
            if ($Mode -eq 'Stale') {
                $null=Wait-RewriteState 'write-error'
                if ((Get-RewriteSnapshot) -cne $before -or [IO.File]::ReadAllText($seed) -ne 'externally saved') {
                    throw 'External edit was overwritten or a stale preview was applied.'
                }
                Invoke-RewriteButton 'ir-close'
                $null=Wait-RewriteState 'closed'
            } else {
                $null=Wait-RewriteState 'published'
                Wait-RewriteEvent 'history-complete' 2
                $head=Invoke-RewriteGit @('rev-parse','HEAD')
                $back=Invoke-RewriteGit @('for-each-ref','--format=%(objectname)','refs/heads/revgrove/recovery')
                if ($head -cne $preview.target -or $back -cne $old -or (Invoke-RewriteGit @('rev-parse','HEAD~2')) -ne $baseId) {
                    throw 'Published tip, recovery or preserved base does not match.'
                }
                $message=Invoke-RewriteGit @('show','-s','--encoding=UTF-8','--format=%B','HEAD^')
                if (($message -replace '\r','') -cne ('重排结果'+[char]10+[char]10+'Subject 1')) {throw "Wrong combined message: $message"}
                if ((Invoke-RewriteGit @('show','-s','--format=%an','HEAD^')) -cne 'Author 2') {throw 'Wrong retained author'}
                if ((Test-Path -LiteralPath "$repo\修改 4.txt") -or (Invoke-RewriteGit @('status','--porcelain'))) {throw 'Unexpected worktree result'}
            }
        }
        if ((Invoke-RewriteGit @('rev-parse','sibling')) -ne $old -or (Invoke-RewriteGit @('rev-parse','old-tag')) -ne $old -or
            [IO.File]::ReadAllText("$sibling\seed.txt") -ne 'uncommitted in sibling') { throw 'Other references or working files changed' }
        foreach ($name in 'rebase-merge','rebase-apply','editor-ran') {
            if (Test-Path -LiteralPath "$repo\.git\$name") {throw "Unexpected Git state: $name"}
        }
        if (Get-ChildItem -LiteralPath $tempDir -Filter 'sg-rewrite-*') {throw 'Leaked private trial directory'}
        $report.Passed=$true
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null=$probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) {$report.ExitCode=$probe.Child.ExitCode}
            }
        } finally { $probe.Dispose() }
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report['ExitCode'] -ne 0) {$report.Passed=$false}
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
    }
    if (!$report.Passed) { throw "$Mode did not exit normally." }
    Write-Host "PASS $Mode"
}

foreach ($mode in 'Rewrite','Conflict','Stale') {
    if ($Case -eq 'All' -or $Case -eq $mode) { Test-LocalRewrite $mode }
}
