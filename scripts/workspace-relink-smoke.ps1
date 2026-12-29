#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)

# This suite owns only the disposable private checkout, linked worktrees,
# data folder and hidden desktop supplied by the shared checkout fixture.
. "$PSScriptRoot\checkout-probe.ps1" -Suite workspace-relink -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='WorkspaceRelink'
$profile=Join-Path $run 'data\session.json'
$other=Join-Path $sample '评审 工作树'
$shared=Join-Path $sample '原有共享目录'
$conflict=Join-Path $sample '另一个待修复目录'
$occupied=Join-Path $sample '其他空间固定的目录'
$closed='library-cancel','relink-entry','relink-path','relink-check','relink-confirm','relink-back'
$editor='relink-check','relink-path','pick-scan','library-cancel'
$review='relink-confirm','relink-ready','relink-back','library-cancel'
$editing='relink-path','relink-check','text-input-ready','relink-entry'
$trail=[Collections.Generic.List[string]]::new()

function Read-RelinkSession {
    [RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable
}

function Test-RelinkEvents {
    $actual=@([RevGroveProbe]::ReadRecords($events) | Where-Object {$_ -match '\trelink-'} |
        ForEach-Object {($_ -split '\t')[-1]})
    for ($n=0;$n -lt $actual.Count;$n++) {
        if ($n -ge $trail.Count -or $actual[$n] -cne $trail[$n]) {
            throw "Unexpected relocation event $($actual[$n]) at $n. Inspect $run."
        }
    }
    return $actual.Count -eq $trail.Count
}

function Wait-RelinkFrame([string[]]$Show,[string[]]$Hide=@(),[switch]$Focused) {
    $state=@{Key='';Frame=$null}
    Wait-CheckoutCondition "relocation view $($Show -join ',') after $($report.Clicks.Count) clicks" {
        if ($null -eq $probe.WindowMs -or !(Test-RelinkEvents) -or !(Test-Path -LiteralPath $layout)) {
            $state.Key=''
            return $false
        }
        $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        foreach ($name in $Hide) {
            if ($frame.Contains($name)) {$state.Key='';return $false}
        }
        $size=$probe.ClientSizeDips()
        $key=$size -join ','
        foreach ($name in $Show) {
            $b=$frame[$name]
            if (!$b -or $b.Count -ne 4 -or $b[2] -le 4 -or $b[3] -le 4 -or
                $b[0] -lt 0 -or $b[0] -ge $size[0] -or $b[1] -lt 0 -or $b[1] -ge $size[1]) {
                $state.Key=''
                return $false
            }
            $key+='/'+($b -join ',')
        }
        if ($Focused) {
            $box=$frame['relink-path']
            $handler=$frame['text-input-ready']
            if (!$box -or !$handler -or $handler.Count -ne 4 -or $handler[2] -le 4 -or $handler[3] -le 4 -or
                [math]::Abs($handler[0]-$box[0])+$handler[2]/2 -gt $box[2]/2+2 -or
                [math]::Abs($handler[1]-$box[1])+$handler[3]/2 -gt $box[3]/2+2) {
                $state.Key=''
                return $false
            }
            $key+='/'+($handler -join ',')
        }
        if ($key -cne $state.Key) {$state.Key=$key;return $false}
        $state.Frame=$frame
        return $true
    }
    return $state.Frame
}

function Invoke-RelinkClick(
    [string]$Button,[string[]]$With=@(),[string[]]$Without=@(),[string]$Expect=''
) {
    $frame=Wait-RelinkFrame (@($Button)+$With) $Without
    $b=$frame[$Button]
    $probe.Click($b[0],$b[1],$false)
    $report.Clicks.Add($Button)
    if ($Expect) {$trail.Add($Expect)}
}

function Open-RelinkEditor([int]$Item,[string]$Target,[switch]$All) {
    Invoke-RelinkClick "edit-item-$Item" @("library-$Item",'catalog-search','tab-0') ($closed+'tab-1')
    Invoke-RelinkClick 'relink-entry' @('library-save','library-cancel') @('relink-path','relink-back')
    $marker='relink-current-selected'
    if ($All) {
        Invoke-RelinkClick 'relink-all' ($editor+$marker) @('relink-all-selected','relink-back','relink-entry')
        $marker='relink-all-selected'
    }
    $null=Wait-RelinkFrame ($editor+$marker) @('relink-entry','relink-confirm') -Focused
    $probe.Text($Target)
}

function Show-RelinkReview([switch]$Blocked,[switch]$Current) {
    $marker=if ($Current) {'relink-current-selected'} else {'relink-all-selected'}
    $outcome=if ($Blocked) {'relink-rejected'} else {'relink-reviewed'}
    Invoke-RelinkClick 'relink-check' ($editor+$marker) @('relink-entry','relink-confirm','relink-back') $outcome
    if ($Blocked) {
        $null=Wait-RelinkFrame @('relink-blocked','relink-space-0','relink-space-1','relink-conflict-1','relink-back','library-cancel') (
            $editing+@('library-save','relink-confirm','relink-space-2'))
    } elseif ($Current) {
        $null=Wait-RelinkFrame ($review+'relink-space-0') ($editing+@('relink-blocked','relink-space-1','relink-space-2'))
    } else {
        $null=Wait-RelinkFrame ($review+@('relink-space-0','relink-space-1')) ($editing+@('relink-blocked','relink-space-2'))
    }
}

function Confirm-RelinkReview([switch]$Reject) {
    $outcome=if ($Reject) {'relink-rejected'} else {'relink-complete'}
    Invoke-RelinkClick 'relink-confirm' ($review+'relink-space-0') ($editing+'relink-blocked') $outcome
    if ($Reject) {
        $null=Wait-RelinkFrame ($editor+'relink-all-selected') @('relink-confirm','relink-ready','relink-back') -Focused
    } else {
        $null=Wait-RelinkFrame @('catalog-search','library-1','tab-0') ($closed+'tab-1')
    }
}

function Test-RelinkAfterPrivateClose {
    # Use a separate session and trace for the detached window. A missing
    # restored slot must stop blocking a single-space edit once closed.
    $probe=[RevGroveProbe]::new()
    $layout=Join-Path $run 'readonly-layout.json'
    $events=Join-Path $run 'readonly-events.tsv'
    $trail=[Collections.Generic.List[string]]::new()
    $data=Join-Path $run 'detached'
    $null=New-Item -ItemType Directory -Path $data
    $profile=Join-Path $data 'session.json'
    $members=@(@{path=$repo;verified_root=$true},@{path=$shared;verified_root=$true})
    $space=@{name='独立只读';tabs=@($repo,$shared);selected=0;repos=$members}
    @{schema=2;choices=@{manual_summary=$true};library=@{current=0;spaces=@($space)}} |
        ConvertTo-Json -Depth 9 | Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    $digest=(Get-FileHash -LiteralPath $profile).Hash
    try {
        $start=New-CheckoutProcess $exe
        $start.Environment['REVGROVE_DATA_DIR']=$data
        $start.Environment['REVGROVE_UI_LAYOUT']=$layout
        $start.Environment['REVGROVE_TIMINGS']=$events
        $probe.Start($start,'',$true)
        Wait-CheckoutCondition 'restored main checkout in private session' {
            (Get-CheckoutCount 'history-complete') -ge 1 -and $probe.Title.Contains('中文 仓库')
        }
        $probe.Resize([int](1450*$probe.PixelScale()),[int](960*$probe.PixelScale()))
        Invoke-RelinkClick 'remove-1' @('tab-0','tab-1','commit-0') @('catalog-search')
        Invoke-RelinkClick 'overview' @('commit-0','tab-0') @('tab-1','remove-1','catalog-search')
        Open-RelinkEditor 1 $linked
        $null=Wait-RelinkFrame ($editor+'relink-current-selected') @('relink-all','relink-all-selected')
        Show-RelinkReview -Current
        Confirm-RelinkReview
        $opened=Get-CheckoutCount 'repository-open'
        Invoke-RelinkClick 'library-1' @('catalog-search','tab-0') ($closed+'tab-1')
        Wait-CheckoutCondition 'private relocation opens the linked checkout' {
            (Get-CheckoutCount 'repository-open') -gt $opened -and $probe.Title.Contains('linked') -and
                (Get-CheckoutRegion 'commit-0') -and (Get-CheckoutRegion 'tab-1') -and
                !(Get-CheckoutRegion 'catalog-search')
        }
        Test-CheckoutValue (Get-CheckoutCount 'relink-complete') 1 'one private relocation'
    } finally {
        try {
            if ($null -ne $probe.Child) {$null=Close-CheckoutPhase 'relink-readonly'}
        } finally {$probe.Dispose()}
    }
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $digest 'private close and relink preserved the session bytes'
    Test-CheckoutValue (Get-RelinkProof) $before 'private close and relink preserved all Git data'
}

function Get-RelinkProof {
    $trees=Invoke-CheckoutGit @('worktree','list','--porcelain')
    $refs=Invoke-CheckoutGit @('show-ref')
    $files=foreach ($path in $repo,$linked,$other) {
        $admin=Invoke-CheckoutGit @('-C',$path,'rev-parse','--absolute-git-dir')
        foreach ($name in 'HEAD','index') {(Get-FileHash -LiteralPath (Join-Path $admin $name)).Hash}
        if ($path -ne $repo) {
            (Get-FileHash -LiteralPath (Join-Path $path '.git')).Hash
            (Get-FileHash -LiteralPath (Join-Path $admin 'commondir')).Hash
        }
        (Get-FileHash -LiteralPath (Join-Path $path 'seed.txt')).Hash
    }
    return (@($trees,$refs)+$files) -join '|'
}

function Test-RelinkResult {
    $settings=Read-RelinkSession
    $book=$settings.library
    Test-CheckoutValue $book.current 0 'kept the original workspace'
    Test-CheckoutValue $book.spaces.Count 3 'three workspaces retained'
    foreach ($index in 0,1) {
        $space=$book.spaces[$index]
        $entry=$space.repos[1-$index]
        Test-CheckoutValue ([IO.Path]::GetFullPath($entry.path)) $linked "space $index got the final checkout root"
        Test-CheckoutValue $entry.alias "同名检出 $index" "space $index alias preserved"
        Test-CheckoutValue $entry.group "开发 / 小组 $index" "space $index group preserved"
        Test-CheckoutValue $entry.bookmark ($index+2) "space $index bookmark preserved"
        Test-CheckoutValue $entry.pinned $true "space $index favorite preserved"
        Test-CheckoutValue $entry.verified_root $true "space $index requires exact root"
        Test-CheckoutValue $space.repos.Count 4 "space $index no merged or missing entry"
        Test-CheckoutValue $space.tabs.Count 1 "space $index no extra tab"
        Test-CheckoutValue $space.selected 0 "space $index selected tab preserved"
    }
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[0].tabs[0])) $repo 'main tab remains selected'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[0].repos[2].path)) $other 'current-only edit applied'
    Test-CheckoutValue $book.spaces[1].repos[1].path $conflict 'other space kept the old path'
    Test-CheckoutValue $book.spaces[1].repos[3].alias '已有目标' 'duplicate was not merged'
    Test-CheckoutValue $book.spaces[1].fixed[0] $occupied 'fixed dormant tab preserved'
    Test-CheckoutValue $book.spaces[1].tabs[0] $occupied 'inactive workspace not rebound'
    Test-CheckoutValue $book.spaces[2].repos[0].alias '无关空间' 'target-only space left unchanged'
    Test-CheckoutValue $settings.tab_checkouts.Count 1 'no transferred checkout identity'
    Test-CheckoutValue ([IO.Path]::GetFullPath($settings.tab_checkouts[0].path)) $repo 'only main has a checkout fingerprint'
    Test-CheckoutValue (Get-RelinkProof) $before 'refs, registration, HEADs, index and working files preserved'
    if (!(Test-RelinkEvents) -or (Get-CheckoutCount 'relink-complete') -ne 2 -or
        (Get-CheckoutCount 'relink-rejected') -ne 4 -or (Get-CheckoutCount 'relink-reviewed') -ne 5 -or
        [RevGroveProbe]::ReadShared($events) -match '\t(write-|plan-confirmed)') {throw 'Unexpected event or write'}
    if ((Test-Path -LiteralPath $conflict) -or (Test-Path -LiteralPath $occupied) -or
        !(Test-Path -LiteralPath $shared -PathType Container) -or (Get-ChildItem -LiteralPath $shared -Force)) {
        throw 'Old paths were modified.'
    }
}

try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    [IO.File]::WriteAllText("$repo\seed.txt",'original')
    $null=Invoke-CheckoutGit @('add','--','seed.txt')
    $null=Invoke-CheckoutGit @('-c','user.name=Test','-c','user.email=test@example.invalid','commit','-qm','seed','--no-gpg-sign')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','review','--',$linked,'HEAD')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','extra','--',$other,'HEAD')
    [IO.File]::WriteAllText("$linked\seed.txt",'staged')
    $null=Invoke-CheckoutGit @('-C',$linked,'add','--','seed.txt')
    [IO.File]::WriteAllText("$linked\seed.txt",'worktree edit')
    $before=Get-RelinkProof
    Test-RelinkAfterPrivateClose
    $sharedItems=foreach ($index in 0,1) {
        @{path=if ($index) {$shared.ToUpperInvariant().Replace('\','/')} else {$shared}
          alias="同名检出 $index"; group="开发 / 小组 $index"; verified_root=$true; pinned=$true; bookmark=($index+2)}
    }
    $first=@{name='开发';tabs=@($repo);selected=0;repos=@(
        @{path=$repo;alias='主仓库';verified_root=$true},$sharedItems[0],
        @{path=$conflict;alias='单个空间';verified_root=$true},
        @{path=$occupied;alias='有固定标签';verified_root=$true})}
    $second=@{name='复核';tabs=@($occupied);fixed=@($occupied);selected=0;repos=@(
        $sharedItems[1],@{path=$conflict;verified_root=$true},@{path=$occupied;verified_root=$true},
        @{path=$other;alias='已有目标';verified_root=$true})}
    $third=@{name='旁观';tabs=@();repos=@(@{path=$linked;alias='无关空间';verified_root=$true})}
    @{schema=2;choices=@{manual_summary=$true};library=@{current=0;spaces=@($first,$second,$third)}} |
        ConvertTo-Json -Depth 9 | Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    Start-CheckoutWindow ''
    $probe.Resize([int](1450*$probe.PixelScale()),[int](960*$probe.PixelScale()))
    Invoke-RelinkClick 'overview' @('commit-0','tab-0') @('catalog-search','library-cancel')
    $null=Wait-RelinkFrame @('catalog-search','edit-item-1','edit-item-2','edit-item-3') $closed
    $digest=(Get-FileHash -LiteralPath $profile).Hash

    Open-RelinkEditor 3 $linked -All
    Show-RelinkReview -Blocked
    $probe.Key(27)
    $null=Wait-RelinkFrame @('catalog-search','edit-item-2') $closed
    Open-RelinkEditor 2 $other -All
    Show-RelinkReview -Blocked
    Invoke-RelinkClick 'relink-back' @('relink-blocked','library-cancel') @('library-save','relink-confirm')
    Invoke-RelinkClick 'relink-current' ($editor+'relink-all-selected') @('relink-back','relink-confirm')
    Show-RelinkReview -Current
    Invoke-RelinkClick 'library-cancel' $review $editing
    $null=Wait-RelinkFrame @('catalog-search','edit-item-1') $closed
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $digest 'blocking and cancellation preserved exact profile'

    Open-RelinkEditor 1 $linked -All
    Show-RelinkReview
    $probe.Key(13)
    $null=Wait-RelinkFrame ($review+'relink-space-1') $editing
    Test-CheckoutValue (Get-CheckoutCount 'relink-complete') 0 'Enter never approves a relocation'
    # A formerly missing source returns between preview and confirmation.
    $null=New-Item -ItemType Directory -Path $shared
    Confirm-RelinkReview -Reject
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $digest 'late source return rejected before any save'
    Show-RelinkReview
    $lock=[IO.File]::Open([IO.Path]::ChangeExtension($profile,'lock'),
        [IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        Confirm-RelinkReview -Reject
        Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $digest 'session lock left no partial write'
    } finally { $lock.Dispose() }
    # A fresh preview can only succeed if both original rows survived in memory.
    Show-RelinkReview
    Confirm-RelinkReview
    Open-RelinkEditor 2 $other
    Show-RelinkReview -Current
    Confirm-RelinkReview
    Test-RelinkResult
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {Stop-CheckoutWindow} catch {if (!$report.Contains('Failure')) {throw}}
}
if (!$report.Passed) {throw 'Workspace relocation did not exit normally.'}
try {
    Test-RelinkResult
} catch {
    $report.Passed=$false
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
Write-Host "PASS $($report.Checks.Count) workspace relocation checks and $($report.Clicks.Count) private window clicks"
