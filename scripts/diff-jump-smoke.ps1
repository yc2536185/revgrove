#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)
# An isolated local fixture on the same private desktop as reader-refresh.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='DiffJump'
$report.ReadOnly=[bool]$ReadOnly
$scroll=Join-Path $run 'scroll.tsv'
$trace=Join-Path $run 'git.jsonl'
$jumpOnly=@('diff-jump-input','jump-go')
$field=$jumpOnly+'leave-diff-input'
$closed=@('跳行','diff-map')
$writes=@('暂存选区','暂存此块','取消暂存选区','取消暂存此块','run-action','diff-copy-patch')

function Read-JumpFrame {
    if (!(Test-Path -LiteralPath $layout)) {return @{}}
    return ([RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable)
}
function Wait-JumpFrame([string]$Label,[string[]]$With,[string[]]$Without=@()) {
    Wait-CheckoutCondition $Label {
        $v=Read-JumpFrame
        foreach ($key in $With) {if (!$v.Contains($key)) {return $false}}
        foreach ($key in $Without) {if ($v.Contains($key)) {return $false}}
        if ($With -contains 'text-input-ready' -and $With -contains 'diff-find-input') {
            $handler=$v['text-input-ready']
            $target=$v['diff-find-input']
            if ([math]::Abs($target[0]-$handler[0])+2 -ge $target[2]/2 -or
                [math]::Abs($target[1]-$handler[1])+2 -ge $target[3]/2) {return $false}
        }
        return $true
    }
}
function Get-JumpTop {
    if (!(Test-Path -LiteralPath $scroll)) {return -1}
    $list=[RevGroveProbe]::ReadRecords($scroll)
    for ($i=$list.Length-1;$i -ge 0;$i--) {
        if ($list[$i] -match '^patch\t(\d+)\t(\d+)' -and ([int]$Matches[2]-[int]$Matches[1]) -gt 1) {
            return [int]$Matches[1]
        }
    }
    return -1
}
function Get-JumpGitCount {
    if (!(Test-Path -LiteralPath $trace)) {return 0}
    @([RevGroveProbe]::ReadRecords($trace) | Where-Object {$_ -match '"event"\s*:\s*"start"'}).Count
}
function Save-JumpFrame([string]$Name) {
    if (!$CaptureImages) {return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "captured $Name" {!(Test-Path -LiteralPath $flag)}
    $meta=Get-Content -LiteralPath "$run\frame.json" -Raw | ConvertFrom-Json -AsHashtable
    if ($meta.Contains('capture_error')) {throw $meta.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
}
function Open-JumpField([string]$Value,[switch]$Command) {
    if ($Command) {
        $prior=Get-CheckoutCount 'diff-jump-open'
        Invoke-CheckoutClick 'palette'
        Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>GoLine'
        Wait-JumpFrame 'one jump command' @('palette-row-0','dismiss-palette') @('palette-row-1')
        $probe.Key(13)
        Wait-CheckoutCondition 'command opened the same jump field' {(Get-CheckoutCount 'diff-jump-open') -gt $prior}
    } else {
        Invoke-CheckoutStep '跳行' 'diff-jump-open'
    }
    Send-CheckoutFieldText 'diff-jump-input' 'jump-go' $Value
}
function Close-JumpPreview([int]$Top) {
    if ($Top -lt 0) {throw 'Missing original viewport trace.'}
    $before=Get-CheckoutCount 'diff-jump-cancel'
    $probe.Key(27)
    Wait-CheckoutCondition "Escape restored the previous viewport at $Top" {
        $v=Read-JumpFrame
        $currentTop=Get-JumpTop
        (Get-CheckoutCount 'diff-jump-cancel') -gt $before -and
            !$v.Contains('diff-jump-input') -and $v.Contains('跳行') -and
            $currentTop -ge 0 -and [Math]::Abs($currentTop-$Top) -le 1
    }
}
function Move-JumpViewport([string]$Control,[string]$Feedback,[int]$Original) {
    Wait-JumpFrame "temporary $Feedback view ready for wheel over $Control" ($field+@($Feedback,$Control)) @('jump-preview')
    $box=(Read-JumpFrame)[$Control]
    if (!$box -or $box[2] -lt 4 -or $box[3] -lt 4) {throw "Missing $Control wheel target."}
    $null=$probe.WheelAt($box[0],$box[1],-4)
    $report.Clicks.Add("wheel $Control")
    Wait-CheckoutCondition "wheel really moved only the temporary $Feedback view" {
        $top=Get-JumpTop
        $v=Read-JumpFrame
        $top -ge 0 -and [Math]::Abs($top-$Original) -ge 2 -and
            $v.Contains($Feedback) -and $v.Contains('diff-jump-input')
    }
}
function Test-JumpVisible([string]$Query,[int]$Line,[string]$Lane,[string[]]$Extra=@()) {
    # The fixture consists entirely of 300 deleted lines followed by 300
    # added lines. A physical patch number and a split visual row differ.
    $patch=if ($Lane -eq 'right') {$Line+305} else {$Line+5}
    $side=if ($Lane -eq 'right') {2} else {1}
    $cell=3*($Line+4)+$side
    $mark="jump-flash-$Lane-$patch"
    $top=Get-JumpTop
    Open-JumpField $Query
    $other=if ($Lane -eq 'right') {"jump-flash-left-$($Line+5)"} else {"jump-flash-right-$($Line+305)"}
    Wait-JumpFrame "typed $Query previews only $Lane" ($field+$Extra+@('jump-preview',$mark,"diff-cell-$cell")) @('jump-invalid',$other)
    if ((Read-JumpFrame).Contains($other)) {throw 'The opposite side was also highlighted.'}
    Save-JumpFrame "preview-$Lane-$Line-$($report.Clicks.Count)"
    Wait-JumpFrame 'the highlight expires while the preview stays visible' ($field+@('jump-preview',"diff-cell-$cell")) @($mark)
    Close-JumpPreview $top
}
function Get-JumpProof {
    @((Invoke-CheckoutGit @('rev-parse','HEAD')),(Invoke-CheckoutGit @('ls-files','--stage','-z')),
      (Invoke-CheckoutGit @('status','--porcelain=v1','-z')),(Get-FileHash -LiteralPath $file).Hash,
      (Get-FileHash -LiteralPath $fold).Hash,(Get-FileHash -LiteralPath $shifted).Hash) -join [char]0
}

try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Jump Fixture')
    $null=Invoke-CheckoutGit @('config','user.email','jump@example.invalid')
    $null=Invoke-CheckoutGit @('config','core.autocrlf','false')
    $file=Join-Path $repo 'a-中文.st'
    $fold=Join-Path $repo 'b-fold.st'
    $shifted=Join-Path $repo 'c-shifted.st'
    $lines=[string[]]@(1..60 | ForEach-Object {"original $_"})
    [IO.File]::WriteAllLines($shifted,$lines)
    $body=[string[]]@(1..20 | ForEach-Object {"unchanged $_"})
    [IO.File]::WriteAllLines($fold,$body)
    [IO.File]::WriteAllLines($file,[string[]]@(1..300 | ForEach-Object {"OLD_$_"}))
    $null=Invoke-CheckoutGit @('add','-A')
    $null=Invoke-CheckoutGit @('commit','-qm','initial','--no-gpg-sign')
    $body[3]='changed four'
    $body[9]='changed ten'
    $newLines=[string[]](@(1..6 | ForEach-Object {"inserted $_"})+$lines)
    $newLines[35]='replacement 30'
    [IO.File]::WriteAllLines($shifted,$newLines)
    [IO.File]::WriteAllLines($fold,$body)
    [IO.File]::WriteAllLines($file,[string[]]@(1..300 | ForEach-Object {"NEW_$_"}))
    $null=Invoke-CheckoutGit @('add','-A')
    $null=Invoke-CheckoutGit @('commit','-qm','new lines','--no-gpg-sign')
    $null=Invoke-CheckoutGit @('worktree','add','-q','--detach',$linked,'HEAD')
    [IO.File]::WriteAllLines($file,[string[]]@(1..300 | ForEach-Object {"LOCAL_$_"}))
    $raw=(Invoke-CheckoutGit @('diff','--no-color','--no-ext-diff','--no-textconv','HEAD^','HEAD','--','a-中文.st')) -split '\r?\n'
    if ($raw.Count -ne 605 -or $raw[4] -notmatch '^@@ -1,300 \+1,300 @@' -or
        $raw[184] -cne '-OLD_180' -or $raw[554] -cne '+NEW_250') {throw 'Unexpected fixture line mapping.'}
    $shiftPatch=(Invoke-CheckoutGit @('diff','--no-color','--no-ext-diff','--no-textconv','-U3','HEAD^','HEAD','--','c-shifted.st')) -split '\r?\n'
    $bodyRow=[array]::IndexOf($shiftPatch,' original 28')
    if ($bodyRow -lt 2 -or $shiftPatch[$bodyRow-2] -notmatch '^@@ -27,7 \+33,7 @@' -or
        $shiftPatch[4] -notmatch '^@@ -1,3 \+1,9 @@') {throw 'Unexpected shifted context fixture.'}
    $patchLine=$bodyRow+1
    $original=Get-JumpProof
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']=Join-Path $run 'data'
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_SCROLL_TRACE']=$scroll
    $start.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
    if ($CaptureImages) {$start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    if ($ReadOnly) {$probe.Start($start,$repo,$true)} else {$probe.Start($start,$repo)}
    Invoke-CheckoutClick 'side-group-0'
    Wait-JumpFrame 'original split change and checkout visible' ($closed+@('diff-cell-17','file-1','wt-1')) ($field+$writes)
    Wait-CheckoutCondition 'Git Trace2 and patch viewport ready' {(Get-JumpGitCount) -gt 0 -and (Get-JumpTop) -eq 0}
    Wait-CheckoutCondition 'startup queries have settled before counting preview-only Git starts' {
        $count=Get-JumpGitCount
        [Threading.Thread]::Sleep(350)
        $count -gt 0 -and $count -eq (Get-JumpGitCount)
    }
    $gitCount=Get-JumpGitCount
    Test-JumpVisible '+250' 250 'right'
    Test-JumpVisible '-180' 180 'left'
    Test-JumpVisible '#555' 250 'right'
    Test-CheckoutValue (Get-JumpGitCount) $gitCount 'ordinary previews started no Git commands'

    Open-JumpField '-180' -Command
    Wait-JumpFrame 'command route previews old line 180' ($field+'jump-flash-left-185') $writes
    $probe.Key(13)
    Wait-JumpFrame 'Enter retains the target after closing the input' ($closed+@('diff-cell-553','jump-flash-left-185')) ($field+$writes)
    Wait-CheckoutCondition 'target was centered on the old side' {(Get-JumpTop) -gt 125}
    $saved=Get-JumpTop
    Open-JumpField '+2'
    $probe.Text('50')
    Wait-JumpFrame 'rapid updates end at new line 250' ($field+@('jump-preview','jump-flash-right-555')) @('jump-flash-right-307')
    $probe.Text('0')
    Wait-JumpFrame 'an out-of-range edit clears the old preview' ($field+'jump-invalid') @('jump-preview','jump-flash-right-555')
    $probe.Key(13)
    Wait-JumpFrame 'invalid Enter keeps the editor and original position' ($field+@('jump-invalid','diff-cell-553')) $writes
    Move-JumpViewport 'rail-patch' 'jump-invalid' $saved
    Close-JumpPreview $saved
    Open-JumpField '#1'
    Wait-JumpFrame 'preview does not expand a hidden preamble' ($field+'jump-header') @('diff-cell-0')
    Move-JumpViewport 'diff-map' 'jump-header' $saved
    Close-JumpPreview $saved
    Test-CheckoutValue (Get-JumpGitCount) $gitCount 'jump confirmation and invalid edits started no Git commands'

    Invoke-CheckoutStep '查找' 'diff-find-open'
    Send-CheckoutFieldText 'diff-find-input' '仅匹配行' 'NEW_300'
    Invoke-CheckoutClick '仅匹配行'
    Wait-CheckoutCondition 'search shows only the last replacement row' {
        @([RevGroveProbe]::ReadRecords($events) -match 'diff-layout rows=1 hits=1 .*filter=true').Count -gt 0
    }
    Open-JumpField '+120' -Command
    Wait-JumpFrame 'a hidden match target is described without changing the filter' ($field+'jump-filtered') ($writes+'jump-preview')
    $probe.Key(27)
    # Find and Go to Line share the same close button. The restored
    # filter keeps that button, but has no jump field or preview.
    Wait-JumpFrame 'Escape restores the filtered search and its input focus' @('diff-find-input','text-input-ready','仅匹配行','diff-cell-2','leave-diff-input') ($jumpOnly+$writes+@('jump-preview','jump-filtered','jump-invalid'))
    Open-JumpField '+120' -Command
    Wait-JumpFrame 'the restored query still hides the target' ($field+'jump-filtered')
    Invoke-CheckoutStep 'jump-go' 'diff-jump-ok'
    Wait-JumpFrame 'confirm from a filter reveals row 120' ($closed+'diff-cell-374') ($field+@('diff-find-input','jump-filtered'))
    Invoke-CheckoutClick '单栏'
    Wait-CheckoutCondition 'unified view prepared' {
        @([RevGroveProbe]::ReadRecords($events) -match 'diff-layout rows=605 .*unified=true').Count -gt 0
    }
    # Layout readiness precedes scrolling to the committed line. The
    # same +120 is split row 124 but unified patch index 424 (cell 1272).
    # Never compare the old split top with the restored unified viewport.
    $ready=@{Top=-1}
    Wait-CheckoutCondition 'unified row 425 is centered before opening the jump field' {
        $v=Read-JumpFrame
        $top=Get-JumpTop
        $last=$ready.Top
        $ready.Top=-1
        if (!$v.Contains('diff-cell-1272') -or $v.Contains('diff-cell-374') -or
            !$v.Contains('跳行') -or $v.Contains('jump-go') -or $top -lt 301) {return $false}
        $ready.Top=$top
        return $last -eq $top
    }
    $unifiedTop=$ready.Top
    Open-JumpField '+120'
    Wait-JumpFrame 'unified highlight paints the correct physical patch row' ($field+@('jump-preview','jump-flash-unified-425','diff-cell-1272')) $writes
    Close-JumpPreview $unifiedTop
    # A second preview has to move away from that row and return to it.
    Open-JumpField '+230'
    Wait-JumpFrame 'unified preview scrolls away from the committed line' ($field+@('jump-preview','jump-flash-unified-535','diff-cell-1602')) ($writes+'diff-cell-1272')
    Close-JumpPreview $unifiedTop
    Wait-JumpFrame 'unified view returns to the confirmed line' ($closed+'diff-cell-1272') ($field+'diff-cell-1602')
    Invoke-CheckoutClick '双栏'
    Wait-JumpFrame 'return to original two-pane layout' ($closed+'diff-cell-374')

    Open-JumpField '+230'
    Wait-JumpFrame 'preview exists before a refresh' ($field+'jump-preview')
    $before=Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    Wait-CheckoutCondition 'F5 retires the previous request' {(Get-CheckoutCount 'history-complete') -gt $before}
    Wait-JumpFrame 'no old preview after F5' $closed ($field+@('jump-preview','jump-flash-right-535'))
    Open-JumpField '+240'
    Wait-JumpFrame 'preview exists before changing files' ($field+'jump-preview')
    Invoke-CheckoutStep 'file-1' 'diff-ready'
    Wait-JumpFrame 'new file has independently foldable context' ($closed+'diff-fold-4') ($field+'jump-preview')
    Invoke-CheckoutClick 'diff-fold-4'
    Wait-CheckoutCondition 'actual context collapsed' {
        @([RevGroveProbe]::ReadRecords($events) -match 'diff-folded groups=1 ').Count -gt 0
    }
    Open-JumpField '+7'
    Wait-JumpFrame 'folded target is described but not exposed' ($field+'jump-folded') ($writes+'jump-preview')
    Close-JumpPreview 0
    Open-JumpField '+7'
    Wait-JumpFrame 'Escape retained the fold' ($field+'jump-folded')
    Invoke-CheckoutStep 'jump-go' 'diff-jump-ok'
    Wait-JumpFrame 'confirmation reveals the selected context row' ($closed+'jump-flash-right-13') ($field+$writes)
    Open-JumpField '#1'
    Wait-JumpFrame 'hidden metadata is still protected' ($field+'jump-header')
    Invoke-CheckoutStep 'jump-go' 'diff-jump-ok'
    Wait-JumpFrame 'confirmed patch header becomes visible' ($closed+@('diff-cell-0','jump-flash-unified-1')) ($field+$writes)
    Wait-JumpFrame 'header remains visible after its one highlight expires' ($closed+'diff-cell-0') ($field+$writes+'jump-flash-unified-1')

    Invoke-CheckoutStep 'file-2' 'diff-ready'
    Wait-JumpFrame 'shifted context ready' ($closed+'diff-cell-0') ($field+$writes)
    $oldMark="jump-flash-left-$patchLine"
    $newMark="jump-flash-right-$patchLine"
    Open-JumpField '28'
    Wait-JumpFrame 'bare 28 falls back to old context, not adjacent new 34' ($field+@('jump-preview',$oldMark)) ($writes+$newMark)
    Close-JumpPreview 0
    Open-JumpField '34'
    Wait-JumpFrame 'bare 34 prefers the new side on the same context row' ($field+@('jump-preview',$newMark)) ($writes+$oldMark)
    Close-JumpPreview 0
    Open-JumpField "+28"
    Wait-JumpFrame 'explicit new 28 cannot borrow the old row' ($field+'jump-invalid') ($writes+@($oldMark,$newMark))
    Close-JumpPreview 0
    Open-JumpField "#$patchLine"
    Wait-JumpFrame 'physical row highlights both shared context cells' ($field+@('jump-preview',$oldMark,$newMark)) $writes
    Close-JumpPreview 0

    Invoke-CheckoutStep 'file-0' 'diff-ready'
    Wait-JumpFrame 'back on the original large diff' ($closed+'diff-cell-17')
    Open-JumpField '+221'
    Wait-JumpFrame 'preview exists before switching tabs' ($field+'jump-preview')
    Invoke-CheckoutStep 'wt-1' 'history-complete' -Double
    Wait-JumpFrame 'other checkout never inherits a preview' @('tab-1','跳行') $field
    Invoke-CheckoutClick 'tab-0'
    Wait-JumpFrame 'returning to a warm tab discards the obsolete preview' ($closed+'diff-cell-17') ($field+'jump-preview')

    Invoke-CheckoutStep '文件历史' 'inspect-ready rows=2 blame=false'
    Invoke-CheckoutStep 'history-read-0' 'file-single-open'
    Wait-JumpFrame 'a single committed file is opened first' @('revision-file-active','byte-page-1')
    Invoke-CheckoutStep 'revision-change' 'file-single-change'
    Wait-JumpFrame 'single revision diff is read-only' ($closed+'revision-change-active') $writes
    Test-JumpVisible '+250' 250 'right' @('revision-change-active')
    Invoke-CheckoutStep 'revisions-back' 'file-revisions-back'
    Invoke-CheckoutStep 'history-compare-1' 'file-revisions-pin'
    Invoke-CheckoutStep 'history-compare-0' 'file-revisions-open'
    Wait-JumpFrame 'two immutable versions compared' ($closed+'revisions-swap') $writes
    Test-JumpVisible '-180' 180 'left' @('revisions-swap')
    Open-JumpField '+220'
    Invoke-CheckoutStep 'revisions-swap' 'file-revisions-swap'
    Wait-JumpFrame 'swap retires the preview and field' ($closed+'revisions-swap') ($field+$writes)
    Invoke-CheckoutStep 'revisions-back' 'file-revisions-back'

    Invoke-CheckoutStep 'local' 'local-open'
    Wait-JumpFrame 'worktree diff ready' ($closed+'diff-cell-17') $writes
    Invoke-CheckoutClick 'diff-cell-17'
    $retained=@()
    $blocked=$writes
    if (!$ReadOnly) {
        $retained=@('暂存选区','暂存此块')
        $blocked=@('run-action')
    }
    $allowed=$retained+'diff-selection-menu'
    Wait-JumpFrame 'original local row selected' ($allowed+'diff-map') $blocked
    $top=Get-JumpTop
    Open-JumpField '+250'
    Wait-JumpFrame 'preview alone never changes selection authority' ($field+@('jump-preview','jump-flash-right-555')+$retained) $blocked
    Close-JumpPreview $top
    Wait-JumpFrame 'original row selection survives cancellation' ($allowed+'diff-cell-17') $blocked
    Open-JumpField '+250'
    Wait-JumpFrame 'original authority retained before confirming a new cursor' ($field+@('jump-preview','jump-flash-right-555')+$retained) $blocked
    $prior=Get-CheckoutCount 'diff-jump-ok'
    $probe.Key(13)
    Wait-CheckoutCondition 'accepted the new local cursor' {(Get-CheckoutCount 'diff-jump-ok') -gt $prior}
    Wait-JumpFrame 'confirmed jump cleared both local write choices and selection menu' ($closed+'diff-cell-764') ($field+$writes+'diff-selection-menu')
    if ((Get-JumpProof) -cne $original -or @([RevGroveProbe]::ReadRecords($events) -match '\t(write-|error |file-revisions-error)').Count) {
        throw 'Unexpected change to the fixture or an application error.'
    }
    if ($ReadOnly -and (Test-Path -LiteralPath "$run\data\session.json")) {throw 'Read-only session was saved.'}
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {Stop-CheckoutWindow}
if (!$report.Passed) {throw 'Window did not close cleanly.'}
Write-Host "PASS DiffJump $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
