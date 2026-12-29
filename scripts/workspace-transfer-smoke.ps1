#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite workspace-transfer -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

# Only isolated checkouts created below and a private profile. The single
# explicit encrypted draft copy gives an independent equality check. We
# never click Commit, restore a message or use the system clipboard.
$session = Join-Path $run 'data\session.json'
$held = Join-Path $sample 'held'
$other = Join-Path $sample 'unrelated'
$draft = '迁移草稿-' + [guid]::NewGuid().ToString('N')
$locations = @{Original=$linked;Other=$other}

# WindowProbe.Observe can return before it has found the private HWND.
# One position is not readiness: the layout also contains occluded controls.
$report.Frames=[Collections.Generic.List[object]]::new()
$report.Refreshes=[Collections.Generic.List[object]]::new()
$clearTransfer=@('transfer-cancel','dismiss-palette','tab-pin','commit-message','commit-copy-back','commit-copy-confirm','input-all','commit-head')

function Read-TransferLayout {
    if (!(Test-Path -LiteralPath $layout)) {return @{}}
    return [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
}

function Get-TransferFrameKey($Frame,$Client,[string[]]$With,[string[]]$Without,[string]$Focused) {
    foreach ($idName in $Without) {
        if ($Frame.Contains($idName)) {return}
    }
    $key=$Client -join ','
    if ($With -contains 'transfer-preview') {
        # Changing the selection replaces the button callbacks, but not the
        # positions. Require exactly one painted check on its actual row.
        $selected=@($Frame.Keys -clike 'transfer-selected-*')
        if ($selected.Count -ne 1 -or $selected[0] -cnotmatch '^transfer-selected-([0-9]+)$') {return}
        $row=$Frame[$selected[0].Replace('transfer-selected-','transfer-space-')]
        if (!$row -or $row.Count -ne 4 -or ($row -join ',') -cne ($Frame[$selected[0]] -join ',')) {return}
        $key+='/'+$selected[0]+'/'+($row -join ',')
    }
    foreach ($idName in $With) {
        $box=$Frame[$idName]
        if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4 -or
            $box[0] -lt 0 -or $box[0] -ge $Client[0] -or
            $box[1] -lt 0 -or $box[1] -ge $Client[1]) {return}
        $key+='/'+($box -join ',')
    }
    if ($Focused) {
        $field=$Frame[$Focused]
        $handler=$Frame['text-input-ready']
        if (!$field -or $field.Count -ne 4 -or !$handler -or $handler.Count -ne 4 -or
            $handler[2] -le 0 -or $handler[3] -le 0 -or
            [math]::Abs($handler[0]-$field[0])+2 -ge $field[2]/2 -or
            [math]::Abs($handler[1]-$field[1])+2 -ge $field[3]/2) {return}
        $key+='/'+($handler -join ',')
    }
    return $key
}

function Wait-TransferFrame(
    [string]$Label,[string[]]$With,[string[]]$Without=@(),
    [string]$TitlePart='',[string]$Focused='',[scriptblock]$Until=$null
) {
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $priorKey=''
    if ($With -contains 'transfer-preview') {
        $With+='transfer-cancel'
        $Without+='transfer-confirm','transfer-back'
    }
    if ($With -contains 'transfer-confirm') {
        $With+='transfer-cancel','transfer-back'
        $Without+='transfer-preview','transfer-error'
    }
    if ($With -contains 'transfer-cancel') {
        $Without+='text-input-ready','tab-pin','dismiss-palette','palette-input','input-all','draft-return'
    }
    $With=@($With | Select-Object -Unique)
    $Without=@($Without | Select-Object -Unique)
    $paint=[ordered]@{Stage=$Label;Present=$With;Absent=$Without;Focus=$Focused;Window=$false;TitleReady=$false;Blocked=@();Bounds=$null;Selected=@()}
    $report.Frames.Add($paint)
    while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline) {
        $probe.Observe()
        $caption=[string]$probe.Title
        $paint.Window=$null -ne $probe.WindowMs
        $paint.TitleReady=![string]::IsNullOrWhiteSpace($caption) -and $caption.Contains($TitlePart)
        $signature=''
        if ($paint.Window -and $paint.TitleReady) {
            $view=Read-TransferLayout
            $client=$probe.ClientSizeDips()
            $paint.Blocked=@($Without | Where-Object {$view.Contains($_)})
            $paint.Selected=@($view.Keys -clike 'transfer-selected-*')
            $paint.Bounds=$view[$With[0]]
            $signature=Get-TransferFrameKey $view $client $With $Without $Focused
            if ($signature -and $Until -and !(& $Until)) {$signature=''}
            if ($signature -and $signature -ceq $priorKey) {
                $report.Checks.Add($Label)
                return $view
            }
        }
        $priorKey=$signature
        [Threading.Thread]::Sleep(75)
    }
    throw "Missing $Label. Inspect $run."
}

function Invoke-TransferClick(
    [string]$Control,[string]$EventName='',[switch]$Secondary,
    [string[]]$With=@(),[string[]]$Without=@(),[string]$Focused=''
) {
    # Test all the prerequisites together. Never put input inside a polling
    # loop: a delayed model acknowledgement cannot authorize another click.
    switch -Regex ($Control) {
        '^tab-(pin|close|transfer)$' {$With+='tab-pin'; $Without+='transfer-cancel','dismiss-palette'; break}
        '^transfer-space-' {$With+='transfer-preview'; break}
        '^transfer-preview$' {
            if (!($With -cmatch '^transfer-selected-\d+$')) {throw 'Preview requires a painted destination.'}
            break
        }
        '^transfer-(confirm|cancel)$' {break}
        '^commit-head$' {$With+='commit-1'; $Without+='catalog-search'; break}
        '^commit-copy-save$' {$With+='commit-copy-back'; $Without+='commit-copy-pending','commit-copy-confirm'; break}
        '^commit-copy-confirm$' {$With+='commit-copy-cancel'; $Without+='commit-copy-pending','commit-copy-save'; break}
        '^commit-copy-back$' {$Without+='commit-copy-pending','commit-copy-confirm','commit-copy-failed'; break}
        '^(commit-message|commit-copy|cancel-action)$' {
            $With+='commit-message','cancel-action','commit-copy','run-action'
            $Without+='input-all','commit-copy-back','commit-copy-confirm','commit-copy-pending'
            break
        }
        '^input-all$' {$With+='commit-message'; $Without+='commit-copy-back'; break}
        '^workspace-resume-' {$With+='catalog-search'; $Without+=$clearTransfer; break}
        default {$Without+=$clearTransfer}
    }
    $frame=Wait-TransferFrame "visible $Control" (@($Control)+$With) $Without -Focused $Focused
    if ($EventName) {$mark=Get-CheckoutCount $EventName}
    $blocked=if ($EventName -ceq 'tab-transfer-reviewed') {Get-CheckoutCount 'tab-transfer-blocked'} else {-1}
    $box=$frame[$Control]
    $probe.Click($box[0],$box[1],$Secondary.IsPresent)
    $report.Clicks.Add($Control)
    if ($EventName) { Wait-TransferEvent $EventName $mark $blocked }
}

function Wait-TransferEvent([string]$EventName,[int]$Mark,[int]$PriorBlocks=-1) {
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline) {
        $probe.Observe()
        $count=Get-CheckoutCount $EventName
        if ($PriorBlocks -ge 0 -and (Get-CheckoutCount 'tab-transfer-blocked') -gt $PriorBlocks) {
            throw "Review $($Mark+1) was rejected after $PriorBlocks expected refusals. Inspect $run."
        }
        if ($EventName -clike 'tab-transfer-*' -and $count -gt $Mark+1) {
            throw "Duplicate $EventName after $Mark. Inspect $run."
        }
        if ($count -gt $Mark) {
            $report.Checks.Add("new $EventName after $Mark")
            return
        }
        [Threading.Thread]::Sleep(75)
    }
    throw "No new $EventName after $Mark. Inspect $run."
}

function Send-TransferText([string]$Field,[string]$Action,[string]$Value) {
    $null=Wait-TransferFrame "focused $Field" @($Field,$Action) -Focused $Field -Without 'input-all','commit-copy-back','transfer-cancel'
    $probe.Text($Value)
}

function Read-TransferSession {
    return [RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable
}
function Get-TransferStamp([int] $Workspace, [string] $Path) {
    $items = @((Read-TransferSession).tab_checkouts | Where-Object {
        $_.workspace -eq $Workspace -and [IO.Path]::GetFullPath($_.path) -ceq $Path
    })
    if ($items.Count -ne 1 -or $items[0].sha256 -cnotmatch '^[a-f0-9]{64}$') {throw 'Expected one verified tab binding.'}
    return $items[0].sha256
}
function Get-TransferTreeState {
    [ordered]@{
        Refs=Invoke-CheckoutGit @('show-ref')
        Trees=Invoke-CheckoutGit @('worktree','list','--porcelain')
        MainHead=Invoke-CheckoutGit @('rev-parse','HEAD')
        LinkedHead=Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')
        MainIndex=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        LinkedIndex=(Get-FileHash -LiteralPath "$admin\index").Hash
        OtherIndex=(Get-FileHash -LiteralPath "$other\.git\index").Hash
        Config=(Get-FileHash -LiteralPath "$repo\.git\config").Hash
        SourceFile=(Get-FileHash -LiteralPath "$repo\file.txt").Hash
        LinkedFile=(Get-FileHash -LiteralPath "$linked\file.txt").Hash
        LinkedStatus=Invoke-CheckoutGit @('-C',$linked,'status','--porcelain')
    } | ConvertTo-Json -Compress
}
function Move-TransferFixture([string] $From, [string] $To) {
    $expected=Join-Path ([IO.Path]::GetTempPath()) "sg-workspace-transfer-window-$id"
    if ($sample -cne $expected -or $id -cnotmatch '^[a-f0-9]{32}$' -or
        ([IO.File]::GetAttributes($sample) -band [IO.FileAttributes]::ReparsePoint)) {throw 'Unknown sample root.'}
    foreach ($path in $From,$To) {
        if ($path -cnotin @($linked,$held,$other) -or [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne $sample) {
            throw 'Unexpected fixture location.'
        }
    }
    if ($From -ceq $locations.Original -and $To -cin @($linked,$held)) {
        $name='Original'
        $marker=Join-Path $From '.git'
    } elseif ($From -ceq $locations.Other -and $To -cin @($linked,$other)) {
        $name='Other'
        $marker=Join-Path $From '.git\config'
    } else {throw 'Unexpected fixture transition.'}
    for ($attempt=0; ; $attempt++) {
        foreach ($entry in $From,"$From\.git",$marker) {
            if ([IO.File]::GetAttributes($entry) -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected fixture redirect.'}
        }
        if ((Get-FileHash -LiteralPath $marker).Hash -cne $markers[$name] -or (Test-Path -LiteralPath $To)) {
            throw 'Changed fixture location or identity.'
        }
        try { [IO.Directory]::Move($From,$To); break }
        catch {
            # An existing read process may briefly retain its working directory.
            # Recheck both fixture locations. Never replay a UI action.
            $code=$_.Exception.GetBaseException().HResult -band 0xffff
            if ($code -notin 5,32,33 -or $attempt -ge 30 -or (Test-Path -LiteralPath $To)) {throw}
            [Threading.Thread]::Sleep(100)
        }
    }
    $locations[$name]=$To
}
function Restore-TransferFixture {
    if ($locations.Other -ceq $linked) {Move-TransferFixture $linked $other}
    if ($locations.Original -ceq $held) {Move-TransferFixture $held $linked}
}
function Open-TransferComposer {
    Invoke-TransferClick 'local' -With 'commit-0' -Without 'catalog-search'
    Invoke-TransferClick '已暂存'
    $null=Wait-TransferFrame 'linked staged change ready' @('取消暂存文件','提交已暂存的修改') $clearTransfer
    Invoke-TransferClick '提交已暂存的修改' -With '取消暂存文件'
    $null=Wait-TransferFrame 'linked commit editor ready' @('commit-message','run-action','commit-copy','cancel-action') -Focused 'commit-message'
}

function Open-TransferTab {
    Invoke-TransferClick 'tab-1' -Secondary -With 'commit-0' -Without 'catalog-search'
    Invoke-TransferClick 'tab-transfer' 'tab-transfer-opened'
    $null=Wait-TransferFrame 'destinations exclude current space' @('transfer-space-1','transfer-space-3','transfer-selected-1','transfer-preview','transfer-cancel') @('transfer-space-0','tab-pin','transfer-confirm','transfer-error')
}

function Review-TransferTab {
    Invoke-TransferClick 'transfer-preview' 'tab-transfer-reviewed' -With 'transfer-selected-1'
    $null=Wait-TransferFrame 'existing metadata, duplicate display title and draft disclosed together' @(
        'transfer-confirm','transfer-existing','transfer-same-name','transfer-draft','transfer-cancel'
    ) @('transfer-preview','transfer-error')
}

function Test-TransferRejected([string] $Control, [string] $Reason) {
    if ($Control -eq 'transfer-preview') {
        $selected='transfer-selected-2'
        Invoke-TransferClick $Control 'tab-transfer-blocked' -With $selected -Without 'transfer-error'
    } else {
        $selected='transfer-selected-1'
        Invoke-TransferClick $Control 'tab-transfer-blocked'
    }
    $null=Wait-TransferFrame "blocked $Reason preserves source and requires new review" @(
        'transfer-error','transfer-preview','transfer-cancel','tab-1',$selected
    ) @('transfer-confirm') -TitlePart 'Main A'
    $book = (Read-TransferSession).library
    Test-CheckoutValue $book.current '0' "$Reason kept source space"
    Test-CheckoutValue $book.spaces[0].tabs.Count '2' "$Reason kept both source tabs"
    Test-CheckoutValue $book.spaces[1].tabs.Count '1' "$Reason did not add to target"
    Test-CheckoutValue (Get-TransferStamp 0 $linked) $stamp "$Reason kept source identity"
}

function Enter-TransferCommand([bool] $Available) {
    Invoke-TransferClick 'palette' -With 'commit-0' -Without 'catalog-search'
    Send-TransferText 'palette-input' 'dismiss-palette' '>TransferTab'
    $present=@('palette-input','dismiss-palette','palette-query-TransferTab')
    $absent=@('palette-row-1','transfer-cancel')
    if ($Available) {$present+='palette-command-TransferTab','palette-row-0'}
    else {$absent+='palette-command-TransferTab','palette-row-0'}
    $null=Wait-TransferFrame "exact transfer command available=$Available" $present $absent -Focused 'palette-input'
    $openedBefore=Get-CheckoutCount 'tab-transfer-opened'
    $probe.Key($(if ($Available) {13} else {27}))
    if ($Available) {
        Wait-TransferEvent 'tab-transfer-opened' $openedBefore
        $null=Wait-TransferFrame 'keyboard activated the transfer dialog' @('transfer-preview','transfer-cancel','transfer-space-3','transfer-selected-1') @('dismiss-palette','palette-input','transfer-error')
    } else {
        $null=Wait-TransferFrame 'readonly palette closed without a transfer dialog' @('tab-1','commit-0') ($clearTransfer+'transfer-preview')
        Test-CheckoutValue (Get-CheckoutCount 'tab-transfer-opened') $openedBefore 'readonly keyboard did not enter transfer'
    }
}

function Resume-TransferSpace([int] $Number) {
    Invoke-TransferClick 'overview' -Without 'catalog-search'
    $before = Get-CheckoutCount 'history-complete'
    Invoke-TransferClick "workspace-resume-$Number" 'workspace-resumed'
    $null=Wait-TransferFrame "continued workspace $Number" @('commit-0','tab-0') ($clearTransfer+'catalog-search') -Until {
        (Get-CheckoutCount 'history-complete') -gt $before -and (Read-TransferSession).library.current -eq $Number
    }
}

function Invoke-OverviewReturnCommand([string] $Shortcut) {
    # The private probe can post Enter and Escape, not physical modifier
    # chords. Resolve the displayed shortcut through the real palette.
    Invoke-TransferClick 'palette' -With 'catalog-search'
    Send-TransferText 'palette-input' 'dismiss-palette' ">$Shortcut"
    $null=Wait-TransferFrame "one overview command for $Shortcut" @(
        'palette-input','dismiss-palette','palette-row-0','catalog-search'
    ) @('palette-row-1') -Focused 'palette-input'
    $probe.Key(13)
    $null=Wait-TransferFrame "returned from the $Shortcut palette" @('tab-0','overview') ($clearTransfer+'catalog-search')
}

function Test-OverviewReturn {
    # A separate profile keeps the one-tab cache and its event counts local.
    $probe=[RevGroveProbe]::new()
    $data=Join-Path $run 'overview-data'
    $layout=Join-Path $run 'overview-layout.json'
    $events=Join-Path $run 'overview-events.tsv'
    $session=Join-Path $data 'session.json'
    $null=New-Item -ItemType Directory -Path $data
    $spaces=foreach ($name in 'Move','Close','Park') {
        @{name=$name;tabs=@($repo,$linked);selected=0;repos=@(
            @{path=$repo;alias="$name A";verified_root=$true},
            @{path=$linked;alias="$name B";verified_root=$true}
        )}
    }
    $spaces+=@{name='Receiver';tabs=@();repos=@();selected=0}
    @{schema=2;warm_tabs=1;choices=@{manual_summary=$true;classic_keys=$false}
      library=@{current=0;spaces=$spaces}} | ConvertTo-Json -Depth 9 |
        Set-Content -LiteralPath $session -Encoding utf8NoBOM
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']=$data
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    try {
        $probe.Start($start,'')
        foreach ($number in 0,1,2) {
            $name=$spaces[$number].name
            if ($number -gt 0) {Resume-TransferSpace $number}
            $null=Wait-TransferFrame "$name selected A with a second tab" @('tab-0','tab-1','commit-0','overview') ($clearTransfer+'catalog-search') -TitlePart "$name A" -Until {
                (Get-CheckoutCount 'history-complete') -ge 1
            }

            if ($number -eq 2) {
                Invoke-TransferClick 'tab-1' 'history-complete'
                $null=Wait-TransferFrame 'park case loaded the linked checkout' @('tab-1','commit-0','history-search') $clearTransfer -TitlePart 'Park B'
                Invoke-TransferClick 'history-search'
                $filteredBefore=Get-CheckoutCount 'history-filtered'
                Send-TransferText 'history-search' 'history-search-mode' 'seed'
                $null=Wait-TransferFrame 'filtered linked history before eviction' @('history-clear','commit-0','commit-1') $clearTransfer -TitlePart 'Park B' -Until {
                    (Get-CheckoutCount 'history-filtered') -gt $filteredBefore
                }
                $evicted=Get-CheckoutCount 'tab-evicted'
                Invoke-TransferClick 'tab-0' 'history-complete'
                $null=Wait-TransferFrame 'returning to A evicted filtered B' @('commit-0','overview') ($clearTransfer+'history-clear') -TitlePart 'Park A' -Until {
                    (Get-CheckoutCount 'tab-evicted') -gt $evicted
                }
            }

            $opened=Get-CheckoutCount 'repository-open'
            $histories=Get-CheckoutCount 'history-complete'
            $resumes=Get-CheckoutCount 'tab-resumed'
            Invoke-TransferClick 'overview' -Without 'catalog-search'
            Invoke-TransferClick 'tab-0' -Secondary -With 'catalog-search' -Without 'commit-0'
            if ($number -eq 0) {
                Invoke-TransferClick 'tab-transfer' 'tab-transfer-opened'
                Invoke-TransferClick 'transfer-space-3' -With 'transfer-selected-1'
                Invoke-TransferClick 'transfer-preview' 'tab-transfer-reviewed' -With 'transfer-selected-3' -Without 'transfer-error'
                Invoke-TransferClick 'transfer-confirm' 'tab-transfer-complete'
            } else {
                Invoke-TransferClick 'tab-close'
            }
            $null=Wait-TransferFrame "$name left only B selected behind the overview" @('catalog-search','tab-0') ($clearTransfer+'tab-1') -Until {
                $book=(Read-TransferSession).library
                $space=$book.spaces[$number]
                $space.tabs.Count -eq 1 -and $space.selected -eq 0 -and
                    [IO.Path]::GetFullPath($space.tabs[0]) -ceq $linked -and
                    $book.spaces[3].tabs.Count -eq 1 -and [IO.Path]::GetFullPath($book.spaces[3].tabs[0]) -ceq $repo
            }
            Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opened "$name deferred loading B while in the overview"
            switch ($number) {
                0 {Invoke-TransferClick 'overview' -With 'catalog-search'}
                1 {Invoke-OverviewReturnCommand 'Alt+1'}
                2 {Invoke-OverviewReturnCommand 'Ctrl+Home'}
            }
            $present=@('tab-0','commit-0','commit-1')
            $absent=$clearTransfer+@('catalog-search','problem','tab-1')
            if ($number -eq 2) {$present+='history-clear'} else {$absent+='history-clear'}
            $null=Wait-TransferFrame "$name returned to the correct linked history without clicking B" $present $absent -TitlePart "$name B" -Until {
                (Get-CheckoutCount 'repository-open') -eq ($opened+1) -and
                    (Get-CheckoutCount 'history-complete') -eq ($histories+1)
            }

            Test-CheckoutValue ((Get-CheckoutCount 'tab-resumed')-$resumes) ([int]($number -eq 2)) "$name distinguished first load and cache resume"
            $null=Get-TransferStamp $number $linked
        }
        Invoke-TransferClick 'commit-1' -Secondary
        Invoke-TransferClick 'commit-head' 'compare-snapshots'
        $null=Wait-TransferFrame 'warm linked tab has both a history filter and a comparison' @('history-clear','leave-compare','commit-1') $clearTransfer -TitlePart 'Park B'

        $opened=Get-CheckoutCount 'repository-open'
        $histories=Get-CheckoutCount 'history-complete'
        foreach ($exit in 'Esc','Ctrl+W') {
            Invoke-TransferClick 'overview' -Without 'catalog-search'
            $null=Wait-TransferFrame "overview visible before $exit" @('catalog-search','tab-0') ($clearTransfer+'leave-compare')
            if ($exit -eq 'Esc') {$probe.Key(27)} else {Invoke-OverviewReturnCommand $exit}
            $null=Wait-TransferFrame "$exit retained the warm tab filter and comparison" @(
                'history-clear','commit-1','leave-compare'
            ) ($clearTransfer+'catalog-search') -TitlePart 'Park B'

            Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opened "$exit did not reopen a warm checkout"
            Test-CheckoutValue (Get-CheckoutCount 'history-complete') $histories "$exit did not restart the warm history"
        }
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
            throw 'Overview return fixture failed to exit.'
        }
    } finally { $probe.Dispose() }
    if ($probe.Forced) {throw 'Overview return fixture was forced to exit.'}
}

function Refresh-TransferSource([string]$Scenario) {
    $record=[ordered]@{Scenario=$Scenario;Opens=Get-CheckoutCount 'repository-open';Histories=Get-CheckoutCount 'history-complete'}
    $report.Refreshes.Add($record)
    $restoredAt=$probe.Clock.Elapsed.TotalMilliseconds
    Invoke-TransferClick 'transfer-cancel' 'tab-transfer-cancelled'
    if ($Scenario -ne 'index lock') {
        # A late Full from rediscovering the original root would invalidate the
        # *next* preview. Keep B parked behind A through one 3 s identity poll,
        # the 1.25 s maximum debounce and two 250 ms UI ticks before activating it.
        $null=Wait-TransferFrame "restored $Scenario while B stayed in the background" @('tab-0','tab-1','commit-0') ($clearTransfer+'problem') -TitlePart 'Main A' -Until {
            $probe.Clock.Elapsed.TotalMilliseconds-$restoredAt -ge 4750 -and
                (Read-TransferSession).library.spaces[0].selected -eq 0
        }
        $record.BackgroundMs=[int]($probe.Clock.Elapsed.TotalMilliseconds-$restoredAt)
        Test-CheckoutValue (Get-FileHash -LiteralPath "$linked\.git").Hash $markers.Original "$Scenario restored the original gitfile"
        Test-CheckoutValue (Get-TransferStamp 0 $linked) $stamp "$Scenario retained the linked checkout binding"
        Test-CheckoutValue (Get-CheckoutCount 'repository-open') $record.Opens "$Scenario never opened the background checkout"
    }
    Invoke-TransferClick 'tab-1'
    $null=Wait-TransferFrame 'reselected original source for refresh' @('tab-1','history') ($clearTransfer+'problem') -TitlePart 'Source B' -Until {
        (Read-TransferSession).library.spaces[0].selected -eq 1
    }
    Invoke-TransferClick 'history'
    $null=Wait-TransferFrame 'history visible before explicit F5' @('history-search','tab-1','history','commit-0') ($clearTransfer+'problem') -TitlePart 'Source B' -Until {
        $Scenario -ne 'replacement' -or ((Get-CheckoutCount 'repository-open') -gt $record.Opens -and
            (Get-CheckoutCount 'history-complete') -gt $record.Histories)
    }
    $record.BeforeF5=Get-CheckoutCount 'repository-open'
    $count=Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    $null=Wait-TransferFrame 'explicit F5 rechecked the restored source' @('tab-1','commit-0') ($clearTransfer+'problem') -TitlePart 'Source B' -Until {
        (Get-CheckoutCount 'repository-open') -gt $record.BeforeF5 -and (Get-CheckoutCount 'history-complete') -gt $count
    }
    $record.AfterF5=Get-CheckoutCount 'repository-open'
    Test-CheckoutValue (Get-TransferStamp 0 $linked) $stamp "$Scenario explicit refresh preserved the binding"
    Invoke-TransferClick 'tab-0'
    $null=Wait-TransferFrame 'main tree active before next scenario' @('tab-0','commit-0') $clearTransfer -TitlePart 'Main A' -Until {
        (Read-TransferSession).library.spaces[0].selected -eq 0
    }

    Open-TransferTab
}

function Test-ReviewSaved {
    $book=(Read-TransferSession).library
    $space=$book.spaces[1]
    return $book.current -eq 1 -and $space.selected -eq 0 -and $space.tabs.Count -eq 2 -and
        [IO.Path]::GetFullPath($space.tabs[0]) -ceq $repo -and [IO.Path]::GetFullPath($space.tabs[1]) -ceq $linked -and
        (Get-TransferStamp 1 $linked) -ceq $stamp
}

function Close-TransferOwner {
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
        throw 'Write-enabled fixture owner failed to exit.'
    }
    $report.MainExitCode=$probe.Child.ExitCode
    $probe.Dispose()
    if ($probe.Forced) { throw 'Forced exit of the original owner.' }
    $script:probe=[RevGroveProbe]::new()
    $script:layout=Join-Path $run 'readonly-layout.json'
    $script:events=Join-Path $run 'readonly-events.tsv'
    Test-CheckoutValue (Test-ReviewSaved) 'True' 'closed session selected main and retained linked fingerprint'
}

function Get-TransferDiscoveries {
    # Both titles and HEAD values intentionally match. Correlate Git trace2
    # start and def_repo by session ID to identify the actual checkout opened.
    $opens=@{}
    foreach ($line in [RevGroveProbe]::ReadRecords($restartTrace)) {
        $event=$line | ConvertFrom-Json -AsHashtable
        if ($event.event -ceq 'start' -and $event.argv -ccontains 'rev-parse' -and
            $event.argv -ccontains '--absolute-git-dir' -and $event.argv -ccontains '--git-common-dir') {
            $opens[$event.sid]=$true
        } elseif ($event.event -ceq 'def_repo' -and $opens.ContainsKey($event.sid)) {
            [IO.Path]::GetFullPath($event.worktree)
        }
    }
}

try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Transfer Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','transfer@example.invalid')
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','--allow-empty','-m','seed ancestor')
    [IO.File]::WriteAllText("$repo\file.txt",'base')
    $null=Invoke-CheckoutGit @('add','--','file.txt')
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','seed')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    $null=Invoke-CheckoutGit @('-C',$sample,'clone','-q','--no-local','--no-recurse-submodules','--branch','topic','--',$repo,$other)
    $markers=@{Original=(Get-FileHash -LiteralPath "$linked\.git").Hash;Other=(Get-FileHash -LiteralPath "$other\.git\config").Hash}
    $admin=[IO.Path]::GetFullPath((Invoke-CheckoutGit @('-C',$linked,'rev-parse','--absolute-git-dir')))
    if ([IO.Path]::GetDirectoryName($admin) -cne "$repo\.git\worktrees") {throw 'Unexpected private Git directory.'}
    [IO.File]::WriteAllText("$linked\file.txt",'stage')
    $null=Invoke-CheckoutGit @('-C',$linked,'add','--','file.txt')
    [IO.File]::WriteAllText("$linked\file.txt",'later worktree edit')
    $before=Get-TransferTreeState
    Test-OverviewReturn
    Test-CheckoutValue (Get-TransferTreeState) $before 'overview navigation preserved checkouts and indices'
    $src=@{name='Source';tabs=@($repo,$linked);fixed=@($repo);selected=1;repos=@(
        @{path=$repo;alias='Main A';verified_root=$true},
        @{path=$linked;alias='Source B';group='源组';verified_root=$true}
    )}
    $dst=@{name='Review';tabs=@($repo);fixed=@($repo);selected=0;repos=@(
        @{path=$repo;alias='同名检出';verified_root=$true},
        @{path=$linked;alias='同名检出';group='目标组';pinned=$true;bookmark=3;verified_root=$true}
    )}
    $duplicate=@{name='Already open';repos=@(@{path=$linked;verified_root=$true});tabs=@($linked);selected=0}
    $fresh=@{name='Empty on launch';start_empty=$true;repos=@();tabs=@();selected=0}
    @{schema=2;library=@{current=0;spaces=@($src,$dst,$duplicate,$fresh)}} | ConvertTo-Json -Depth 9 |
        Set-Content -LiteralPath $session -Encoding utf8NoBOM
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,'')
    $null=Wait-TransferFrame 'owner loaded linked checkout before opening composer' @('tab-1','local','commit-0') $clearTransfer -TitlePart 'Source B' -Until {
        (Get-CheckoutCount 'history-complete') -ge 1
    }
    Open-TransferComposer
    Send-TransferText 'commit-message' 'run-action' $draft
    Invoke-TransferClick 'commit-copy' 'commit-copy-ready' -Focused 'commit-message'
    Invoke-TransferClick 'commit-copy-save'
    Invoke-TransferClick 'commit-copy-confirm' 'commit-copy-changed'
    $null=Wait-TransferFrame 'synthetic reference copy only' @('commit-copy-finished','commit-copy-back') @('commit-copy-confirm','commit-copy-pending')
    Invoke-TransferClick 'commit-copy-back'
    Invoke-TransferClick 'cancel-action'
    Invoke-TransferClick 'tab-0' 'history-complete'
    $null=Wait-TransferFrame 'main checkout selected first' @('tab-0','tab-1','commit-0') $clearTransfer -TitlePart 'Main A'
    Invoke-TransferClick 'tab-0' -Secondary
    $null=Wait-TransferFrame 'pinned tab has no transfer or close command' @('tab-pin') @('tab-transfer','tab-close')
    Invoke-TransferClick 'tab-pin'
    $null=Wait-TransferFrame 'source tab was unpinned and the context menu closed' @('tab-0','tab-1') $clearTransfer -TitlePart 'Main A' -Until {
        (Read-TransferSession).library.spaces[0].fixed.Count -eq 0
    }
    $stamp = Get-TransferStamp 0 $linked
    Open-TransferTab
    Invoke-TransferClick 'transfer-space-2' -With 'transfer-selected-1'
    Test-TransferRejected 'transfer-preview' 'duplicate tab'
    Invoke-TransferClick 'transfer-space-3' -With 'transfer-selected-2','transfer-error'
    Invoke-TransferClick 'transfer-preview' 'tab-transfer-reviewed' -With 'transfer-selected-3' -Without 'transfer-error'
    $null=Wait-TransferFrame 'empty-on-launch policy disclosed' @('transfer-start-empty','transfer-confirm','transfer-cancel') @('transfer-preview','transfer-error')
    $cancelBefore=Get-CheckoutCount 'tab-transfer-cancelled'
    $probe.Key(27)
    Wait-TransferEvent 'tab-transfer-cancelled' $cancelBefore
    $null=Wait-TransferFrame 'Esc cancelled without changing workspace' @('tab-1','commit-0') $clearTransfer -TitlePart 'Main A'
    Open-TransferTab
    Review-TransferTab
    $original=(Get-FileHash -LiteralPath $session).Hash
    $lock=[IO.File]::Open("$run\data\session.lock",[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        Test-TransferRejected 'transfer-confirm' 'session lock'
        Test-CheckoutValue (Get-FileHash -LiteralPath $session).Hash $original 'no partial save on lock failure'
    } finally { $lock.Dispose() }

    Review-TransferTab
    $indexLock=Join-Path $admin 'index.lock'
    $marker=[IO.File]::Open($indexLock,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
    try { Test-TransferRejected 'transfer-confirm' 'new index lock' }
    finally {
        $marker.Dispose()
        [IO.File]::Move($indexLock,"$sample\retained-index-lock",$false)
    }
    Refresh-TransferSource 'index lock'
    Review-TransferTab
    Move-TransferFixture $linked $held
    try { Test-TransferRejected 'transfer-confirm' 'missing directory' }
    finally { Restore-TransferFixture }
    Refresh-TransferSource 'missing directory'
    Review-TransferTab
    Move-TransferFixture $linked $held
    try {
        Move-TransferFixture $other $linked
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'topic' 'stand-in branch name matches'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) (Invoke-CheckoutGit @('rev-parse','HEAD')) 'stand-in commit matches'
        Test-TransferRejected 'transfer-confirm' 'different checkout identity'
        # Exercise a sampled replacement even on fast machines. Only hold it
        # after the real refusal. B must reopen on selection after restoration.
        $rejectedAt=$probe.Clock.Elapsed.TotalMilliseconds
        $null=Wait-TransferFrame 'rejected replacement stayed inactive for a full watcher interval' @(
            'transfer-error','transfer-preview','transfer-cancel','tab-1','transfer-selected-1'
        ) @('transfer-confirm') -TitlePart 'Main A' -Until {
            $probe.Clock.Elapsed.TotalMilliseconds-$rejectedAt -ge 3500
        }
    } finally { Restore-TransferFixture }

    Refresh-TransferSource 'replacement'
    Review-TransferTab
    Invoke-TransferClick 'transfer-cancel' 'tab-transfer-cancelled'

    # Retire both live tabs into the draft bank, then resume only the main
    # checkout. The linked tab must remain dormant until after the transfer.
    Resume-TransferSpace 1
    $priorOpens=Get-CheckoutCount 'repository-open'
    Resume-TransferSpace 0
    $null=Wait-TransferFrame 'main checkout resumed with dormant linked tab' @('tab-1','commit-0') $clearTransfer -TitlePart 'Main A' -Until {
        (Read-TransferSession).library.spaces[0].selected -eq 0
    }
    $opens=Get-CheckoutCount 'repository-open'
    Test-CheckoutValue ($opens-$priorOpens) 1 'only the selected source checkout was loaded on return'
    Enter-TransferCommand $true
    Invoke-TransferClick 'transfer-space-3' -With 'transfer-selected-1'
    Invoke-TransferClick 'transfer-preview' 'tab-transfer-reviewed' -With 'transfer-selected-3' -Without 'transfer-error'
    $null=Wait-TransferFrame 'main checkout did not borrow its linked draft' @('transfer-confirm','transfer-start-empty') @('transfer-draft','transfer-preview')
    Invoke-TransferClick 'transfer-cancel' 'tab-transfer-cancelled'
    Open-TransferTab
    Review-TransferTab
    Invoke-TransferClick 'transfer-cancel' 'tab-transfer-cancelled'
    Open-TransferTab
    Review-TransferTab
    Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opens 'review and cancellation retained the banked draft without activating the tab'
    Invoke-TransferClick 'transfer-confirm' 'tab-transfer-complete'
    $null=Wait-TransferFrame 'only clicked background checkout closed' @('tab-0','commit-0') ($clearTransfer+'tab-1') -TitlePart 'Main A'
    Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opens 'background transfer preserved the active view'
    $saved=Read-TransferSession
    $book=$saved.library
    Test-CheckoutValue $book.current '0' 'remained in original space'
    Test-CheckoutValue $book.spaces[0].tabs.Count '1' 'only one tab left in source'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[0].tabs[0])) $repo 'kept active main checkout'
    Test-CheckoutValue $book.spaces[0].repos[1].alias 'Source B' 'original alias retained'
    Test-CheckoutValue $book.spaces[0].repos[1].group '源组' 'original group retained'
    Test-CheckoutValue $book.spaces[1].tabs.Count '2' 'one target tab appended'
    Test-CheckoutValue $book.spaces[1].selected '0' 'target selection retained'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[1].fixed[0])) $repo 'existing pinned tab retained'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[1].tabs[1])) $linked 'linked checkout moved, not its primary'
    Test-CheckoutValue $book.spaces[1].repos.Count '2' 'same-name catalog entries not merged or duplicated'
    Test-CheckoutValue $book.spaces[1].repos[1].alias '同名检出' 'existing destination alias retained'
    Test-CheckoutValue $book.spaces[1].repos[1].group '目标组' 'destination group retained'
    Test-CheckoutValue $book.spaces[1].repos[1].pinned 'True' 'destination favorite retained'
    Test-CheckoutValue $book.spaces[1].repos[1].bookmark '3' 'destination bookmark color retained'
    Test-CheckoutValue (Get-TransferStamp 1 $linked) $stamp 'binding carried to destination'
    $former=@($saved.tab_checkouts | Where-Object {
        $_.workspace -eq 0 -and [IO.Path]::GetFullPath($_.path) -ceq $linked
    })
    Test-CheckoutValue $former.Count '0' 'obsolete source fingerprint retired'
    Resume-TransferSpace 1
    Invoke-TransferClick 'tab-1' 'history-complete'
    Open-TransferComposer
    Invoke-TransferClick 'commit-copy' 'commit-copy-ready'
    $null=Wait-TransferFrame 'original in-memory draft matches its explicit encrypted reference' @('commit-copy-equal','commit-copy-back') @('commit-copy-fill','commit-copy-pending')
    Test-CheckoutValue (Get-CheckoutCount 'commit-copy-filled') '0' 'draft recovered without restoring the saved copy'
    Test-CheckoutValue (Get-CheckoutCount 'commit-copy-changed') '1' 'no implicit draft writes'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($session).Contains($draft)) 'False' 'draft absent from session'
    # Clear only our synthetic input, so the fixture closes without dropping
    # outstanding edits. Do not touch the clipboard or remove the saved copy.
    Invoke-TransferClick 'commit-copy-back'
    Invoke-TransferClick 'commit-message' -Secondary
    Invoke-TransferClick 'input-all'
    $null=Wait-TransferFrame 'selection returned to the draft editor' @('commit-message','commit-copy','run-action') @('input-all','commit-copy-back') -Focused 'commit-message'
    $probe.Key(8)
    Invoke-TransferClick 'commit-copy' 'commit-copy-ready' -Focused 'commit-message'
    $null=Wait-TransferFrame 'synthetic draft cleared with encrypted reference preserved' @('commit-copy-fill','commit-copy-back') @('commit-copy-equal','commit-copy-save','commit-copy-pending')
    Invoke-TransferClick 'commit-copy-back'
    Invoke-TransferClick 'cancel-action'

    # Explicitly leave Review on its first, pinned main checkout. A warm
    # selection has a deferred writer, so wait for the actual session bytes.
    Invoke-TransferClick 'tab-0'
    $null=Wait-TransferFrame 'Review saved main as selected with the transferred fingerprint' @('tab-0','commit-0') $clearTransfer -Until {Test-ReviewSaved}
    Resume-TransferSpace 0
    Enter-TransferCommand $true
    $probe.Key(35)
    $null=Wait-TransferFrame 'last destination selected before keyboard review' @('transfer-space-3','transfer-selected-3','transfer-preview') @('dismiss-palette','transfer-confirm','transfer-error')
    $reviewBefore=Get-CheckoutCount 'tab-transfer-reviewed'
    $probe.Key(13)
    Wait-TransferEvent 'tab-transfer-reviewed' $reviewBefore
    $null=Wait-TransferFrame 'keyboard selected last space and reached review' @('transfer-confirm','transfer-start-empty') @('transfer-preview','transfer-error')
    $completeBefore=Get-CheckoutCount 'tab-transfer-complete'
    $probe.Key(13)
    Wait-TransferEvent 'tab-transfer-complete' $completeBefore
    $null=Wait-TransferFrame 'keyboard moved final source tab and returned to overview' @('catalog-search','workspace-resume-1') ($clearTransfer+'tab-0') -Until {
        (Get-CheckoutCount 'tab-transfer-complete') -eq 2
    }
    $book=(Read-TransferSession).library
    Test-CheckoutValue $book.spaces[0].tabs.Count '0' 'last source tab removed'
    Test-CheckoutValue $book.spaces[0].repos.Count '2' 'source directory catalog unaffected'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[3].tabs[0])) $repo 'keyboard used active checkout'
    Test-CheckoutValue $book.spaces[3].repos[0].alias 'Main A' 'new target inherited source alias'
    Test-CheckoutValue $book.spaces[3].start_empty 'True' 'target startup policy preserved'
    $priorHistory=Get-CheckoutCount 'history-complete'
    Invoke-TransferClick 'workspace-resume-1' 'workspace-resumed'
    $null=Wait-TransferFrame 'target ready to reopen in readonly mode' @('tab-1','commit-0') ($clearTransfer+'catalog-search') -Until {
        (Get-CheckoutCount 'history-complete') -gt $priorHistory -and (Test-ReviewSaved)
    }
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'transfer never wrote to Git'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '0' 'transfer never attempted a Git write'
    Test-CheckoutValue (Get-TransferTreeState) $before 'checkouts, indices, refs and config unchanged'
    Close-TransferOwner
    $original=(Get-FileHash -LiteralPath $session).Hash
    $restartTrace=Join-Path $run 'readonly-git.jsonl'
    # No application process exists while the directory is substituted.
    Move-TransferFixture $linked $held
    try {
        Move-TransferFixture $other $linked
        $start=New-CheckoutProcess $exe
        $start.Environment['REVGROVE_DATA_DIR']="$run\data"
        $start.Environment['REVGROVE_UI_LAYOUT']=$layout
        $start.Environment['REVGROVE_TIMINGS']=$events
        $start.Environment['GIT_TRACE2_EVENT']=$restartTrace.Replace('\','/')
        $probe.Start($start,'',$true)
        $null=Wait-TransferFrame 'fresh readonly process opened the selected main checkout' @('window-mode','commit-0','tab-1') $clearTransfer -TitlePart '同名检出' -Until {
            (Get-CheckoutCount 'history-complete') -ge 1
        }
        $beforeActivation=@(Get-TransferDiscoveries)
        Test-CheckoutValue ($beforeActivation -join '|') $repo 'only the main repository discovered before first activation'
        Test-CheckoutValue (Get-CheckoutCount 'repository-open') '1' 'one startup open in the fresh process'
        Test-CheckoutValue (Get-CheckoutCount 'checkout-unavailable') '0' 'no refusal before the click'
        $complete=Get-CheckoutCount 'history-complete'
        Invoke-TransferClick 'tab-1' 'checkout-unavailable'
        $null=Wait-TransferFrame 'transferred identity rejects a replacement after restart' @('window-mode','tab-1','problem') ($clearTransfer+@('action-menu','commit-0'))
        $afterActivation=@(Get-TransferDiscoveries)
        Test-CheckoutValue ($afterActivation -join '|') "$repo|$linked" 'first linked discovery followed the click'
        Test-CheckoutValue (Get-CheckoutCount 'repository-open') '1' 'substitute never opened'
        Test-CheckoutValue (Get-CheckoutCount 'history-complete') $complete 'no substitute history loaded'
        Test-CheckoutValue (Get-CheckoutCount 'checkout-unavailable') '1' 'exactly one fresh refusal'
        Test-CheckoutValue (Get-TransferStamp 1 $linked) $stamp 'refusal retained the transferred fingerprint'
        $report.ColdRestart=@{Before=$beforeActivation;After=$afterActivation;Rejected=1}
    } finally { Restore-TransferFixture }
    $previous=Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    $null=Wait-TransferFrame 'original checkout recovered after F5' @('window-mode','tab-1','commit-0') ($clearTransfer+'problem') -Until {
        (Get-CheckoutCount 'history-complete') -gt $previous
    }
    Invoke-TransferClick 'tab-1' -Secondary
    $null=Wait-TransferFrame 'readonly tab cannot transfer' @('tab-close','tab-pin') @('tab-transfer')
    $probe.Key(27)
    $null=Wait-TransferFrame 'readonly tab menu closed' @('tab-1','commit-0') ($clearTransfer+'tab-close')
    Enter-TransferCommand $false
    Test-CheckoutValue (Get-FileHash -LiteralPath $session).Hash $original 'readonly window preserved shared session'
    Test-CheckoutValue (Get-TransferTreeState) $before 'readonly recovery did not modify any checkout'
    $report.Passed=$true
} catch {
    $report.Passed=$false
    $report.Failure=$_.Exception.Message
    $report.FixturesAtFailure=$locations.Clone()
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\failure.json" -Encoding utf8NoBOM
    throw
} finally {
    try { Stop-CheckoutWindow }
    catch {
        $report.Passed=$false
        $report.Forced=$probe.Forced
        $report.CleanupFailure=$_.Exception.Message
        $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
        if (!$report.Contains('Failure')) { throw }
        Write-Host "Window cleanup failed: $($_.Exception.Message)"
    }
}
if (!$report.Passed) { throw 'Workspace transfer did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for workspace tab transfer."
