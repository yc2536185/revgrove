#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
# The path editor and the Explorer drop targets call the same registration
# model. This test drives the editor without injecting any global drag or
# clipboard input. Native Explorer delivery still needs a physical desktop.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='CatalogRegister'
$profile=Join-Path $run 'data\session.json'
$review=Join-Path $sample '评审 B [2] & 中文'
$spare=Join-Path $sample '另一份未打开的仓库'
$group='设备 / 评审'

function Get-RegisterWorkspace {
    ([RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable).library.spaces[0]
}
function Wait-RegisterFrame([string[]]$Show,[string[]]$Hide=@()) {
    $pending=@{Last=''}
    Wait-CheckoutCondition "register view $($Show -join ',') step $($report.Clicks.Count)" {
        $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        foreach ($name in $Hide) {
            if ($frame.Contains($name)) {$pending.Last='';return $false}
        }
        $rectangles=[Collections.Generic.List[string]]::new()
        foreach($name in $Show) {
            $b=$frame[$name]
            if (!$b -or $b.Count -ne 4 -or $b[2] -lt 4 -or $b[3] -lt 4) {$pending.Last='';return $false}
            $rectangles.Add(($b -join ','))
        }
        $key=$rectangles -join '/'
        if ($pending.Last -cne $key) {$pending.Last=$key;return $false}
        return $true
    }
}
function Open-RegisterReview {
    Wait-RegisterFrame 'scan','catalog-search','tab-0' 'tab-1','library-cancel'
    Invoke-CheckoutClick 'scan'
    Wait-RegisterFrame 'register-by-path','library-save','library-cancel'
    Invoke-CheckoutClick 'register-by-path'
    Wait-RegisterFrame 'register-paths','register-preview' 'register-by-path','register-confirm'
    # The linked checkout can only be found from the file. Duplicating
    # its file path must not add another row or silently drop a later line.
    $file=Join-Path $review 'seed.txt'
    $inputLines=@($repo,$file,$file,(Join-Path $sample 'absent'),$spare)
    for ($i=0;$i -lt $inputLines.Count;$i++) {
        if ($i) {$probe.Key(13)}
        Wait-RegisterFrame 'register-paths','register-preview',"register-lines-$($i+1)"
        Send-CheckoutFieldText 'register-paths' 'register-preview' ('"'+$inputLines[$i]+'"')
    }
    Invoke-CheckoutStep 'register-preview' 'register-preview-ready'
    Wait-RegisterFrame 'check-path-0','check-path-1','register-confirm','scan-all' 'check-path-2','register-paths','register-preview'
    Test-CheckoutValue (Get-RegisterWorkspace).repos.Count 1 'preview has not changed catalog'
}
function Get-RegisterProof {
    $index=Invoke-CheckoutGit @('-C',$review,'rev-parse','--path-format=absolute','--git-path','index')
    [ordered]@{
        Refs=Invoke-CheckoutGit @('show-ref')
        Trees=Invoke-CheckoutGit @('worktree','list','--porcelain')
        Spare=Invoke-CheckoutGit @('-C',$spare,'show-ref')
        MainIndex=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        ReviewIndex=(Get-FileHash -LiteralPath $index).Hash
        SpareIndex=(Get-FileHash -LiteralPath "$spare\.git\index").Hash
        Files=@(foreach ($p in $repo,$review,$spare) {
            (Get-FileHash -LiteralPath (Join-Path $p 'seed.txt')).Hash
        })
    }|ConvertTo-Json -Compress
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    [IO.File]::WriteAllText("$repo\seed.txt",'fixture')
    $null=Invoke-CheckoutGit @('add','--','seed.txt')
    $null=Invoke-CheckoutGit @('-c','user.name=Register','-c','user.email=test@example.invalid','commit','-qm','base','--no-gpg-sign')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','review','--',$review,'HEAD')
    $null=Invoke-CheckoutGit @('-C',$sample,'clone','-q','--no-local','--no-recurse-submodules','--',$repo,$spare)
    $before=Get-RegisterProof
    $item=@{path=$repo;alias='已登记';verified_root=$true;group='原组';pinned=$true;bookmark=4}
    $space=@{name='本机';groups=@('设备',$group,'原组');repos=@($item);tabs=@($repo);selected=0}
    @{schema=2;library=@{current=0;spaces=@($space)}}|ConvertTo-Json -Depth 8|Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $probe.Start($start,'')
    Wait-CheckoutCondition 'original tab and initial history loaded' {
        (Get-CheckoutCount 'history-complete') -ge 1 -and (Get-CheckoutRegion 'overview') -and (Get-CheckoutRegion 'commit-0')
    }
    $probe.Resize([int](1390*$probe.PixelScale()),[int](910*$probe.PixelScale()))
    Invoke-CheckoutClick 'overview'
    Wait-RegisterFrame 'group-link-1','library-0','catalog-search' 'commit-0'
    $groupId=[array]::IndexOf((Get-RegisterWorkspace).groups,$group)
    if ($groupId -lt 0) {throw 'Missing target group'}
    Invoke-CheckoutClick "group-link-$groupId"
    Wait-RegisterFrame 'group-child','scan' 'library-0','tab-1'
    Open-RegisterReview
    Invoke-CheckoutClick 'library-cancel'
    Wait-RegisterFrame 'group-child','scan','tab-0' 'tab-1','register-confirm','library-cancel','library-0'
    Test-CheckoutValue (Get-RegisterWorkspace).repos.Count 1 'cancellation has not changed the workspace'
    Open-RegisterReview
    Invoke-CheckoutClick 'scan-all'
    Wait-RegisterFrame 'check-path-0','check-path-1' 'register-confirm'
    Invoke-CheckoutClick 'check-path-0'
    Wait-RegisterFrame 'register-confirm','check-path-0'
    $unchanged=(Get-FileHash -LiteralPath $profile).Hash
    $lock=[IO.File]::Open([IO.Path]::ChangeExtension($profile,'lock'),
        [IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        Invoke-CheckoutStep 'register-confirm' 'register-save-failed'
        Wait-RegisterFrame 'register-confirm','register-retry','check-path-0','check-path-1' 'register-paths','library-1'
        Test-CheckoutValue (Get-CheckoutCount 'register-complete') 0 'no success while profile locked'
        Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $unchanged 'locked workspace remains byte identical'
        Test-CheckoutValue (Get-RegisterWorkspace).repos.Count 1 'only original repo on disk'
    } finally { $lock.Dispose() }
    $probe.Key(13)
    Wait-CheckoutCondition 'visible registration retry accepted by Enter' { (Get-CheckoutCount 'register-complete') -eq 1 }
    Test-CheckoutValue (Get-CheckoutCount 'register-save-failed') 1 'exactly one failed write, no implicit retry'
    Wait-RegisterFrame 'library-1','catalog-search','tab-0' 'tab-1','library-0','library-2','library-cancel','register-confirm'
    Test-CheckoutValue (Get-CheckoutCount 'register-complete') 1 'one explicit catalog update'
    Test-CheckoutValue (Get-CheckoutCount 'register-preview-ready') 2 'separate cancelled and confirmed previews'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no application Git write'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no failed Git write'
    Test-CheckoutValue (Get-RegisterProof) $before 'all three indexes, files, references and worktree registrations unchanged'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally { Stop-CheckoutWindow }
if (!$report.Passed) {throw 'Catalog registration fixture exited unexpectedly'}
try {
    $saved=Get-RegisterWorkspace
    Test-CheckoutValue $saved.tabs.Count 1 'only one open tab'
    Test-CheckoutValue ([IO.Path]::GetFullPath($saved.tabs[0])) $repo 'original tab stays current'
    Test-CheckoutValue $saved.repos.Count 2 'no unrelated or duplicate rows'
    $main=$saved.repos[0]
    $moved=$saved.repos[1]
    Test-CheckoutValue $main.alias '已登记' 'preserved alias'
    Test-CheckoutValue $main.group '原组' 'preserved original group'
    Test-CheckoutValue $main.pinned $true 'preserved star'
    Test-CheckoutValue $main.bookmark 4 'preserved star color'
    Test-CheckoutValue ([IO.Path]::GetFullPath($moved.path)) $review 'file resolved to the actual linked root'
    Test-CheckoutValue $moved.group $group 'target subgroup preserved'
    Test-CheckoutValue $moved.verified_root $true 'new checkout requires exact root'
    Test-CheckoutValue (Get-RegisterProof) $before 'exit changed no Git state'
} catch {
    $report.Passed=$false
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report|ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
Write-Host "PASS CatalogRegister $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
