#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)
# Only the newly created, remote-free fixture on WindowProbe's private desktop.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='FileRevisions'
$report.ReadOnly=[bool]$ReadOnly
$blocked=@('暂存文件','暂存选区','暂存此块','取消暂存文件','取消暂存选区','取消暂存此块',
    'patch-tools','diff-copy-patch','file-stage','file-discard','recovery','batch-files')
$pair=@('revisions-back','revisions-swap','revision-end-0','revision-end-1')
$pairOnly=@('revisions-swap','revision-end-0','revision-end-1')
$single=@('revisions-back','revision-file','revision-change')
$singleFile=$single+'revision-file-active'
$singleChange=$single+'revision-change-active'
$textPair=$pair+@('diff-map','diff-wrap','diff-cell-20')
$history=@('history-compare-0','history-compare-1','history-patch-0')

function New-FileRevisionsFixture {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','test@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $old='z-旧 [x].st'
    $file='a-focus.st'
    $gone='b-deleted.c'
    $binary='c-data.bin'
    $large='d-long.st'
    $gap=(1..10|ForEach-Object {"keep $_`n"}) -join ''
    $long='z'*(1024*1024+1)
    [IO.File]::WriteAllText((Join-Path $repo $old),"top`nA_ONLY`nend`n")
    [IO.File]::WriteAllText((Join-Path $repo $gone),"one`ntwo`n")
    [IO.File]::WriteAllBytes((Join-Path $repo $binary),[byte[]]@(0,1,2,3,4))
    [IO.File]::WriteAllText((Join-Path $repo $large),"short`n"+$gap+"tail $long`n")
    $null=Invoke-CheckoutGit @('add','-A')
    $null=Invoke-CheckoutGit @('commit','-qm','PAIR initial','--no-gpg-sign')
    $rootCommit=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('mv','--',$old,'middle.st')
    $null=Invoke-CheckoutGit @('commit','-qm','middle name','--no-gpg-sign')
    $null=Invoke-CheckoutGit @('mv','--','middle.st',$file)
    $null=Invoke-CheckoutGit @('commit','-qm','PAIR renamed','--no-gpg-sign')
    foreach ($n in 1..20) {
        # Only the whitespace at line 1 changes in these two edits to that
        # line. The normal and -w histories must attribute it differently.
        $top=if ($n -eq 10) {'top  '} else {'top'}
        [IO.File]::WriteAllText((Join-Path $repo $file),"$top`nupdate $n`nend`n")
        $null=Invoke-CheckoutGit @('commit','-qam',"intermediate $n",'--no-gpg-sign')
    }
    [IO.File]::WriteAllText((Join-Path $repo $file),"top`nFINAL_TOKEN`nsecond`nend`n")
    [IO.File]::WriteAllText((Join-Path $repo $old),"POISON_REUSED_PATH`n")
    [IO.File]::WriteAllBytes((Join-Path $repo $binary),[byte[]]@(0,5,6,7,8))
    [IO.File]::WriteAllText((Join-Path $repo $large),"UPDATED`n"+$gap+"tail  $long`n")
    $null=Invoke-CheckoutGit @('add','-A')
    # A copy still on disk must never become the missing historical side.
    $null=Invoke-CheckoutGit @('rm','-q','--cached','--',$gone)
    $null=Invoke-CheckoutGit @('commit','-qm','PAIR final','--no-gpg-sign')
    [IO.File]::WriteAllText((Join-Path $repo $file),"WORKTREE_ONLY`n")
    [IO.File]::WriteAllText((Join-Path $repo $gone),"NOT_THE_DELETED_VERSION`n")
    $left=Invoke-CheckoutGit @('rev-parse',("${rootCommit}:$old"))
    $right=Invoke-CheckoutGit @('rev-parse',"HEAD:$file")
    $normal=Invoke-CheckoutGit @('blame','--line-porcelain','-L','1,1','HEAD','--',$file)
    $ignored=Invoke-CheckoutGit @('blame','--line-porcelain','-w','-L','1,1','HEAD','--',$file)
    if ($normal.StartsWith($rootCommit) -or !$ignored.StartsWith($rootCommit)) {
        throw 'Whitespace fixture must separate ordinary attribution from the original line.'
    }
    $report.Checks.Add('Line one has distinct ordinary and whitespace-ignored owners')
    $script:revisionSizes=@{
        Initial=Invoke-CheckoutGit @('cat-file','-s',$left)
        Previous=Invoke-CheckoutGit @('cat-file','-s',"HEAD^:$file")
        Final=Invoke-CheckoutGit @('cat-file','-s',$right)
        Hex=Invoke-CheckoutGit @('cat-file','-s',"HEAD:$binary")
        Utf8=Invoke-CheckoutGit @('cat-file','-s',"HEAD:$large")
    }
    $proof=Invoke-CheckoutGit @('diff','--no-ext-diff','--no-textconv',$left,$right,'--')
    if ($proof -notmatch '(?m)^-A_ONLY\n\+FINAL_TOKEN\n\+second$' -or $proof.Contains('POISON')) {
        throw 'Unexpected direct blob diff in the fixture.'
    }
    $names=Invoke-CheckoutGit @('diff','--name-only','-z','HEAD^','HEAD')
    if ($names -cne ((@($file,$gone,$binary,$large,$old) -join [char]0)+[char]0)) {
        throw 'Fixture did not produce five independent changes in the expected order.'
    }
    $report.Checks.Add('Git compared only the two selected blobs across both renames')
    $small=Invoke-CheckoutGit @('diff','--no-color','-U3','--ignore-space-change','--ignore-blank-lines',
        "${rootCommit}:$large","HEAD:$large",'--')
    if ($small.Length -gt 1024 -or !$small.Contains('+UPDATED')) {
        throw 'The whitespace filter must hide only the overlong hunk.'
    }
    $report.Checks.Add('short edit remains visible when the overlong whitespace-only edit is ignored')
}

function Read-RevisionFrame {
    if (!(Test-Path -LiteralPath $layout)) {return @{}}
    $json=[RevGroveProbe]::ReadShared($layout)
    if (!$json) {return @{}}
    $json | ConvertFrom-Json -AsHashtable
}

function Get-RevisionEvents {
    [string]::Join([char]10,[RevGroveProbe]::ReadRecords($events))
}

function Wait-RevisionEvents([string]$Before,[string[]]$Expected) {
    Wait-CheckoutCondition "fresh events after $($report.Clicks.Count) controls for $($Expected -join ', ')" {
        $log=Get-RevisionEvents
        if (!$log.StartsWith($Before,[StringComparison]::Ordinal)){return $false}
        $fresh=$log.Substring($Before.Length)
        if ($fresh -match '\t(file-revisions-error|error |write-)'){throw "Unexpected reader failure in $events"}
        foreach ($event in $Expected) {
            $match=[regex]::Match($fresh,'(?m)\t'+[regex]::Escape($event)+'\r?$')
            if (!$match.Success){return $false}
            $fresh=$fresh.Substring($match.Index+$match.Length)
        }
        return $true
    }
}

function Save-RevisionFrame([string]$Name) {
    if (!$CaptureImages) {return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "captured $Name" {!(Test-Path -LiteralPath $flag)}
    $meta=Get-Content -Raw -LiteralPath "$run\frame.json"|ConvertFrom-Json -AsHashtable
    if ($meta.Contains('capture_error')) {throw $meta.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
    Copy-Item -LiteralPath $layout -Destination "$run\$Name.layout.json"
}

function Assert-BlameSelection([string]$Since,[string]$Current,$Frame) {
    if (!$Current.StartsWith($Since,[StringComparison]::Ordinal)) {throw 'Blame event history changed.'}
    $fresh=$Current.Substring($Since.Length)
    $action=[regex]::Match($fresh,'(?m)\t(inspect-follow-line|blame-nav-(?:start|ready|stopped) (?:action=)?[a-zA-Z]+|blame-nav-cancel)')
    if ($action.Success) {
        $lines=@($Frame.Keys | Where-Object {$_ -cmatch '^blame-(current|source)-[0-9]+$'} | Sort-Object)
        throw "Unexpected $($action.Groups[1].Value) before explicit navigation. Painted lines $($lines -join ', '). Inspect $run."
    }
}

function Get-ReadyRevisionFrame([string[]]$With,[string[]]$Without=@(),[string]$SelectionSince='') {
    $stable=@{Position=''}
    Wait-CheckoutCondition "painted $($With -join ', ') at step $($report.Clicks.Count)" {
        $v=Read-RevisionFrame
        if ($SelectionSince) {Assert-BlameSelection $SelectionSince (Get-RevisionEvents) $v}
        foreach ($key in $Without) {
            if ($v.Contains($key)) {$stable.Position='';return $false}
        }
        $shape=[Collections.Generic.List[string]]::new()
        foreach ($key in $With) {
            $box=$v[$key]
            if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4) {$stable.Position='';return $false}
            $shape.Add(($box -join ','))
        }
        $signature=$shape -join '/'
        if ($signature -cne $stable.Position) {$stable.Position=$signature;return $false}
        $stable.Frame=$v
        return $true
    }
    return $stable.Frame
}

function Invoke-RevisionStep(
    [string]$Control,[string[]]$After=@(),[string[]]$With=@(),[string[]]$Without=@(),[switch]$Secondary,
    [string]$SelectionSince=''
) {
    $v=Get-ReadyRevisionFrame (@($Control)+$With) $Without $SelectionSince
    $box=$v[$Control]
    $before=Get-RevisionEvents
    if ($SelectionSince) {Assert-BlameSelection $SelectionSince $before $v}
    $probe.Click($box[0],$box[1],$Secondary.IsPresent)
    $report.Clicks.Add($Control)
    if($After.Count){Wait-RevisionEvents $before $After}
}

function Get-RevisionProof {
    $files=@(Get-ChildItem -File -LiteralPath $repo | Sort-Object Name | ForEach-Object {
        $_.Name + '=' + (Get-FileHash -LiteralPath $_.FullName).Hash
    })
    @((Invoke-CheckoutGit @('rev-parse','HEAD')),(Invoke-CheckoutGit @('ls-files','--stage','-z')),
        (Invoke-CheckoutGit @('status','--porcelain=v1','-z')),($files -join ',')) -join [char]0
}

function Open-RevisionHistory([int]$Rows) {
    Invoke-RevisionStep '文件历史' "inspect-ready rows=$Rows blame=false" -Without $pair
    $null=Get-ReadyRevisionFrame $history $pair
}

function Select-PairStart([int]$Index) {
    Invoke-RevisionStep "history-compare-$Index" 'file-revisions-pin' -Without ($pair+'history-unpin')
    $null=Get-ReadyRevisionFrame @('history-unpin',"history-compare-$Index") $pair
}

function Open-RevisionPair([int]$Index,[string]$Outcome) {
    Invoke-RevisionStep "history-compare-$Index" 'file-revisions-open',$Outcome -With 'history-unpin' -Without $pair
    $null=Get-ReadyRevisionFrame $pair ($blocked+$history)
}

function Open-SingleRevision([int]$Index,[string]$Outcome) {
    Invoke-RevisionStep "history-read-$Index" 'file-single-open',$Outcome -Without ($single+$pairOnly)
    $null=Get-ReadyRevisionFrame $singleFile ($blocked+$history+$pairOnly+'revision-change-active')
}

function Test-SingleHistory([string[]]$List) {
    $size=$revisionSizes.Initial
    $snapshot="file-single-ready mode=File kind=bytes renamed=false size=$size add=0 remove=0"
    $delta="file-single-ready mode=Change kind=text renamed=false size=$size add=3 remove=0"
    $forbidden=$blocked+$pairOnly+@('byte-side','并排','旧版','byte-full-exit','diff-reset')
    Open-SingleRevision 2 $snapshot
    Invoke-RevisionStep 'byte-search' -With ($singleFile+@('byte-page-1','byte-mode-Utf8')) -Without $forbidden
    Send-CheckoutFieldText 'byte-field' 'byte-submit' 'A_ONLY'
    Invoke-RevisionStep 'byte-submit' -With ($singleFile+'byte-field') -Without $forbidden
    $hit=@('byte-target-1','byte-from-4','byte-length-6','byte-hit','byte-copy')
    Invoke-RevisionStep 'byte-check' 'byte-checked' -With $hit -Without $forbidden
    $null=Get-ReadyRevisionFrame ($singleFile+$hit+'byte-verified') $forbidden
    Save-RevisionFrame 'single-original-path'
    Invoke-RevisionStep 'revision-change' 'file-single-change',$delta -With ($singleFile+'byte-verified') -Without $forbidden
    Invoke-RevisionStep '查找' 'diff-find-open' -With ($singleChange+'diff-map') -Without ($blocked+$pairOnly+@('byte-field','byte-copy','byte-verified'))
    Send-CheckoutFieldText 'diff-find-input' '↓' 'A_ONLY'
    Invoke-RevisionStep 'revision-file' 'file-single-file',$snapshot -With ($singleChange+'diff-find-input') -Without $blocked
    $v=Get-ReadyRevisionFrame ($singleFile+@('byte-page-1','byte-mode-Utf8')) ($forbidden+@('byte-field','byte-hit','diff-map','diff-find-input','text-input-ready'))
    # Send both mode choices before waiting for any result. The last file
    # request must win even when it selects exactly the original object.
    $before=Get-RevisionEvents
    foreach ($name in 'revision-change','revision-file') {
        $point=$v[$name]
        $probe.Click($point[0],$point[1],$false)
        $report.Clicks.Add("rapid $name")
    }
    Wait-RevisionEvents $before @('file-single-change','file-single-file',$snapshot)
    $null=Get-ReadyRevisionFrame ($singleFile+'byte-mode-Utf8') ($forbidden+@('revision-change-active','diff-map'))
    $before=Get-RevisionEvents
    $probe.Key(27)
    Wait-RevisionEvents $before @('file-revisions-back')
    $null=Get-ReadyRevisionFrame ($List+'history-unpin') ($single+@('history-compare-3','byte-mode'))

    Open-SingleRevision 1 "file-single-ready mode=File kind=bytes renamed=true size=$size add=0 remove=0"
    Invoke-RevisionStep 'revision-change' 'file-single-change',"file-single-ready mode=Change kind=identical renamed=true size=$size add=0 remove=0" -With ($singleFile+'byte-mode-Utf8')
    Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With ($singleChange+'revisions-rename') -Without ($blocked+$pairOnly+@('byte-mode','diff-wrap'))
    $null=Get-ReadyRevisionFrame ($List+'history-unpin') ($single+'history-compare-3')
    $report.Checks.Add('Single file reads the original path and root diff, accepts only the last mode and preserves A plus filter')
}

function Test-SingleDeletion {
    Open-SingleRevision 0 'file-single-ready mode=File kind=deleted renamed=false size=0 add=0 remove=0'
    Invoke-RevisionStep 'revision-change' 'file-single-change','file-single-ready mode=Change kind=text renamed=false size=0 add=0 remove=2' -With 'revision-deleted' -Without ($blocked+$pairOnly+@('byte-page-1','diff-wrap'))
    $v=Get-ReadyRevisionFrame ($singleChange+@('diff-map','diff-cell-19','diff-cell-22','file-0')) ($blocked+$pairOnly+'revision-deleted')
    $before=Get-RevisionEvents
    foreach ($name in 'revision-file','file-0') {
        $point=$v[$name]
        $probe.Click($point[0],$point[1],$false)
        $report.Clicks.Add("rapid $name")
    }
    Wait-RevisionEvents $before @('file-single-file','change-selection count=1','diff-ready')
    Invoke-RevisionStep 'file-1' 'change-selection count=1','diff-ready' -With '文件历史','diff-map' -Without ($single+@('revision-deleted','byte-mode'))
    Open-RevisionHistory 2
    $report.Checks.Add('Deleted snapshot never borrowed disk bytes and a new file replaced the pending snapshot')
}

function Test-SinglePage([string]$Format) {
    $size=$revisionSizes[$Format]
    Open-SingleRevision 0 "file-single-ready mode=File kind=bytes renamed=false size=$size add=0 remove=0"
    $page='byte-page-1'
    if ($Format -eq 'Utf8') {
        Invoke-RevisionStep 'byte-next' -With ($singleFile+@('byte-mode-Utf8',$page)) -Without ($blocked+'并排')
        $page='byte-page-2'
    }
    Invoke-RevisionStep 'revision-change' 'file-single-change',"file-single-ready mode=Change kind=bytes renamed=false size=$size add=0 remove=0" -With ($singleFile+@("byte-mode-$Format",$page)) -Without ($blocked+$pairOnly+'并排')
    Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With ($singleChange+@("byte-mode-$Format",'byte-page-1','并排')) -Without ($blocked+$pairOnly+'byte-page-2')
    $null=Get-ReadyRevisionFrame $history ($single+@('追溯','byte-mode'))
    $report.Checks.Add("Single $Format file and its two-sided change use separate read-only pages")
}

function Test-SingleLocalRead {
    $size=$revisionSizes.Final
    $forbidden=$blocked+$pairOnly+@('file-history','file-blame','file-patch')
    Open-SingleRevision 0 "file-single-ready mode=File kind=bytes renamed=false size=$size add=0 remove=0"
    Invoke-RevisionStep 'byte-search' -With ($singleFile+'byte-mode-Utf8') -Without $forbidden
    Send-CheckoutFieldText 'byte-field' 'byte-submit' 'FINAL_TOKEN'
    Invoke-RevisionStep 'byte-submit' -With ($singleFile+'byte-field') -Without $forbidden
    $hit=@('byte-hit','byte-target-1','byte-from-4','byte-length-11')
    Invoke-RevisionStep 'revision-change' 'file-single-change',"file-single-ready mode=Change kind=text renamed=false size=$size add=2 remove=1" -With ($singleFile+$hit) -Without $forbidden
    Invoke-RevisionStep 'diff-cell-20' -With ($singleChange+'diff-map') -Without ($forbidden+@('byte-field','byte-copy'))
    Invoke-RevisionStep 'diff-selection-menu' 'diff-menu' -With $singleChange -Without $forbidden
    $null=Get-ReadyRevisionFrame ($singleChange+'diff-copy-text') $forbidden
    Save-RevisionFrame 'single-local-readonly'
    $probe.Key(27)
    Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With $singleChange -Without ($forbidden+'diff-copy-text')
    $null=Get-ReadyRevisionFrame ($history+'history-unpin') ($single+@('diff-selection-menu','暂存选区','暂存此块'))
    $report.Checks.Add('Single revision from a local file shows committed bytes and no selection write actions')
}

function Test-RevisionExit {
    # The selected file is the second one and the pair is reversed. F5 must
    # restore the commit deletion, not keep the addition or read file zero.
    $source=@('文件历史','diff-map','diff-cell-19','diff-cell-22')
    $hidden=$pair+@('history-compare-0','diff-cell-20','diff-cell-23','show-commit-files','commit-info')
    $before=Get-RevisionEvents
    $probe.Key(116)
    Wait-RevisionEvents $before @('history-complete','diff-ready')
    $null=Get-ReadyRevisionFrame $source $hidden
    $report.Checks.Add('F5 returned to the original deletion on the second file')

    Open-RevisionHistory 2
    Select-PairStart 0
    Open-RevisionPair 1 'file-revisions-ready kind=text renamed=false missing-a=true missing-b=false add=2 remove=0'
    Invoke-RevisionStep 'commit-0' -Secondary -With ($pair+'diff-map') -Without $blocked
    Invoke-RevisionStep 'commit-info' 'commit-info-ready' -With $pair
    $null=Get-ReadyRevisionFrame @('show-commit-files','commit-tree') ($pair+@('commit-info','diff-map','diff-wrap'))
    Save-RevisionFrame 'same-commit-details'
    $before=Get-RevisionEvents
    $probe.Key(27)
    Wait-RevisionEvents $before @('diff-ready')
    $null=Get-ReadyRevisionFrame $source $hidden
    $report.Checks.Add('same-commit details took keyboard focus and Escape restored the original file')
    Open-RevisionHistory 2
}

function Test-RevisionEditorFallback([string]$Button, [string]$InputName, [string]$Opened) {
    # Enable suppression from a regular text file so d-long.st opens as a
    # small text diff. Revealing the long hunk must replace the text reader.
    Invoke-RevisionStep 'file-0' 'change-selection count=1','diff-ready' -With $history -Without $pair
    Invoke-RevisionStep 'whitespace' 'diff-ready' -With 'diff-map' -Without 'diff-reset'
    Invoke-RevisionStep 'file-3' 'change-selection count=1','diff-ready' -With 'diff-map','diff-reset'
    Open-RevisionHistory 2
    Select-PairStart 1
    Open-RevisionPair 0 'file-revisions-ready kind=text renamed=false missing-a=false missing-b=false add=1 remove=1'
    Invoke-RevisionStep $Button $Opened -With ($pair+'diff-map') -Without $blocked
    $null=Get-ReadyRevisionFrame @($InputName,'text-input-ready','whitespace') $blocked
    if ($Button -eq '查找') {
        $before=Get-RevisionEvents
        Send-CheckoutFieldText $InputName '↓' 'UPDATED'
        Wait-CheckoutCondition 'long-file text match before switching to bytes' {
            $now=Get-RevisionEvents
            $now.Length -gt $before.Length -and $now.Substring($before.Length) -match '\tdiff-layout rows=\d+ hits=1 '
        }
    } else {
        Send-CheckoutFieldText $InputName 'jump-go' '+1'
    }
    Invoke-RevisionStep 'whitespace' $bytes -With @($InputName,'text-input-ready') -Without $blocked
    $null=Get-ReadyRevisionFrame ($pair+@('byte-mode-Utf8','byte-page-1')) ($blocked+@('diff-find-input','diff-jump-input','text-input-ready'))
    $before=Get-RevisionEvents
    $probe.Key(27)
    Wait-RevisionEvents $before @('file-revisions-back')
    $null=Get-ReadyRevisionFrame ($history+'history-unpin') ($pair+@('diff-find-input','diff-jump-input','byte-mode'))
    $report.Checks.Add("Escape after paging retired $InputName and returned to the history")
}

function Test-RevisionPageRefresh([string]$Format) {
    $search=$Format -eq 'Hex'
    $button=if ($search) {'byte-search'} else {'byte-jump'}
    $value=if ($search) {'05 06'} else {'#2'}
    Invoke-RevisionStep $button -With ($pair+@('byte-page-1',"byte-mode-$Format")) -Without $blocked
    Send-CheckoutFieldText 'byte-field' 'byte-submit' $value
    $required=$pair+@('byte-field','byte-submit','text-input-ready')
    if ($search) {$required+='byte-scope'}
    $null=Get-ReadyRevisionFrame $required ($blocked+@('byte-mode','byte-page-1'))
    $before=Get-RevisionEvents
    $probe.Key(116)
    Wait-RevisionEvents $before @('history-complete','diff-ready')
    # The original binary and long-line files have different pager formats.
    # A fallback to the first change would be a text diff.
    $gone=$pair+$history+@('history-unpin','byte-field','byte-submit','text-input-ready','diff-wrap')
    $null=Get-ReadyRevisionFrame @('文件历史','byte-page-1',"byte-mode-$Format",'byte-search') $gone
    $report.Checks.Add("F5 in focused $button restored the original $Format file")
    Open-RevisionHistory 2
}

function Test-RevisionBlame([int]$Index,[int]$Lines,[switch]$Worktree) {
    # Right-clicking the same file must leave its pair visible until the
    # user chooses an action, including when focus was restored by a reload.
    $file="file-$Index"
    Invoke-RevisionStep $file -Secondary -With ($pair+'diff-map') -Without $blocked
    $forbidden=$blocked+@('file-patch','file-external-diff','diff-copy-text')
    if ($ReadOnly) {$forbidden+=@('file-editor','file-custom')}
    Invoke-RevisionStep 'file-blame' "inspect-ready rows=$Lines blame=true" -With ($pair+'file-history') -Without $forbidden
    $visible=@('追溯','inspect-encoding','entry-0',$file)
    $hidden=$pair+$history+@('history-unpin','file-blame','diff-map','diff-selection-menu',"entry-$Lines")
    if ($Worktree) {
        # The worktree has one uncommitted line. Both historical endpoints
        # have several lines with known owners.
        $hidden+='inspect-origin'
        $hidden+='blame-at-line'
    } else {
        $visible+=@('entry-1','inspect-origin')
    }
    $null=Get-ReadyRevisionFrame $visible $hidden
    Save-RevisionFrame "original-blame-$Index"
    if ($Worktree) {
        Invoke-RevisionStep 'blame-previous' 'blame-nav-ready action=Previous rows=4 line=1 ignore=false back=1 forward=0' -With $visible -Without $hidden
        Invoke-RevisionStep 'blame-back' 'blame-nav-ready action=Back rows=1 line=1 ignore=false back=0 forward=1' -With 'inspect-origin','entry-3','blame-current-1'
        $null=Get-ReadyRevisionFrame ($visible+'blame-forward') ($hidden+@('blame-back','blame-source-1'))
    } else {
        # The deleted file is still on disk with unrelated bytes. Follow its
        # committed origin and return to the actual deletion baseline.
        Invoke-RevisionStep 'blame-at-line' 'blame-nav-ready action=Origin rows=2 line=1 ignore=false back=1 forward=0' -With $visible -Without $hidden
        Invoke-RevisionStep 'blame-back' 'blame-nav-ready action=Back rows=2 line=1 ignore=false back=0 forward=1' -With 'inspect-origin','entry-1' -Without 'blame-at-line'
        $null=Get-ReadyRevisionFrame ($visible+@('blame-at-line','blame-forward')) $hidden
    }
    Invoke-RevisionStep '追溯' 'diff-ready' -With $visible -Without $hidden
    $null=Get-ReadyRevisionFrame @('文件历史','diff-wrap',$file) ($pair+$history+@('inspect-encoding','diff-selection-menu','暂存选区','暂存此块'))
    $report.Checks.Add("Blame from $file used the original $Lines lines and restored a fresh preview")
}

function Test-BlameTrail {
    $absent=$pair+$single+@('history-compare-0','diff-map','diff-selection-menu','暂存选区','暂存此块','blame-cancel')
    if ($ReadOnly) {$absent+=@('暂存文件','batch-files','recovery')}
    $first=@('blame-current-1','blame-source-1','entry-3','inspect-origin','blame-at-line')
    Invoke-RevisionStep '追溯' 'inspect-ready rows=4 blame=true' -With 'file-0','diff-map'
    $v=Get-ReadyRevisionFrame ($first+@('blame-exact','blame-previous')) ($absent+@('blame-back','blame-forward'))
    # Cancel immediately after dispatch. The originating rows and history
    # must survive a worker that has already started opening the checkout.
    $before=Get-RevisionEvents
    $point=$v['blame-previous']
    $probe.Click($point[0],$point[1],$false)
    $probe.Key(27)
    $report.Clicks.Add('blame-previous then Esc')
    Wait-RevisionEvents $before @('blame-nav-start Previous','blame-nav-cancel')
    Invoke-RevisionStep 'blame-whitespace' 'blame-nav-ready action=Whitespace rows=4 line=1 ignore=true back=0 forward=0' -With ($first+'blame-message') -Without ($absent+@('blame-back','blame-forward'))
    Invoke-RevisionStep 'blame-at-line' 'blame-nav-ready action=Origin rows=3 line=1 ignore=true back=1 forward=0' -With ($first+'blame-ignored') -Without ($absent+'blame-message')
    $rootView=@('blame-ignored','blame-current-1','blame-back','entry-2','inspect-origin')
    Invoke-RevisionStep 'blame-previous' 'blame-nav-stopped Previous' -With $rootView -Without ($absent+@('entry-3','blame-at-line','blame-forward'))
    Invoke-RevisionStep 'blame-back' 'blame-nav-ready action=Back rows=4 line=1 ignore=true back=0 forward=1' -With ($rootView+'blame-message') -Without $absent
    Invoke-RevisionStep 'blame-whitespace' 'blame-nav-ready action=Whitespace rows=4 line=1 ignore=false back=0 forward=1' -With ($first+@('blame-forward','blame-ignored')) -Without ($absent+'blame-message')

    # A real source change moved the final line from 3 to 4. Filtering maps
    # it to visual row zero, which must not change either source coordinate.
    $selectedAt=Get-RevisionEvents
    Invoke-RevisionStep 'entry-3' 'inspect-line' -With ($first+'blame-exact') -Without $absent
    Invoke-RevisionStep 'inspect-find' -With 'blame-current-4','blame-source-3' -Without $absent -SelectionSince $selectedAt
    $before=Get-RevisionEvents
    Send-CheckoutFieldText 'inspect-query' 'inspect-clear' 'end'
    Wait-RevisionEvents $before @('inspect-filter matches=1')
    $filtered=@('inspect-query','inspect-clear','blame-current-4','blame-source-3','entry-0','blame-forward')
    $rootView=@('blame-current-3','blame-source-3','blame-back','entry-2','inspect-origin')
    $rootAbsent=$absent+@('entry-3','blame-forward','inspect-query','blame-at-line')
    $restore=@('blame-nav-ready action=Back rows=4 line=4 ignore=false back=0 forward=1','inspect-filter matches=1')
    Invoke-RevisionStep 'blame-at-line' 'blame-nav-ready action=Origin rows=3 line=3 ignore=false back=1 forward=0' -With $filtered -Without ($absent+'entry-1') -SelectionSince $selectedAt
    $null=Get-ReadyRevisionFrame $rootView $rootAbsent
    Save-RevisionFrame 'blame-before-rename'
    Invoke-RevisionStep 'blame-back' $restore -With $rootView -Without $rootAbsent
    Invoke-RevisionStep 'blame-forward' 'blame-nav-ready action=Forward rows=3 line=3 ignore=false back=1 forward=0' -With $filtered -Without ($absent+'entry-1')
    Invoke-RevisionStep 'blame-back' $restore -With $rootView -Without $rootAbsent
    Invoke-RevisionStep 'blame-previous' 'blame-nav-ready action=Previous rows=3 line=3 ignore=false back=1 forward=0' -With $filtered -Without ($absent+'entry-1')
    Invoke-RevisionStep 'blame-back' $restore -With ($rootView+'blame-at-line') -Without ($absent+@('entry-3','blame-forward','inspect-query'))
    Invoke-RevisionStep 'inspect-clear' 'inspect-cleared' -With $filtered -Without ($absent+'entry-1')
    Invoke-RevisionStep '追溯' -With ($first+'blame-forward') -Without ($absent+'inspect-query')
    $null=Get-ReadyRevisionFrame @('文件历史','file-0','diff-map') @('inspect-encoding','blame-back','blame-previous')
    $report.Checks.Add('Blame cancellation, whitespace, original line, rename, boundary and filtered trail retained the original commit')
}

try {
    New-FileRevisionsFixture
    $original=Get-RevisionProof
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']=Join-Path $run 'data'
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    if ($CaptureImages) {$start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    if ($ReadOnly) { $probe.Start($start,$repo,$true) } else { $probe.Start($start,$repo) }
    Wait-CheckoutCondition 'private history and file ready' {
        (Get-CheckoutCount 'history-complete') -gt 0 -and (Get-CheckoutCount 'diff-ready') -gt 0
    }
    Test-BlameTrail
    # The previous revision has three lines and is shown through the pager.
    # The menu on the left must still attribute the selected four-line file.
    Open-RevisionHistory 24
    Open-SingleRevision 1 "file-single-ready mode=File kind=bytes renamed=false size=$($revisionSizes.Previous) add=0 remove=0"
    Invoke-RevisionStep 'file-0' -Secondary -With ($singleFile+'byte-mode-Utf8') -Without $blocked
    Invoke-RevisionStep 'file-blame' 'inspect-ready rows=4 blame=true' -With ($singleFile+'file-history') -Without ($blocked+'file-patch')
    Invoke-RevisionStep '追溯' 'diff-ready' -With 'entry-3','inspect-encoding' -Without ($single+@('entry-4','byte-mode-Utf8'))
    $null=Get-ReadyRevisionFrame @('文件历史','追溯','file-0','diff-map') ($single+'inspect-encoding')
    $report.Checks.Add('Single-file pager preserved original four-line attribution and restored the source Diff')
    Open-RevisionHistory 24
    Invoke-RevisionStep 'inspect-find'
    Send-CheckoutFieldText 'inspect-query' 'inspect-clear' 'PAIR'
    Wait-CheckoutCondition 'filter reduced history to the requested three versions' {
        (Get-CheckoutCount 'inspect-filter matches=3') -gt 0
    }
    $filtered=@('inspect-query','inspect-clear','history-compare-2','history-compare-1','history-compare-0')
    $null=Get-ReadyRevisionFrame $filtered @('history-compare-3')
    Select-PairStart 2
    Save-RevisionFrame 'history-filter'
    Test-SingleHistory $filtered
    $same='file-revisions-ready kind=identical renamed=true missing-a=false missing-b=false add=0 remove=0'
    $forward='file-revisions-ready kind=text renamed=true missing-a=false missing-b=false add=2 remove=1'
    $reverse='file-revisions-ready kind=text renamed=true missing-a=false missing-b=false add=1 remove=2'
    $bytes='file-revisions-ready kind=bytes renamed=false missing-a=false missing-b=false add=0 remove=0'
    Open-RevisionPair 1 $same
    Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With 'revisions-rename' -Without $blocked
    $null=Get-ReadyRevisionFrame ($filtered+'history-unpin') ($pair+'history-compare-3')
    Open-RevisionPair 0 $forward
    Invoke-RevisionStep '查找' 'diff-find-open' -With $textPair -Without $blocked
    Send-CheckoutFieldText 'diff-find-input' '↓' 'FINAL_TOKEN'
    Wait-CheckoutCondition 'actual revision text is searchable' {
        (Get-RevisionEvents) -match '\tdiff-layout rows=\d+ hits=1 '
    }
    Save-RevisionFrame 'renamed-version-search'
    Invoke-RevisionStep 'leave-diff-input' 'diff-panel-closed' -With 'diff-find-input'
    Invoke-RevisionStep 'revisions-swap' 'file-revisions-swap',$reverse -With $textPair -Without ($blocked+'diff-find-input')
    # Two requests from the same frame must preserve the second direction.
    $v=Get-ReadyRevisionFrame $textPair $blocked
    $swap=$v['revisions-swap']
    $back=$v['revisions-back']
    $left=$v['revision-end-0']
    if ($swap[0] -le $back[0] -or $swap[0] -ge $left[0]) {
        throw 'Swap should precede both flexible endpoint labels'
    }
    $before=Get-RevisionEvents
    foreach ($i in 1,2) {
        $probe.Click($swap[0],$swap[1],$false)
        $report.Clicks.Add('rapid swap')
    }
    Wait-RevisionEvents $before @('file-revisions-swap','file-revisions-swap',$reverse)
    $afterSwap=(Get-ReadyRevisionFrame $textPair $blocked)['revisions-swap']
    if (($swap -join ',') -cne ($afterSwap -join ',')) {throw 'Swap moved during rapid navigation'}
    $report.Checks.Add('both swaps accepted at the same point before the endpoint labels')
    Invoke-RevisionStep 'diff-settings' -With $textPair -Without $blocked
    Invoke-RevisionStep 'diff-original' $reverse -With 'diff-context-current-3' -Without $blocked
    Invoke-RevisionStep 'diff-reset' $reverse -With 'diff-context-current-4' -Without $blocked
    Invoke-RevisionStep 'diff-settings' -With 'diff-context-current-3' -Without ($blocked+'diff-reset')
    $null=Get-ReadyRevisionFrame $textPair ($blocked+'diff-cr')
    $before=Get-RevisionEvents
    $probe.Key(27)
    Wait-RevisionEvents $before @('file-revisions-back')
    Invoke-RevisionStep 'inspect-clear' 'inspect-cleared' -With $filtered -Without ($pair+'history-compare-3')

    # Scroll to the bottom of the unfiltered history. Returning from a pair
    # must retain its exact list position, not merely load the same records.
    $v=Get-ReadyRevisionFrame @('history-unpin','history-compare-3','entry-3') @('inspect-query')
    $row=$v['entry-3']
    $null=$probe.WheelAt($row[0],$row[1],-40)
    $bottom=@('history-unpin','history-compare-22','history-compare-23')
    $v=Get-ReadyRevisionFrame $bottom @('history-compare-0')
    $y=$v['history-compare-22'][1]
    Open-RevisionPair 22 $same
    Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With 'revisions-rename'
    $v=Get-ReadyRevisionFrame $bottom ($pair+'history-compare-0')
    if ([math]::Abs($v['history-compare-22'][1]-$y) -gt 1) {throw 'File history scroll position was lost'}
    $report.Checks.Add('bottom of the history retained after reading another revision')

    # Start a comparison and immediately switch files. Do not wait for its
    # result or dispatch another click to recover from an obsolete response.
    $v=Get-ReadyRevisionFrame ($bottom+'file-1') $pair
    $before=Get-RevisionEvents
    foreach ($name in 'history-compare-22','file-1') {
        $b=$v[$name]
        $probe.Click($b[0],$b[1],$false)
        $report.Clicks.Add("rapid $name")
    }
    Wait-RevisionEvents $before @('file-revisions-open','change-selection count=1','diff-ready')
    Open-RevisionHistory 2
    Test-SingleDeletion
    Select-PairStart 1
    Open-RevisionPair 0 'file-revisions-ready kind=text renamed=false missing-a=false missing-b=true add=0 remove=2'
    $null=Get-ReadyRevisionFrame ($pair+'diff-map') $blocked
    Save-RevisionFrame 'deleted-on-right'
    Invoke-RevisionStep 'revisions-swap' 'file-revisions-swap','file-revisions-ready kind=text renamed=false missing-a=true missing-b=false add=2 remove=0' -With 'diff-map' -Without $blocked
    $null=Get-ReadyRevisionFrame ($pair+@('diff-map','diff-cell-20','diff-cell-23')) $blocked
    Test-RevisionExit
    Select-PairStart 0
    Open-RevisionPair 1 'file-revisions-ready kind=text renamed=false missing-a=true missing-b=false add=2 remove=0'
    Test-RevisionBlame 1 2
    Open-RevisionHistory 2

    foreach ($case in @(@(2,'Hex'),@(3,'Utf8'))) {
        $index=$case[0]
        $format=$case[1]
        Invoke-RevisionStep "file-$index" 'change-selection count=1','diff-ready' -With $history -Without $pair
        Open-RevisionHistory 2
        Select-PairStart 1
        $before=Get-RevisionEvents
        Open-RevisionPair 0 $bytes
        Wait-CheckoutCondition "page one loaded with read-only $format" {
            $log=Get-RevisionEvents
            $log.Length -gt $before.Length -and
                $log.Substring($before.Length) -match "\tbyte-page page=1 format=$format offset=0 readonly=true "
        }
        $null=Get-ReadyRevisionFrame ($pair+@('byte-page-1',"byte-mode-$format")) ($blocked+'diff-wrap')
        Save-RevisionFrame "paged-$format"
        Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With 'byte-page-1',"byte-mode-$format" -Without ($blocked+'diff-wrap')
        Invoke-RevisionStep "file-$index" -Secondary -With ($history+'history-unpin') -Without ($pair+'追溯')
        $null=Get-ReadyRevisionFrame @('file-history','history-unpin') ($pair+@('追溯','file-blame'))
        $probe.Key(27)
        $null=Get-ReadyRevisionFrame ($history+'history-unpin') ($pair+@('追溯','file-history','file-blame'))
        $report.Checks.Add("The original $format page still excludes blame after returning from the pair")
        Open-RevisionPair 0 $bytes
        Test-RevisionPageRefresh $format
        Test-SinglePage $format
    }

    Test-RevisionEditorFallback '查找' 'diff-find-input' 'diff-find-open'
    Test-RevisionEditorFallback '跳行' 'diff-jump-input' 'diff-jump-open'

    # Open the same committed pair from a writable local change. A selected
    # row can be copied but cannot become a staged line, hunk or export.
    Invoke-RevisionStep 'local' 'local-open','diff-ready' -With $history -Without $pair
    Open-RevisionHistory 24
    Select-PairStart 3
    Test-SingleLocalRead
    Open-RevisionPair 0 'file-revisions-ready kind=text renamed=false missing-a=false missing-b=false add=2 remove=1'
    Invoke-RevisionStep 'diff-cell-20' -With $textPair -Without $blocked
    Invoke-RevisionStep 'diff-selection-menu' 'diff-menu' -With $textPair -Without $blocked
    $null=Get-ReadyRevisionFrame @('diff-copy-text','revisions-back') ($blocked+@('file-history','file-blame'))
    Save-RevisionFrame 'worktree-history-copy'
    $probe.Key(27)
    Invoke-RevisionStep 'revisions-back' 'file-revisions-back' -With $textPair -Without ($blocked+'diff-copy-text')
    Invoke-RevisionStep '文件历史' 'diff-ready' -With $history -Without $pair
    $null=Get-ReadyRevisionFrame @('diff-wrap','文件历史') ($pair+@('history-compare-0','diff-selection-menu','暂存选区','暂存此块'))
    Invoke-RevisionStep 'file-0' 'change-selection count=1','diff-ready'
    Open-RevisionHistory 24
    Select-PairStart 3
    Open-RevisionPair 0 'file-revisions-ready kind=text renamed=false missing-a=false missing-b=false add=2 remove=1'
    Test-RevisionBlame 0 1 -Worktree
    if ((Get-RevisionProof) -cne $original -or (Get-RevisionEvents) -match '\t(write-|file-revisions-error|error )') {
        throw 'The comparison modified Git state or produced unexpected errors.'
    }
    if ($ReadOnly -and ((Test-Path "$run\data\session.json") -or (Test-Path "$run\data\recovery"))) {
        throw 'Read-only file comparison wrote session data.'
    }
    $report.Checks.Add('HEAD, index, status and all fixture file hashes are unchanged')
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'File revisions window did not close cleanly'}
Write-Host "PASS FileRevisions $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
