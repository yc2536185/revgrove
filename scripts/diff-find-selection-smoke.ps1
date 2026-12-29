#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)

# Exercise the application on its own desktop. Never use the global keyboard
# or clipboard. The supplied executable, fixture and profile are private copies.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='DiffFindSelection'
$report.ReadOnly=[bool]$ReadOnly
$partial=@('暂存选区','暂存此块','取消暂存选区','取消暂存此块','discard-selection','discard-hunk','run-action')
if ($ReadOnly) {$partial+='暂存文件','recovery'}
$popup=@('diff-copy-text','diff-select-visible')
$find=@('diff-find-input','正则','整词','Aa','仅匹配行')
$token='A[1].+中'+[char]9+'👩‍💻'
$prefix='W'+('长行'*90)
$files=@('a.st','b.st','c.st')

function New-FindFixture {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $common=$token+' context'
    $old=@($common,($token+' old'),$token.Replace([string][char]9,'    '),'ALT','')
    $new=@($common,$token,($token.ToLowerInvariant()+' _'+$token),'ALT','')
    [IO.File]::WriteAllText((Join-Path $repo 'a.st'),($old -join [char]10))
    [IO.File]::WriteAllText((Join-Path $repo 'b.st'),('before'+[char]10))
    [IO.File]::WriteAllText((Join-Path $repo 'c.st'),($prefix+' old'+[char]10))
    $null=Invoke-CheckoutGit @('add','--','a.st','b.st','c.st')
    $null=Invoke-CheckoutGit @('-c','user.name=Find fixture','-c','user.email=find@example.invalid',
        'commit','-q','--no-gpg-sign','-m','Original text')
    [IO.File]::WriteAllText((Join-Path $repo 'a.st'),($new -join [char]10))
    [IO.File]::WriteAllText((Join-Path $repo 'b.st'),($token+[char]10))
    [IO.File]::WriteAllText((Join-Path $repo 'c.st'),($prefix+'[2]👩‍💻'+[char]10+('x'*4097)+[char]10))
    $raw=(Invoke-CheckoutGit @('diff','--no-color','--no-ext-diff','--no-textconv','-U3','--','a.st')) -split '\r?\n'
    if ($raw.Count -ne 11 -or $raw[4] -notlike '@@ -1,4 +1,4 @@*' -or
        $raw[6] -cne ('-'+$old[1]) -or $raw[8] -cne ('+'+$token) -or $raw[9] -cne ('+'+$new[2])) {
        throw 'Expected one hunk with two paired edits and the selected token at source index 8.'
    }
    $report.Checks.Add('Git source indexes and new-side token confirmed')
}

function Get-FindProof {
    @(
        Invoke-CheckoutGit @('rev-parse','HEAD')
        Invoke-CheckoutGit @('ls-files','--stage','-z')
        Invoke-CheckoutGit @('status','--porcelain=v1','-z')
        foreach ($file in $files) {(Get-FileHash -LiteralPath (Join-Path $repo $file)).Hash}
    ) -join [char]0
}

function Wait-FindControls([string]$Label,[string[]]$With,[string[]]$Without=@()) {
    Wait-CheckoutCondition $Label {
        if (!$probe.OwnsWindow()) {return $false}
        $v=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($name in $With) {if (!$v.Contains($name)) {return $false}}
        foreach ($name in ($Without+$partial)) {if ($v.Contains($name)) {return $false}}
        return $true
    }
}

function Get-FindLayouts {
    [RevGroveProbe]::ReadRecords($events) -match '\tdiff-layout rows='
}

function Invoke-FindProjection([string]$Label,[scriptblock]$Action,[int]$Hits,[int]$Rows,[switch]$Filter,[switch]$Wrap) {
    $before=@(Get-FindLayouts).Count
    & $Action
    $pattern="diff-layout rows=(\d+) hits=$Hits .*unified=false wrap=$($Wrap.IsPresent) filter=$($Filter.IsPresent) hidden=(\d+)"
    Wait-CheckoutCondition $Label {
        $views=@(Get-FindLayouts)
        if ($views.Count -le $before -or $views[-1] -notmatch $pattern) {return $false}
        if ($Wrap) {return [int]$Matches[1]-[int]$Matches[2] -ge $Rows}
        return [int]$Matches[1] -eq $Rows
    }
}

function Test-FindHit([int]$Expected) {
    $before=Get-CheckoutCount "diff-match $Expected"
    $probe.Key(0x72)
    Wait-CheckoutCondition "F3 moved to occurrence $Expected" {
        (Get-CheckoutCount "diff-match $Expected") -gt $before
    }
}

function Select-FindSource {
    $box=Get-CheckoutRegion 'diff-cell-20'
    $x=[int]($box[0]+$box[2]/2-10)
    $end=[int]($box[0]-$box[2]/2+25)
    $bytes=[Text.Encoding]::UTF8.GetByteCount($token)
    $probe.Pointer(0x200,$x,$box[1],0)
    $probe.Pointer(0x201,$x,$box[1],1)
    try {
        [Threading.Thread]::Sleep(100)
        $probe.Pointer(0x200,$end,$box[1],1)
        [Threading.Thread]::Sleep(100)
    } finally {$probe.Pointer(0x202,$end,$box[1],0)}
    Wait-CheckoutCondition 'backward mouse selection across tab, Chinese and emoji' {
        (Get-CheckoutCount "diff-drag mode=Text side=Right source=8.0..8.$bytes writable=false") -gt 0
    }
    Wait-FindControls 'real source drag is read-only' @('diff-cell-20','diff-selection-menu') $popup
}

try {
    New-FindFixture
    $proof=Get-FindProof
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']="$run\data"
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($info,$repo,[bool]$ReadOnly)
    Wait-CheckoutCondition 'private history ready' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-FindProjection 'local source pairs' {Invoke-CheckoutStep 'local' 'local-open'} 0 9
    Wait-FindControls 'new side and files visible' @('diff-cell-19','diff-cell-20','file-1','file-2','查找') $popup
    Invoke-CheckoutClick 'diff-cell-20'
    if ($ReadOnly) {
        Wait-FindControls 'read-only row has no write actions' @('diff-selection-menu')
    } else {
        Wait-CheckoutCondition 'explicit row initially permits partial staging' {
            (Get-CheckoutRegion '暂存选区') -and (Get-CheckoutRegion '暂存此块')
        }
    }
    Select-FindSource
    Invoke-CheckoutClick 'diff-cell-20' -Secondary
    Wait-FindControls 'selection menu offers Find' ($popup+'diff-find-selection') @('file-stage','file-discard')
    Invoke-FindProjection 'literal text occurs five times, excluding spaces in place of a tab' {
        Invoke-CheckoutStep 'diff-find-selection' 'diff-find-selection'
    } 5 9
    Wait-FindControls 'Find owns keyboard input' ($find+'text-input-ready') ($popup+'diff-regex-error')
    Test-FindHit 4
    Test-FindHit 5
    Invoke-FindProjection 'typing replaces the entire selected query' {
        Send-CheckoutFieldText 'diff-find-input' '正则' 'ALT'
    } 1 9
    Invoke-FindProjection 'regex on' {Invoke-CheckoutClick '正则'} 1 9
    Invoke-FindProjection 'case on' {Invoke-CheckoutClick 'Aa'} 1 9
    Invoke-FindProjection 'word on' {Invoke-CheckoutClick '整词'} 1 9
    Invoke-FindProjection 'changes exclude ALT context' {Invoke-CheckoutClick '仅改动'} 0 9
    Invoke-FindProjection 'zero filtered rows' {Invoke-CheckoutClick '仅匹配行'} 0 0 -Filter
    Invoke-FindProjection 'close restores original source' {Invoke-CheckoutStep 'leave-diff-input' 'diff-panel-closed'} 0 9
    Invoke-CheckoutClick 'diff-cell-20' -Secondary
    Wait-FindControls 'source is selected before resume' ($popup+'diff-find-selection')
    $probe.Key(0x1b)
    Wait-FindControls 'resume starts on the selection' @('查找','diff-selection-menu') $popup
    $seeded=Get-CheckoutCount 'diff-find-selection'
    Invoke-FindProjection 'F3 resumes ALT without replacing it' {$probe.Key(0x72)} 0 0 -Filter
    Test-CheckoutValue (Get-CheckoutCount 'diff-find-selection') $seeded 'F3 did not start a selection query'
    Invoke-FindProjection 'close after resume' {Invoke-CheckoutStep 'leave-diff-input' 'diff-panel-closed'} 0 9

    # Right-click creates a read-only line. Esc dismisses only the menu.
    # The visible Find button and both shortcut profiles share this route.
    Invoke-CheckoutClick 'diff-cell-20' -Secondary
    Wait-FindControls 'whole line is selectable' ($popup+'diff-find-selection')
    $probe.Key(0x1b)
    Wait-FindControls 'Escape retains the source selection' @('查找','diff-selection-menu') $popup
    Invoke-FindProjection 'toolbar escapes the selection and preserves all five options' {
        Invoke-CheckoutStep '查找' 'diff-find-selection'
    } 2 1 -Filter
    Wait-FindControls 'one filtered pair is visible' ($find+@('diff-cell-1','diff-cell-2','text-input-ready')) ($popup+@('diff-regex-error','diff-cell-5'))
    Test-FindHit 1
    Invoke-FindProjection 'the escaped pattern is still present when regex is disabled' {Invoke-CheckoutClick '正则'} 0 0 -Filter
    Invoke-FindProjection 'regex restores the same edited pair' {Invoke-CheckoutClick '正则'} 2 1 -Filter
    Invoke-CheckoutClick 'diff-cell-2' -Secondary
    Wait-FindControls 'filtered selection offers no patch export' ($popup+'diff-find-selection') @('diff-copy-patch')
    Invoke-CheckoutStep 'diff-find-selection' 'diff-find-selection'
    Wait-FindControls 'same pattern refocuses the field' ($find+'text-input-ready') $popup
    Test-FindHit 1

    Invoke-FindProjection 'another file reuses the query with its own results' {Invoke-CheckoutStep 'file-1' 'diff-ready'} 1 1 -Filter
    Wait-FindControls 'file switch leaves keyboard focus in the file list' ($find+'diff-cell-2') @('text-input-ready')
    Invoke-CheckoutClick 'diff-cell-2' -Secondary
    Wait-FindControls 'new file supplies its own text' ($popup+'diff-find-selection') @('diff-copy-patch')
    Invoke-CheckoutStep 'diff-find-selection' 'diff-find-selection'
    Invoke-FindProjection 'new editor replaces its own selection' {
        Send-CheckoutFieldText 'diff-find-input' '正则' 'ALT'
    } 0 0 -Filter
    Invoke-FindProjection 'return does not restore the old pattern' {Invoke-CheckoutStep 'file-0' 'diff-ready'} 0 0 -Filter
    Invoke-FindProjection 'ALT is still present in the context' {Invoke-CheckoutClick '仅改动'} 1 1 -Filter
    Invoke-FindProjection 'leave filtering before checking limits' {Invoke-CheckoutStep 'leave-diff-input' 'diff-panel-closed'} 0 9
    Invoke-FindProjection 'long-line file loaded' {Invoke-CheckoutStep 'file-2' 'diff-ready'} 0 7
    Invoke-CheckoutClick 'diff-cell-20' -Secondary
    Wait-FindControls '4097 bytes cannot become a truncated query' $popup @('diff-find-selection')
    Invoke-CheckoutClick 'diff-select-visible'
    Wait-FindControls 'both source lines selected' @('diff-selection-menu') $popup
    Invoke-CheckoutStep 'diff-selection-menu' 'diff-menu'
    Wait-FindControls 'multiline selection cannot become a single-line query' $popup @('diff-find-selection')
    $probe.Key(0x1b)
    Wait-FindControls 'menu dismissed before wrapping' @('diff-wrap') $popup
    # Reflow would otherwise scroll to the end of the 4097-byte line.
    Invoke-CheckoutStep 'diff-first-change' 'diff-change 1/1 source=5'
    Invoke-FindProjection 'wrap complete source lines' {Invoke-CheckoutClick 'diff-wrap'} 0 8 -Wrap
    $last=@(Get-FindLayouts)[-1]
    if ($last -notmatch 'hidden=(\d+)') {throw 'Missing wrapped header size.'}
    $cell='diff-cell-'+(3*([int]$Matches[1]+1)+2)
    Wait-FindControls 'first wrapped fragment visible' @($cell) $popup
    Invoke-CheckoutClick $cell -Secondary
    Wait-FindControls 'wrapped source line offers Find' ($popup+'diff-find-selection')
    Invoke-FindProjection 'whole wrapped line is unique despite a shared prefix' {
        Invoke-CheckoutStep 'diff-find-selection' 'diff-find-selection'
    } 1 2 -Wrap -Filter
    Wait-FindControls 'wrapped query focused, no write actions' ($find+'text-input-ready') ($popup+'diff-regex-error')
    Test-FindHit 1
    $report.ExitCode=Close-CheckoutPhase 'find-selection'
    if ([RevGroveProbe]::ReadShared($events) -match '\t(write-|error )') {throw 'Unexpected write or application error.'}
    Test-CheckoutValue (Get-FindProof) $proof 'HEAD, index entries, status and all source bytes unchanged'
    if ($ReadOnly) {
        if ((Test-Path "$run\data\session.json") -or (Test-Path "$run\data\recovery")) {throw 'Read-only session or recovery write.'}
        $report.Checks.Add('no session or recovery writes after read-only exit')
    }
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {Stop-CheckoutWindow}
if (!$report.Passed) {throw 'Find selection window did not close normally.'}
Write-Host "PASS DiffFindSelection $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
