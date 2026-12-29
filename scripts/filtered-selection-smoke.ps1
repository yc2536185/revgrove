#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='FilteredSelection'
$cleared='diff-selection-cleared visibility'
function Wait-FilteredRows([int]$Side) {
    Wait-CheckoutCondition "three projected source rows in column $Side" {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains("diff-cell-$Side") -and $v.Contains("diff-cell-$(6+$Side)") -and
            !$v.Contains("diff-cell-$(9+$Side)") -and $v.Contains('仅匹配行')
    }
}
function Save-FilterImage([string]$Name) {
    if (!$CaptureImages){return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "paint $Name" {!(Test-Path -LiteralPath $flag)}
    $frame=Get-Content "$run\frame.json" -Raw|ConvertFrom-Json -AsHashtable
    if ($frame.Contains('capture_error')) {throw $frame.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
}
function Invoke-FilterDrag([int]$Column,[int]$From,[int]$To) {
    $a=Get-CheckoutRegion "diff-cell-$(3*$From+$Column)"
    $b=Get-CheckoutRegion "diff-cell-$(3*$To+$Column)"
    $x=[int]($a[0]-$a[2]/2+25)
    $prior=Get-CheckoutCount 'diff-text-selected'
    $probe.Pointer(0x200,$x,$a[1],0)
    $probe.Pointer(0x201,$x,$a[1],1)
    [Threading.Thread]::Sleep(95)
    $probe.Pointer(0x200,$x,$b[1],1)
    [Threading.Thread]::Sleep(120)
    $probe.Pointer(0x202,$x,$b[1],0)
    Wait-CheckoutCondition "complete-line drag $Column $From to $To" {(Get-CheckoutCount 'diff-text-selected') -gt $prior}
    if ($CaptureImages) {
        # Verify the real selection model, never the OS clipboard.
        $rows=@('MATCH-甲','MATCH-乙','MATCH-丙')
        $values=$rows[[math]::Min($From,$To)..[math]::Max($From,$To)]
        $bytes=[Text.Encoding]::UTF8.GetBytes(($values -join [Environment]::NewLine))
        $checksum=[long]0
        foreach ($n in $bytes) { $checksum=($checksum*131+$n) -band 4294967295L }
        $value="diff-drag-copy bytes=$($bytes.Length) tabs=0 crlf=$($values.Count-1) check=$checksum"
        Wait-CheckoutCondition "exact visible text $Column $From to $To" {
            $copies=@([RevGroveProbe]::ReadRecords($events)|Where-Object {$_ -match 'diff-drag-copy '})
            $copies.Count -gt $prior -and $copies[-1].EndsWith($value)
        }
    }
}
function Test-ClosedView([string]$Name,[bool]$Retained,[int]$ExpectedCleared) {
    $probe.Key(0x1b)
    Wait-CheckoutCondition "unfiltered view settled $Name" {
        !(Get-CheckoutRegion '仅匹配行') -and (Get-CheckoutRegion 'diff-wrap') -and (Get-CheckoutRegion 'diff-cell-12')
    }
    [Threading.Thread]::Sleep(230)
    $retainedNow=[bool](Get-CheckoutRegion 'diff-selection-menu')
    $report[$Name]=@{SelectionPresent=$retainedNow; Cleared=(Get-CheckoutCount $cleared)}
    Save-FilterImage $Name
    Test-CheckoutValue "$retainedNow" "$Retained" "visibility ownership $Name"
    Test-CheckoutValue (Get-CheckoutCount $cleared) $ExpectedCleared "notice count $Name"
    if ((Get-CheckoutRegion '暂存选区') -or (Get-CheckoutRegion '暂存此块')) {throw 'Filtering granted a write selection.'}
}

function Test-EofGitShape {
    # Git may localize the annotation text. Its prefix, position and the
    # empty deletion remain invariant. Invoke-CheckoutGit trims the final LF.
    $base=@('diff','--no-color','--no-ext-diff','--no-textconv','--ignore-cr-at-eol')
    foreach ($context in 3,5) {
        $patch=Invoke-CheckoutGit ($base+@("-U$context",'--','zz-eof.txt'))
        if ($patch -cnotmatch '(?m)^@@ -1,3 \+1,2 @@[^\n]*\n-before\r?\n\+after\r?\n last\r?\n\\ [^\n]+\n-\z') {
            throw "Git did not produce the one-sided EOF fixture at -U$context."
        }
        $report.Checks.Add("Git -U$context has context, EOF marker, empty deletion")
    }
    $zero=Invoke-CheckoutGit ($base+@('-U0','--','zz-eof.txt'))
    if ($zero -cmatch '(?m)^\\ ' -or $zero -cnotmatch '(?m)^@@ -3 \+2,0 @@[^\n]*\n-\z') {
        throw 'Expected an empty new range with no context marker at -U0.'
    }
    $report.Checks.Add('Git -U0 has the empty deletion only in its final hunk')
}

function Wait-EofRows([string]$Label,[switch]$Split,[switch]$Ignored,[switch]$Zero) {
    $eof=if ($Split) {'diff-eof-right-2'} else {'diff-eof-unified-2'}
    $deleted=if ($Split) {'diff-empty-delete-left-3'} else {'diff-empty-delete-unified-3'}
    Wait-CheckoutCondition $Label {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $row=$v[$deleted]
        $markers=@($v.Keys -match '^diff-eof-')
        if (!$row -or !$v.Contains('暂存文件') -or $v.Contains('diff-reset') -ne [bool]$Ignored) {return $false}
        if ($Zero) {return $markers.Count -eq 0}
        $mark=$v[$eof]
        if (!$mark -or $markers.Count -ne 1 -or ($Split -and $mark[0] -le $row[0])) {return $false}
        # Exact Git emits the marker last. In the ignored projection only
        # the new side ends at the context line, before the old blank row.
        if ($Ignored) {return $mark[1] -lt $row[1]}
        return $mark[1] -gt $row[1]
    }
}

function Test-EofSelection([string]$Cell,[bool]$Writable) {
    Invoke-CheckoutClick $Cell
    Wait-CheckoutCondition "$Cell partial controls = $Writable" {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains('diff-selection-menu') -and $v.Contains('暂存文件') -and
            ($v.Contains('暂存选区') -eq $Writable) -and ($v.Contains('暂存此块') -eq $Writable)
    }
}

function Test-ContextEof([string]$Path) {
    [IO.File]::WriteAllText($Path,('after'+[char]10+'last'))
    $before=(Get-FileHash -LiteralPath $Path).Hash
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    Test-EofGitShape
    # The two files used above are already modified and sort before zz-eof.
    Invoke-CheckoutStep 'file-2' 'diff-ready'
    Wait-EofRows 'exact unified patch shows old blank line 3 before the new EOF at line 2'
    Test-EofSelection 'diff-empty-delete-unified-3' $true
    Invoke-CheckoutClick 'diff-settings'
    Invoke-CheckoutStep 'diff-cr' 'diff-ready'
    Wait-EofRows 'ignored unified patch retains the empty deletion after EOF' -Ignored
    Test-EofSelection 'diff-empty-delete-unified-3' $false
    Save-FilterImage 'context-eof-unified'
    Invoke-CheckoutClick '双栏'
    Wait-EofRows 'only right EOF 2 above the left deletion 3' -Ignored -Split
    Test-EofSelection 'diff-empty-delete-left-3' $false
    Save-FilterImage 'context-eof-split'
    Invoke-CheckoutClick 'recovery'
    Wait-CheckoutCondition 'ignored context cannot authorize partial discard' {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains('discard-files') -and !$v.Contains('discard-selection') -and !$v.Contains('discard-hunk')
    }
    Invoke-CheckoutClick 'recovery-close'
    Invoke-CheckoutStep 'patch-tools' 'patch-dialog'
    Wait-CheckoutCondition 'ignored context cannot export projected lines' {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains('patch-current') -and $v.Contains('patch-submit') -and !$v.Contains('patch-lines')
    }
    Invoke-CheckoutClick 'patch-close'
    Invoke-CheckoutStep 'diff-context-0' 'diff-ready'
    Wait-EofRows 'no artificial marker with zero context' -Ignored -Split -Zero
    Test-EofSelection 'diff-empty-delete-left-3' $false
    Invoke-CheckoutStep 'diff-context-5' 'diff-ready'
    Wait-EofRows 'five context lines restore right EOF and left deletion' -Ignored -Split
    Invoke-CheckoutStep 'diff-reset' 'diff-ready'
    Wait-EofRows 'default split patch restores original order' -Split
    Test-EofSelection 'diff-empty-delete-left-3' $true
    Test-CheckoutValue (Get-FileHash -LiteralPath $Path).Hash $before 'EOF fixture unchanged by reading and selection'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'EOF checks preserved HEAD'
}
function Test-ContextEndings([string]$Path) {
    # The new lines use LF, CRLF and EOF respectively where the old lines
    # use CRLF, LF and LF. Both hunk counts reach zero at the same time.
    [IO.File]::WriteAllText($Path,"shared`none`ntwo`r`nafter`nlast")
    $before=(Get-FileHash -LiteralPath $Path).Hash
    $patch=Invoke-CheckoutGit @('diff','--no-color','--no-ext-diff','--no-textconv','--ignore-cr-at-eol','-U3','--','zzz-endings.txt')
    if (!$patch.Contains("`n shared`n one`n two`r`n-before`n+after`n last`n\ ")) {
        throw 'Unexpected filtered context bytes for the mixed endings fixture.'
    }
    $report.Checks.Add('Git supplies the new LF, CRLF and final EOF on common rows')
    Invoke-CheckoutStep 'file-3' 'diff-ready'
    Invoke-CheckoutClick 'diff-endings'
    Wait-CheckoutCondition 'unfiltered common line has both ending badges' {
        (Get-CheckoutRegion 'diff-eol-left-1') -and (Get-CheckoutRegion 'diff-eol-right-1')
    }
    Invoke-CheckoutStep 'diff-cr' 'diff-ready'
    Wait-CheckoutCondition 'only right endings and right EOF despite equal hunk counts' {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains('diff-eol-right-1') -and $v.Contains('diff-eol-right-2') -and
            $v.Contains('diff-eol-right-3') -and $v.Contains('diff-eol-right-5') -and
            $v.Contains('diff-eof-right-5') -and !($v.Keys -match '^diff-(eol|eof)-left-')
    }
    Save-FilterImage 'context-endings-split'
    Invoke-CheckoutClick '单栏'
    Wait-CheckoutCondition 'unified common badges identify the new side' {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains('diff-eol-new-2') -and $v.Contains('diff-eol-new-3') -and
            $v.Contains('diff-eol-new-5') -and $v.Contains('diff-eof-unified-5') -and
            !($v.Keys -match '^diff-eol-unified-')
    }
    Save-FilterImage 'context-endings-unified'
    Invoke-CheckoutStep 'diff-reset' 'diff-ready'
    Wait-CheckoutCondition 'reset removes the new-side qualifier' {
        (Get-CheckoutRegion 'diff-eol-unified-1') -and !(Get-CheckoutRegion 'diff-eol-new-1')
    }
    Test-CheckoutValue (Get-FileHash -LiteralPath $Path).Hash $before 'mixed endings unchanged'
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Filtered selection')
    $null=Invoke-CheckoutGit @('config','--local','user.email','filter@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $target=Join-Path $repo 'a-rows.txt'
    $other=Join-Path $repo 'z-neighbour.txt'
    $eofPath=Join-Path $repo 'zz-eof.txt'
    $endingsPath=Join-Path $repo 'zzz-endings.txt'
    [IO.File]::WriteAllLines($target,[string[]]@('old one','old two','old hidden','old last'))
    [IO.File]::WriteAllText($other,'before')
    [IO.File]::WriteAllText($eofPath,(@('before','last','','') -join [char]10))
    [IO.File]::WriteAllText($endingsPath,"shared`none`r`ntwo`nbefore`nlast`n")
    $null=Invoke-CheckoutGit @('add','--all')
    $null=Invoke-CheckoutGit @('commit','-qm','initial','--no-gpg-sign')
    $index=Invoke-CheckoutGit @('ls-files','--stage','-z')
    [IO.File]::WriteAllLines($target,[string[]]@('MATCH-甲','MATCH-乙','隐藏这一行','MATCH-丙'))
    $hash=(Get-FileHash -LiteralPath $target).Hash
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']="$run\data"
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    if ($CaptureImages){$info.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($info,$repo)
    Wait-CheckoutCondition 'private fixture ready' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-CheckoutStep 'local' 'local-open'
    Wait-CheckoutCondition 'four local source rows ready before searching' {
        ([RevGroveProbe]::ReadShared($events) -match '\tdiff-layout rows=9 hits=0 .*unified=false .*filter=false') -and
            (Get-CheckoutRegion '暂存文件') -and (Get-CheckoutRegion 'diff-cell-26')
    }
    Invoke-CheckoutStep '查找' 'diff-find-open'
    Send-CheckoutFieldText 'diff-find-input' '仅匹配行' 'MATCH'
    Wait-CheckoutCondition 'three matches before the filter is enabled' {
        [RevGroveProbe]::ReadShared($events) -match '\tdiff-layout rows=9 hits=3 .*unified=false .*filter=false'
    }
    Invoke-CheckoutClick '仅匹配行'
    Wait-FilteredRows 2
    Invoke-FilterDrag 2 0 2
    Save-FilterImage 'sparse'
    Test-ClosedView 'after-sparse' $false 1
    Invoke-CheckoutClick '查找'
    Wait-FilteredRows 2
    Invoke-FilterDrag 2 0 1
    Test-ClosedView 'after-contiguous' $true 1
    [IO.File]::AppendAllText($other,' update')
    Wait-CheckoutCondition 'unchanged text restores continuous selection only' {
        ([RevGroveProbe]::ReadShared($events) -match 'diff-restored text .*writable=false') -and
            (Get-CheckoutRegion 'diff-selection-menu') -and !(Get-CheckoutRegion '暂存选区')
    }
    Invoke-CheckoutClick '查找'
    Wait-FilteredRows 2
    Invoke-FilterDrag 2 2 0
    Invoke-CheckoutClick '仅匹配行'
    Wait-CheckoutCondition 'toggling the filter clears a reverse sparse selection' {(Get-CheckoutCount $cleared) -eq 2}
    Test-ClosedView 'after-toggle' $false 2
    Invoke-CheckoutClick '单栏'
    Invoke-CheckoutClick '查找'
    Invoke-CheckoutClick '仅匹配行'
    Wait-FilteredRows 0
    Invoke-FilterDrag 0 2 0
    Test-ClosedView 'after-unified' $false 3
    Test-CheckoutValue (Get-FileHash -LiteralPath $target).Hash $hash 'source unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage','-z')) $index 'index unchanged'
    Test-ContextEof $eofPath
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage','-z')) $index 'EOF checks preserved the index'
    Test-ContextEndings $endingsPath
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage','-z')) $index 'mixed endings checks preserved the index'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed){throw 'Filtered selection window did not close cleanly'}
Write-Host "PASS FilteredSelection $($report.Checks.Count) checks, $($report.Clicks.Count) measured controls."
