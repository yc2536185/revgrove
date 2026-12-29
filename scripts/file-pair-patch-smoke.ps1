#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [ValidateRange(15,180)][int]$TimeoutSeconds=60
)

# Only the private child HWND and new local fixtures. The verification
# checkouts do not share any object database with the source.
. "$PSScriptRoot\checkout-probe.ps1" -Suite file-pair-patch -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='FilePairPatch'
$report.ReadOnly=$ReadOnly.IsPresent
$pair=@('revisions-swap','revisions-back','revision-end-0','revision-end-1')
$dialog=@('file-pair-side-0','file-pair-side-1','file-pair-close')
$form=$dialog+@('file-pair-path','file-pair-browse','file-pair-preview')
$review=$dialog+@('file-pair-destination','file-pair-confirm','file-pair-edit')
$blocked=@('patch-tools','diff-copy-patch','暂存文件','暂存选区','取消暂存文件','取消暂存选区','file-stage','file-discard')
$old='z-旧 [x].st'
$current='a-新 [1].st'
$binary='b-data.bin'
$other='z-other.txt'
$temp=Join-Path $sample 'scratch'
$null=New-Item -ItemType Directory -Path $temp
$rootText=[Text.Encoding]::UTF8.GetBytes("header`r`nold  `r`nline`r`n")
$tipText=[Text.Encoding]::UTF8.GetBytes("header`nnew `nline`n")
$rootBytes=[byte[]]@(0,1,2,3,255,0)
$tipBytes=[byte[]]@(0,8,255,0,6,5,4)

function Get-PairFrame([string[]]$With,[string[]]$Without=@()) {
    $sampled=@{Last='';Frame=$null}
    Wait-CheckoutCondition "painted $($With -join ',') after $($report.Clicks.Count) clicks" {
        $last=$sampled.Last
        $sampled.Last=''
        if (!(Test-Path -LiteralPath $layout)) {return $false}
        $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        foreach ($key in $Without) {if ($frame.Contains($key)) {return $false}}
        $boxes=[ordered]@{}
        foreach ($key in $With) {
            $v=$frame[$key]
            if (!$v -or $v.Count -ne 4 -or $v[2] -lt 4 -or $v[3] -lt 4) {return $false}
            $boxes[$key]=$v
        }
        $sampled.Last=$boxes | ConvertTo-Json -Compress
        if ($last -cne $sampled.Last) {return $false}
        $sampled.Frame=$frame
        return $true
    }
    return $sampled.Frame
}

function Invoke-PairStep([string]$Key,[string[]]$After=@(),[string[]]$With=@(),[string[]]$Without=@()) {
    $frame=Get-PairFrame (@($Key)+$With) $Without
    $box=$frame[$Key]
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Key)
    if (!$After.Count) {return}
    Wait-CheckoutCondition "$Key -> $($After -join ', ')" {
        $lines=[RevGroveProbe]::ReadRecords($events)
        $next=0
        for ($i=$offset; $i -lt $lines.Count; $i++) {
            $actual=($lines[$i] -split [char]9)[-1]
            if ($actual -ceq $After[$next] -or $actual.StartsWith($After[$next]+' ',[StringComparison]::Ordinal)) {
                $next++
                if ($next -eq $After.Count) {return $true}
            } elseif ($actual -cmatch '^(file-pair-patch-|file-revisions-error|error |write-)') {
                throw "Unexpected $actual after $Key. See $run"
            }
        }
        return $false
    }
}

function Get-PairProof {
    $files=Get-ChildItem -LiteralPath $repo -File | Sort-Object Name | ForEach-Object {
        $_.Name+'='+(Get-FileHash -LiteralPath $_.FullName).Hash
    }
    return (@(
        (Invoke-CheckoutGit @('rev-parse','HEAD')),
        (Invoke-CheckoutGit @('show-ref')),
        (Invoke-CheckoutGit @('ls-files','--stage','-z')),
        (Invoke-CheckoutGit @('status','--porcelain=v1','-z')),
        (Get-FileHash -LiteralPath "$repo\.git\config").Hash,
        ($files -join ',')
    ) -join [char]0)
}

function Open-FilePair([int]$Rows,[string]$Kind) {
    Invoke-PairStep '文件历史' "inspect-ready rows=$Rows blame=false" -Without $pair
    Invoke-PairStep "history-compare-$($Rows-1)" 'file-revisions-pin' -Without ($pair+'history-unpin')
    Invoke-PairStep 'history-compare-0' @('file-revisions-open',"file-revisions-ready kind=$Kind") -With 'history-unpin'
    if ($ReadOnly) {
        $null=Get-PairFrame $pair ($blocked+$dialog+'revisions-export')
    } else {
        $null=Get-PairFrame ($pair+'revisions-export') ($blocked+$dialog)
    }
}

function Open-PairExport {
    Invoke-PairStep 'revisions-export' 'file-pair-patch-open' -With $pair -Without ($dialog+$blocked)
    $null=Get-PairFrame $form @('file-pair-confirm','file-pair-saved','file-pair-error')
}
function Preview-PairPatch([string]$Path) {
    if (Test-Path -LiteralPath $Path) {throw 'Expected a new fixture destination'}
    Send-CheckoutFieldText 'file-pair-path' 'file-pair-preview' $Path
    Invoke-PairStep 'file-pair-preview' 'file-pair-patch-ready' -With $form -Without 'file-pair-confirm'
    $null=Get-PairFrame $review @('file-pair-path','file-pair-saved','file-pair-preview','text-input-ready')
    Test-CheckoutValue ([IO.File]::Exists($Path)) 'False' 'preview has not published any bytes'
}
function Close-PairExport {
    Invoke-PairStep 'file-pair-close' -With $dialog
    $null=Get-PairFrame ($pair+'revisions-export') ($blocked+$dialog)
}
function Save-PairPatch([string]$Path) {
    Open-PairExport
    Preview-PairPatch $Path
    Invoke-PairStep 'file-pair-confirm' 'file-pair-patch-saved' -With $review -Without 'file-pair-path'
    $null=Get-PairFrame ($dialog+'file-pair-saved') @('file-pair-preview','file-pair-confirm','file-pair-error')
    Test-CheckoutValue ([IO.File]::Exists($Path)) 'True' 'confirmation published a new file'
    Close-PairExport
}

function Test-PairReplay([string]$Path,[string]$From,[byte[]]$InputBytes,[string]$To,[string]$ExpectedOid,[bool]$IsBinary) {
    $replay=[IO.Path]::ChangeExtension($Path,'.replay')
    if ([IO.Path]::GetDirectoryName($replay) -cne $sample) {throw 'Unexpected replay destination'}
    $null=New-Item -ItemType Directory -Path $replay
    $null=Invoke-CheckoutGit @('-C',$replay,'init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('-C',$replay,'config','core.autocrlf','false')
    [IO.File]::WriteAllBytes((Join-Path $replay $From),$InputBytes)
    [IO.File]::WriteAllText((Join-Path $replay $other),'independent')
    $null=Invoke-CheckoutGit @('-C',$replay,'add','-A')
    $objects=Invoke-CheckoutGit @('-C',$replay,'cat-file','--batch-all-objects','--batch-check=%(objectname)')
    if (($objects -split '\r?\n') -ccontains $ExpectedOid) {throw 'Replay already contained the destination blob'}
    $raw=[IO.File]::ReadAllText($Path)
    if ($raw.Contains($other) -or $raw.Contains('DISK_ONLY') -or $raw.Contains('UNRELATED_CHANGE') -or
        $raw.Contains('GIT binary patch') -ne $IsBinary) {throw 'Unexpected content in the exported patch'}
    $null=Invoke-CheckoutGit @('-C',$replay,'apply','--check','--binary','--',$Path)
    $null=Invoke-CheckoutGit @('-C',$replay,'apply','--index','--binary','--whitespace=nowarn','--',$Path)
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$replay,'hash-object','--no-filters','--',$To)) $ExpectedOid 'working bytes match the selected object'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$replay,'rev-parse',(':'+$To))) $ExpectedOid 'index matches the selected object'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $replay $other))) 'independent' 'unrelated file preserved'
    if ($From -cne $To) {
        Test-CheckoutValue ([IO.File]::Exists((Join-Path $replay $From))) 'False' 'old historical name removed'
    }
    $expected=@($To,$other) | Sort-Object
    $actual=@((Invoke-CheckoutGit @('-C',$replay,'ls-files','-z')) -split [char]0 | Where-Object {$_}) | Sort-Object
    Test-CheckoutValue ($actual -join '|') ($expected -join '|') 'only the selected file changed'
}

try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Pair Fixture')
    $null=Invoke-CheckoutGit @('config','user.email','pair@example.invalid')
    $null=Invoke-CheckoutGit @('config','core.autocrlf','false')
    [IO.File]::WriteAllBytes((Join-Path $repo $old),$rootText)
    [IO.File]::WriteAllBytes((Join-Path $repo $binary),$rootBytes)
    [IO.File]::WriteAllText((Join-Path $repo $other),'other')
    $null=Invoke-CheckoutGit @('add','-A')
    $null=Invoke-CheckoutGit @('commit','-qm','start','--no-gpg-sign')
    $a=Invoke-CheckoutGit @('rev-parse',('HEAD:'+$old))
    $null=Invoke-CheckoutGit @('mv','--',$old,$current)
    $null=Invoke-CheckoutGit @('commit','-qm','rename','--no-gpg-sign')
    [IO.File]::WriteAllBytes((Join-Path $repo $current),$tipText)
    [IO.File]::WriteAllBytes((Join-Path $repo $binary),$tipBytes)
    [IO.File]::WriteAllText((Join-Path $repo $other),'UNRELATED_CHANGE')
    $null=Invoke-CheckoutGit @('commit','-qam','new bytes','--no-gpg-sign')
    $b=Invoke-CheckoutGit @('rev-parse',('HEAD:'+$current))
    $blob=Invoke-CheckoutGit @('rev-parse',('HEAD:'+$binary))
    [IO.File]::WriteAllText((Join-Path $repo $current),'DISK_ONLY')
    $before=Get-PairProof
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']=Join-Path $run 'data'
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['TEMP']=$start.Environment['TMP']=$temp
    $start.Environment['GIT_ALLOW_PROTOCOL']=''
    $probe.Start($start,$repo,$ReadOnly.IsPresent)
    Wait-CheckoutCondition 'history and selected patch ready' {
        (Get-CheckoutCount 'history-complete') -gt 0 -and (Get-CheckoutCount 'diff-ready') -gt 0
    }
    $probe.Resize(1380,960)
    Open-FilePair 3 'text'
    $forward=Join-Path $sample '正向 [1].patch'
    $reverse=Join-Path $sample '反向.patch'
    $dataPatch=Join-Path $sample 'data.patch'
    if (!$ReadOnly) {
        Invoke-PairStep 'whitespace' 'file-revisions-ready kind=text' -With $pair
        Invoke-PairStep 'diff-settings' -With $pair -Without 'diff-cr'
        Invoke-PairStep 'diff-cr' 'file-revisions-ready kind=text' -With $pair
        Invoke-PairStep 'diff-settings' -With 'diff-cr'
        $null=Get-PairFrame ($pair+'revisions-export') ($blocked+'diff-cr')
        Open-PairExport
        $aborted=Join-Path $sample 'cancel.patch'
        Preview-PairPatch $aborted
        $probe.Key(13)
        $null=Get-PairFrame $review @('file-pair-saved')
        Test-CheckoutValue ([IO.File]::Exists($aborted)) 'False' 'Enter cannot authorize saving'
        Invoke-PairStep 'file-pair-edit' 'file-pair-patch-edit' -With $review
        $late=Join-Path $sample 'late.patch'
        Preview-PairPatch $late
        [IO.File]::WriteAllText($late,'keep')
        Invoke-PairStep 'file-pair-confirm' 'file-pair-patch-failed' -With $review
        $null=Get-PairFrame ($form+'file-pair-error') @('file-pair-saved','file-pair-confirm')
        Test-CheckoutValue ([IO.File]::ReadAllText($late)) 'keep' 'a late destination was not replaced'
        Close-PairExport
        Open-PairExport
        Preview-PairPatch $aborted
        Close-PairExport
        Test-CheckoutValue ([IO.File]::Exists($aborted)) 'False' 'cancel discarded the reviewed patch'
        Save-PairPatch $forward
        Test-PairReplay $forward $old $rootText $current $b $false
    }
    Invoke-PairStep 'revisions-swap' @('file-revisions-swap','file-revisions-ready kind=text') -With $pair
    if (!$ReadOnly) {
        Save-PairPatch $reverse
        Test-PairReplay $reverse $current $tipText $old $a $false
    } else {
        $null=Get-PairFrame $pair ($blocked+$dialog+'revisions-export')
    }
    Invoke-PairStep 'revisions-back' 'file-revisions-back' -With $pair -Without $dialog
    Invoke-PairStep 'file-1' @('change-selection count=1','diff-ready') -With 'history-unpin' -Without $pair
    Open-FilePair 2 'bytes'
    if (!$ReadOnly) {
        Save-PairPatch $dataPatch
        Test-PairReplay $dataPatch $binary $rootBytes $binary $blob $true
        Test-CheckoutValue (Get-CheckoutCount 'file-pair-patch-saved') '3' 'exactly three approved saves'
    } else {
        Test-CheckoutValue (Get-CheckoutCount 'file-pair-patch-open') '0' 'read-only never opened export'
        foreach ($path in $forward,$reverse,$dataPatch) {
            Test-CheckoutValue ([IO.File]::Exists($path)) 'False' 'read-only created no patch'
        }
    }
    Test-CheckoutValue (Get-PairProof) $before 'source HEAD, refs, index, config, status and working files preserved'
    Test-CheckoutValue @(Get-ChildItem -LiteralPath $temp -Directory -Filter 'sg-file-patch-*').Count 0 'temporary object stores released'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no repository write operation'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {Stop-CheckoutWindow}
if (!$report.Passed) {throw 'File pair patch window did not close cleanly.'}
Write-Host "PASS $($report.Checks.Count) file pair patch checks."
