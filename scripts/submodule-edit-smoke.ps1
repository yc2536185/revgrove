#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 70
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite submodule-edit -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

# Back is shared by the editor and the review. Close can also be visible
# during loading, and toolbar buttons remain painted behind every overlay.
$moduleViews=@{
    Closed=@()
    Menu=@('modules-open','lfs-open')
    Empty=@('modules-refresh','modules-close','module-add')
    List=@('modules-refresh','modules-close','module-add','module-row-0')
    Add=@('module-field-0','module-field-1','module-field-2','module-preview','modules-back')
    Edit=@('module-field-0','module-field-1','module-default','module-same','module-preview','modules-back')
    Review=@('modules-back','modules-confirm')
    Palette=@('palette-input','dismiss-palette')
    ReadOnly=@('modules-refresh','modules-close','module-row-0')
}
$moduleMarkers=@('modules-stop')+@($moduleViews.Values | ForEach-Object {$_} | Sort-Object -Unique)
$moduleWrites='module-add','module-init','module-edit','module-checkout','module-local','module-tracking','module-sync'

function Get-ModuleEditFrame([string]$View,[string]$Button='',[string]$Focus='',[int]$PreviousGap=0) {
    if (!$moduleViews.ContainsKey($View)) {throw "Unknown submodule view $View"}
    $show=$moduleViews[$View]
    $hide=@($moduleMarkers | Where-Object {$_ -notin $show})
    if ($View -eq 'Closed') {$show+='commit-0','refresh'}
    if ($View -eq 'ReadOnly') {$show+='module-open-child'; $hide+=$moduleWrites}
    if ($Button) {$show+=$Button}
    if (!$Focus) {$hide+='text-input-ready'}
    $sampled=@{Last=''}
    Wait-CheckoutCondition "submodule $View [$Button] focus [$Focus] after $($report.Clicks.Count) clicks" {
        $prior=$sampled.Last
        $sampled.Last=''
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if (!$frame.Count -or $null -eq $probe.WindowMs) {return $false}
        foreach ($key in $hide) {if ($frame.Contains($key)) {return $false}}
        $client=$probe.ClientSizeDips()
        $rects=[ordered]@{}
        foreach ($key in $show) {
            $b=$frame[$key]
            if (!$b -or $b.Count -ne 4 -or $b[2] -lt 4 -or $b[3] -lt 4 -or
                $b[0] -lt 0 -or $b[0] -ge $client[0] -or $b[1] -lt 0 -or $b[1] -ge $client[1]) {return $false}
            $rects[$key]=$b
        }
        if ($Focus) {
            $field=$rects[$Focus]
            $handler=$frame['text-input-ready']
            if (!$field -or !$handler -or $handler.Count -ne 4 -or $handler[2] -le 0 -or $handler[3] -le 0 -or
                2*[math]::Abs($handler[0]-$field[0]) -ge $field[2] -or
                2*[math]::Abs($handler[1]-$field[1]) -ge $field[3]) {return $false}
            $rects['text-input-ready']=$handler
        }
        if ($Button -eq 'palette-row-0' -and @($frame.Keys -cmatch '^palette-row-\d+$').Count -ne 1) {return $false}
        # The padded error replaces a plain message on rejected sync. A
        # later refresh removes it. Both transitions reuse every list ID.
        if ($PreviousGap -gt 0 -and ($rects['modules-close'][1] - $rects['module-row-0'][1]) -eq $PreviousGap) {return $false}
        $sampled.Last=$rects | ConvertTo-Json -Compress
        if ($prior -cne $sampled.Last) {return $false}
        $sampled.Controls=$rects
        return $true
    }
    return $sampled.Controls
}

function Invoke-ModuleEditStep([string]$View,[string]$Button,[string]$Event='',[string]$Focus='') {
    $controls=Get-ModuleEditFrame $View $Button $Focus
    $box=$controls[$Button]
    if ($Event) {
        $before=Get-CheckoutCount $Event
        $start=[RevGroveProbe]::ReadRecords($events).Count
    }
    if ($Button -eq 'modules-confirm') {$history=Get-CheckoutCount 'history-complete'}
    # Never send input from inside a poll. Use the exact validated snapshot.
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Button)
    if ($Event) {
        Wait-CheckoutCondition "$Button -> $Event" {
            # A different result (for example a second failed preview)
            # belongs to this one click. A later event cannot repair it.
            if ($Event -ne 'history-complete') {
                $first=[RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $start |
                    Where-Object {$_ -cmatch '\t(submodules-ready|modules-(preview-ready|failed|applied))$'} | Select-Object -First 1
                if (!$first) {return $false}
                $actual=($first -split '\t')[-1]
                if ($actual -cne $Event) {throw "$Button returned $actual, expected $Event. Inspect $run."}
            }
            (Get-CheckoutCount $Event) -gt $before
        }
        Test-CheckoutValue (Get-CheckoutCount $Event) ($before+1) "one $Event for $Button"
    }
    if ($Button -eq 'modules-confirm') {
        # Both rejected and accepted writes refresh the parent checkout.
        Wait-CheckoutCondition 'parent refreshed after submodule confirmation' {(Get-CheckoutCount 'history-complete') -gt $history}
    }
    if ($Event -eq 'modules-preview-ready') {$null=Get-ModuleEditFrame Review}
    if (($Button -eq 'module-sync' -and $Event -eq 'modules-failed') -or $Button -eq 'modules-refresh') {
        $gap=$controls['modules-close'][1] - $controls['module-row-0'][1]
        $null=Get-ModuleEditFrame List -PreviousGap $gap
    }
    if ($Button -eq 'modules-close') {$null=Get-ModuleEditFrame Closed}
}

function Send-ModuleEditText([string]$View,[int]$Index,[string]$Value) {
    $field="module-field-$Index"
    $null=Get-ModuleEditFrame $View -Focus $field
    Send-CheckoutFieldText $field 'module-preview' $Value
}

function Open-ModuleManager {
    Invoke-ModuleEditStep Closed 'action-menu'
    Invoke-ModuleEditStep Menu 'modules-open' 'submodules-ready'
}
function Approve-ModuleChange {
    $before = Get-CheckoutCount 'submodules-ready'
    Invoke-ModuleEditStep Review 'modules-confirm' 'modules-applied'
    Wait-CheckoutCondition 'module records reloaded' { (Get-CheckoutCount 'submodules-ready') -gt $before }
    $null=Get-ModuleEditFrame List
}
function Save-ModuleDeclaration([string] $Subject) {
    Invoke-ModuleEditStep List 'modules-close'
    $null = Invoke-CheckoutGit @('add','--','.gitmodules')
    $null = Invoke-CheckoutGit @('commit','--quiet','-m',$Subject)
    Invoke-ModuleEditStep Closed 'refresh' 'history-complete'
    Open-ModuleManager
}
function Get-Declaration([string] $Key) {
    return Invoke-CheckoutGit @('config','--file','.gitmodules','--get',"submodule.$relative.$Key")
}
function Test-ModuleProtocols([string] $Directory) {
    $keys=Invoke-CheckoutGit @('-C',$Directory,'config','--local','--name-only','--list')
    if ($keys -match '(?im)^protocol\.') { throw "Unexpected protocol setting in $Directory" }
    $report.Checks.Add('no new protocol permissions in ' + $Directory)
}
function Set-ModuleInputs {
    Invoke-ModuleEditStep List 'module-edit'
    Send-ModuleEditText Edit 0 $replacement
    Invoke-ModuleEditStep Edit 'module-default' -Focus 'module-field-0'
    Send-ModuleEditText Edit 1 'topic'
    Invoke-ModuleEditStep Edit 'module-preview' 'modules-preview-ready' -Focus 'module-field-1'
}
try {
    $source = Join-Path $sample 'source'
    $replacement = Join-Path $sample 'second.git'
    $relative = 'deps/中文 [1]'
    $dest = Join-Path $repo $relative
    $manifest = Join-Path $repo '.gitmodules'
    $index = Join-Path $repo '.git\index'
    $config = Join-Path $repo '.git\config'
    $null = New-Item -ItemType Directory -Path $source
    foreach ($rootDir in @($source,$repo)) {
        $null=Invoke-CheckoutGit @('-C',$rootDir,'init','--quiet','--template=','-b','main')
        $null=Invoke-CheckoutGit @('-C',$rootDir,'config','--local','user.name','Module Test')
        $null=Invoke-CheckoutGit @('-C',$rootDir,'config','--local','user.email','modules@example.invalid')
        [IO.File]::WriteAllText("$rootDir\tracked",'base')
        $null=Invoke-CheckoutGit @('-C',$rootDir,'add','--','tracked')
        $null=Invoke-CheckoutGit @('-C',$rootDir,'commit','--quiet','-m','initial')
    }
    $base=Invoke-CheckoutGit @('-C',$source,'rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('-C',$source,'switch','-q','-c','topic')
    [IO.File]::WriteAllText("$source\tracked",'new')
    $null=Invoke-CheckoutGit @('-C',$source,'commit','--quiet','-am','newer local tip')
    $tip=Invoke-CheckoutGit @('-C',$source,'rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('-C',$source,'switch','-q','main')
    $null=Invoke-CheckoutGit @('clone','--quiet','--bare','--no-local','--',$source,$replacement)
    $oldIndex=(Get-FileHash -LiteralPath $index).Hash
    $oldConfig=(Get-FileHash -LiteralPath $config).Hash
    Start-CheckoutWindow
    $probe.Resize(1330,960)
    Open-ModuleManager
    Invoke-ModuleEditStep Empty 'module-add'
    Send-ModuleEditText Add 0 'https://fixture:PRIVATE_TEST_ONLY@unused.invalid/never.git'
    Invoke-ModuleEditStep Add 'module-preview' 'modules-failed' -Focus 'module-field-0'
    Test-CheckoutValue (Get-FileHash -LiteralPath $config).Hash $oldConfig 'credential-bearing URL rejected without writing config'
    Test-CheckoutValue ([IO.File]::Exists($manifest)) 'False' 'bad URL left the manifest absent'
    # A rejected form keeps the same field IDs, but the shell owns focus
    # until we return to the empty inventory and open a fresh editor.
    Invoke-ModuleEditStep Add 'modules-back'
    Invoke-ModuleEditStep Empty 'module-add'
    Send-ModuleEditText Add 0 $source
    $probe.Key(9)
    Send-ModuleEditText Add 1 $relative
    $probe.Key(9)
    Send-ModuleEditText Add 2 'main'
    Invoke-ModuleEditStep Add 'module-preview' 'modules-preview-ready' -Focus 'module-field-2'
    Test-CheckoutValue ([IO.Directory]::Exists($dest)) 'False' 'preview did not clone or create a directory'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $oldIndex 'add preview did not stage'
    # Only the synthetic parent config is changed. The inherited fixture
    # allowlist is explicitly file-only; the app must still honor this deny.
    $null=Invoke-CheckoutGit @('config','--local','protocol.file.allow','never')
    Invoke-ModuleEditStep Review 'modules-confirm' 'modules-failed'
    Test-CheckoutValue ([IO.Directory]::Exists($dest)) 'False' 'changed policy rejected before cloning'
    Invoke-ModuleEditStep Add 'module-preview' 'modules-failed'
    Test-CheckoutValue (Invoke-CheckoutGit @('config','--local','protocol.file.allow')) 'never' 'explicit deny preserved'
    $null=Invoke-CheckoutGit @('config','--local','--unset','protocol.file.allow')
    Invoke-ModuleEditStep Add 'module-preview' 'modules-preview-ready'
    Approve-ModuleChange
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',":$relative")) $base 'added gitlink matches reviewed source'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$dest,'rev-parse','HEAD')) $base 'checked out exact main tip'
    Test-CheckoutValue (Get-Declaration 'branch') 'main' 'initial tracking branch'
    Test-CheckoutValue ([IO.Path]::GetFullPath((Get-Declaration 'url'))) $source 'initial source'
    Test-CheckoutValue (Invoke-CheckoutGit @('diff','--name-only')) '' 'native registration fully staged'
    Test-ModuleProtocols $repo
    Test-ModuleProtocols $dest
    Save-ModuleDeclaration 'register child'

    Set-ModuleInputs
    $prior=(Get-FileHash -LiteralPath $index).Hash
    [IO.File]::AppendAllText($manifest,'# external editor comment' + [char]10)
    $edited=(Get-FileHash -LiteralPath $manifest).Hash
    Invoke-ModuleEditStep Review 'modules-confirm' 'modules-failed'
    Test-CheckoutValue (Get-FileHash -LiteralPath $manifest).Hash $edited 'external manifest edit retained byte for byte'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $prior 'stale declaration did not stage'
    Invoke-ModuleEditStep Edit 'modules-back'
    Save-ModuleDeclaration 'keep user comment'
    Set-ModuleInputs
    $prior=(Get-FileHash -LiteralPath $index).Hash
    Approve-ModuleChange
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $prior 'only edited working manifest'
    Test-CheckoutValue (Get-Declaration 'branch') 'topic' 'tracking branch revised'
    Test-CheckoutValue ([IO.Path]::GetFullPath((Get-Declaration 'url'))) $replacement 'source revised'
    Test-CheckoutValue ([IO.File]::ReadAllText($manifest).Contains('# external editor comment')) 'True' 'preserved user comment'
    Test-CheckoutValue ([IO.Path]::GetFullPath((Invoke-CheckoutGit @('config','--local',"submodule.$relative.url")))) $source 'local registration was not automatically synced'
    Test-CheckoutValue ([IO.Path]::GetFullPath((Invoke-CheckoutGit @('-C',$dest,'remote','get-url','origin')))) $source 'child origin not automatically synced'
    Invoke-ModuleEditStep List 'module-sync' 'modules-failed'
    Save-ModuleDeclaration 'reviewed URL and branch'
    Invoke-ModuleEditStep List 'module-sync' 'modules-preview-ready'
    Approve-ModuleChange
    Test-CheckoutValue ([IO.Path]::GetFullPath((Invoke-CheckoutGit @('-C',$dest,'remote','get-url','origin')))) $replacement 'separately confirmed sync'
    Invoke-ModuleEditStep List 'module-tracking' 'modules-preview-ready'
    $null=Invoke-CheckoutGit @('-C',$dest,'update-ref','refs/remotes/origin/topic',$base,$tip)
    Invoke-ModuleEditStep Review 'modules-confirm' 'modules-failed'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$dest,'rev-parse','HEAD')) $base 'moved local remote-tracking ref rejected'
    $null=Invoke-CheckoutGit @('-C',$dest,'update-ref','refs/remotes/origin/topic',$tip,$base)
    Invoke-ModuleEditStep List 'modules-refresh' 'submodules-ready'
    Invoke-ModuleEditStep List 'module-tracking' 'modules-preview-ready'
    Approve-ModuleChange
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$dest,'rev-parse','HEAD')) $tip 'local tracking update reached the cached tip'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$dest,'branch','--show-current')) '' 'tracking update detached HEAD'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',":$relative")) $base 'parent gitlink stayed pinned'
    Invoke-ModuleEditStep List 'module-local' 'modules-preview-ready'
    Approve-ModuleChange
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$dest,'rev-parse','HEAD')) $base 'local update returned to pinned commit'
    Invoke-ModuleEditStep List 'module-edit'
    Invoke-ModuleEditStep Edit 'module-default' -Focus 'module-field-0'
    Invoke-ModuleEditStep Edit 'module-preview' 'modules-preview-ready' -Focus 'module-field-1'
    Approve-ModuleChange
    $keys=Invoke-CheckoutGit @('config','--file','.gitmodules','--name-only','--list')
    Test-CheckoutValue ($keys.Contains("submodule.$relative.branch")) 'False' 'default branch removed the override'
    Test-CheckoutValue (Invoke-CheckoutGit @('diff','--cached','--name-only')) '' 'no implicit gitlink or manifest staging'
    Test-ModuleProtocols $repo
    Test-ModuleProtocols $dest
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($events).Contains('PRIVATE_TEST_ONLY')) 'False' 'no credentials in module telemetry'
    Test-CheckoutValue (Get-CheckoutCount 'modules-applied') '6' 'only six accepted operations wrote'
    Test-CheckoutValue (Get-CheckoutCount 'modules-failed') '6' 'only the six expected refusals'
    Test-CheckoutValue (Get-CheckoutCount 'modules-preview-ready') '9' 'each reviewed plan was prepared once'
    Invoke-ModuleEditStep List 'modules-close'
    $manifestHash=(Get-FileHash -LiteralPath $manifest).Hash
    Restart-CheckoutReadOnly
    Invoke-ModuleEditStep Closed 'palette'
    $null=Get-ModuleEditFrame Palette -Focus 'palette-input'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>子模块'
    $null=Get-ModuleEditFrame Palette 'palette-row-0' -Focus 'palette-input'
    $before=Get-CheckoutCount 'submodules-ready'
    $probe.Key(13)
    Wait-CheckoutCondition 'read-only inventory loaded' {(Get-CheckoutCount 'submodules-ready') -gt $before}
    $null=Get-ModuleEditFrame ReadOnly
    Test-CheckoutValue (Get-CheckoutCount 'modules-applied') '0' 'read-only inventory performed no writes'
    Test-CheckoutValue (Get-FileHash -LiteralPath $manifest).Hash $manifestHash 'read-only inspection preserved bytes'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Module window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks for reviewed add, URL, branch, sync and local updates."
