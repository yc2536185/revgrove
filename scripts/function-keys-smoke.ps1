#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)
# Use ordinary WM_KEYDOWN/UP on the application's private HWND. No keyboard
# hooks, system-level shortcut registration, user profiles or clipboard.
. "$PSScriptRoot\checkout-probe.ps1" -Suite function-keys -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='FunctionKeys'
$profile=Join-Path $run 'data\session.json'
$report.Windows=[Collections.Generic.List[string]]::new()
$report.Forced=$false

function Wait-FunctionView([string[]]$Present,[string[]]$Absent=@(),[string]$Focus=''){
    $state=@{Last=''}
    Wait-CheckoutCondition "function frame $($Present -join ',') step $($report.Checks.Count)" {
        $prev=$state.Last
        $state.Last=''
        if (!(Test-Path -LiteralPath $layout)){return $false}
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        foreach($n in $Absent){if($v.Contains($n)){return $false}}
        $rows=[ordered]@{}
        foreach($n in $Present){
            $b=$v[$n]
            if(!$b -or $b.Count -ne 4 -or $b[2] -lt 5 -or $b[3] -lt 5){return $false}
            $rows[$n]=$b
        }
        if ($Focus) {
            $target=$v[$Focus]
            $handler=$v['text-input-ready']
            if(!$target -or !$handler -or $handler[2] -le 0 -or $handler[3] -le 0 -or
                2*[Math]::Abs($handler[0]-$target[0]) -ge $target[2] -or
                2*[Math]::Abs($handler[1]-$target[1]) -ge $target[3]) {return $false}
            $rows.handler=$handler
        }
        $state.Last=$rows|ConvertTo-Json -Compress
        $prev -ceq $state.Last
    }
}
function Start-FunctionView([string]$Round,[bool]$ReadOnly){
    $script:layout="$run\layout-$Round.json"
    $script:events="$run\events-$Round.tsv"
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $report.Windows.Add($Round)
    $probe.Start($start,$repo,$ReadOnly)
    Wait-CheckoutCondition "initial history $Round" { (Get-CheckoutCount 'history-complete') -gt 0 }
    $probe.Resize([int](1300*$probe.PixelScale()),[int](880*$probe.PixelScale()))
    Wait-FunctionView 'commit-0','preferences','history-search','palette' 'prefs-close','close-hub'
}
function Finish-FunctionView([switch]$Final) {
    try {
        if ($null -ne $probe.Child) {
            $exit=Close-CheckoutPhase $report.Windows[-1]
            if ($Final) { $report.ExitCode=$exit }
        }
    } finally {
        $probe.Dispose()
        $report.Forced=$report.Forced -or $probe.Forced
        if ($report.Forced) { $report.Passed=$false }
        if (!$Final) { $script:probe=[RevGroveProbe]::new() }
    }
    if (!$Final) { Test-CheckoutValue $report.Forced $false 'clean exit between sessions' }
}
function Open-FunctionSettings {
    Invoke-CheckoutClick 'preferences'
    Wait-FunctionView 'shortcut-page','prefs-close'
    Invoke-CheckoutClick 'shortcut-page'
    Wait-FunctionView 'fn-slot-0','fn-slot-5','keys-sourcegit','mouse-tabs' 'fn-apply'
}
function Close-FunctionSettings {
    Invoke-CheckoutClick 'prefs-close'
    Wait-FunctionView 'commit-0','preferences' 'prefs-close','fn-slot-0','fn-apply','text-input-ready'
}
function Test-TreeKey {
    $count=Get-CheckoutCount 'function-key-dispatched'
    $ready=Get-CheckoutCount 'trees-ready'
    $probe.Key(113)
    Wait-CheckoutCondition 'F2 opened worktrees' { (Get-CheckoutCount 'trees-ready') -gt $ready }
    Wait-FunctionView 'hub-row-0','close-hub' 'fn-apply'
    Test-CheckoutValue (Get-CheckoutCount 'function-key-dispatched') ($count+1) 'one invocation from F2'
    $probe.Key(113)
    Wait-FunctionView 'close-hub','hub-row-0'
    Test-CheckoutValue (Get-CheckoutCount 'function-key-dispatched') ($count+1) 'manager has priority over F2'
    Invoke-CheckoutClick 'close-hub'
    Wait-FunctionView 'preferences','commit-0' 'close-hub','text-input-ready'
}
function Read-FunctionBindings {
    $choices=([RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable).choices
    if($choices.Contains('function_keys')){return $choices.function_keys}
    return @{}
}
function Get-FunctionGitState {
    @((Invoke-CheckoutGit @('rev-parse','HEAD')),
      (Invoke-CheckoutGit @('show-ref')),
      (Invoke-CheckoutGit @('worktree','list','--porcelain')),
      (Get-FileHash -LiteralPath "$repo\.git\index").Hash,
      (Get-FileHash -LiteralPath "$repo\seed.txt").Hash) -join '|'
}
try {
    $null=Invoke-CheckoutGit @('init','--template=','-b','main','-q')
    [IO.File]::WriteAllText("$repo\seed.txt",'one')
    $null=Invoke-CheckoutGit @('add','--','seed.txt')
    $null=Invoke-CheckoutGit @('-c','user.name=Local','-c','user.email=test@example.invalid','commit','--no-gpg-sign','-qm','seed')
    $before=Get-FunctionGitState
    Start-FunctionView 'session' $false
    $probe.Key(113)
    Wait-FunctionView 'commit-0','history-search' 'close-hub'
    Test-CheckoutValue (Get-CheckoutCount 'function-key-dispatched') 0 'no default F2'
    Open-FunctionSettings
    $probe.Key(113)
    Wait-FunctionView 'fn-selected-0','fn-choice-6','fn-apply','fn-cancel' 'fn-slot-0'
    $probe.Key(40)
    Wait-FunctionView 'fn-selected-2','fn-apply' 'fn-selected-0'
    Invoke-CheckoutClick 'fn-choice-6'
    Wait-FunctionView 'fn-selected-6','fn-apply' 'fn-selected-2'
    $probe.Key(13)
    Wait-CheckoutCondition 'new binding was published' {(Get-CheckoutCount 'function-key-changed') -eq 1}
    Wait-FunctionView 'fn-slot-1','keys-sourcegit' 'fn-apply'
    Test-CheckoutValue (Read-FunctionBindings).F2 'worktrees' 'saved action code'
    Invoke-CheckoutClick 'fn-slot-1'
    Wait-FunctionView 'fn-selected-0','fn-choice-6'
    Invoke-CheckoutClick 'fn-choice-6'
    Wait-FunctionView 'fn-selected-6','fn-cancel' 'fn-apply'
    $probe.Key(13)
    Wait-FunctionView 'fn-selected-6','fn-cancel' 'fn-apply','fn-slot-1'
    $probe.Key(27)
    Wait-FunctionView 'keys-sourcegit','fn-slot-1' 'fn-cancel'
    Test-CheckoutValue (Read-FunctionBindings).Count 1 'already used action need not be reassigned'
    Invoke-CheckoutClick 'keys-sourcegit'
    Wait-CheckoutCondition 'old layout selectable with F2' {
        ([RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable).choices.classic_keys
    }
    Close-FunctionSettings
    Test-TreeKey
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>F2'
    Wait-FunctionView 'palette-row-0','dismiss-palette' 'palette-row-1' 'palette-input'
    $prior=Get-CheckoutCount 'trees-ready'
    $probe.Key(13)
    Wait-CheckoutCondition 'the sole >F2 palette result opens the worktree manager' { (Get-CheckoutCount 'trees-ready') -gt $prior }
    Wait-FunctionView 'hub-row-0','close-hub' 'dismiss-palette','palette-input'
    Test-CheckoutValue (Get-CheckoutCount 'trees-ready') ($prior+1) 'exactly one tree lookup from this palette activation'
    Invoke-CheckoutClick 'close-hub'
    Wait-FunctionView 'history-search','commit-0' 'dismiss-palette','close-hub'
    Invoke-CheckoutClick 'history-search'
    Wait-FunctionView 'history-search','commit-0' 'close-hub' 'history-search'
    $probe.Key(113)
    Wait-FunctionView 'history-search','commit-0' 'close-hub' 'history-search'
    Test-CheckoutValue (Get-CheckoutCount 'function-key-dispatched') 1 'focus kept the key in the entry'
    $probe.Key(27)
    Wait-FunctionView 'preferences' 'text-input-ready'
    Finish-FunctionView
    $stored=(Get-FileHash -LiteralPath $profile).Hash
    Start-FunctionView 'readonly' $true
    Test-TreeKey
    Open-FunctionSettings
    Invoke-CheckoutClick 'fn-slot-0'
    Wait-FunctionView 'fn-apply','fn-selected-6'
    $probe.Key(46)
    Wait-FunctionView 'fn-apply','fn-selected-0'
    Invoke-CheckoutStep 'fn-apply' 'function-key-changed'
    Wait-FunctionView 'fn-slot-0' 'fn-cancel'
    Close-FunctionSettings
    $probe.Key(113)
    Wait-FunctionView 'commit-0' 'close-hub'
    Test-CheckoutValue (Get-CheckoutCount 'function-key-dispatched') 1 'temporary binding removed'
    Finish-FunctionView
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $stored 'read-only changes did not reach session'
    Start-FunctionView 'retry' $false
    Test-TreeKey
    Open-FunctionSettings
    $probe.Key(113)
    Wait-FunctionView 'fn-apply','fn-selected-6'
    Invoke-CheckoutClick 'fn-choice-0'
    Wait-FunctionView 'fn-apply','fn-selected-0'
    $unchanged=(Get-FileHash $profile).Hash
    $hold=[IO.File]::Open([IO.Path]::ChangeExtension($profile,'lock'),[IO.FileMode]::OpenOrCreate,
        [IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        Invoke-CheckoutStep 'fn-apply' 'function-key-save-failed'
        Wait-FunctionView 'fn-apply','fn-selected-0' 'fn-slot-0'
        Test-CheckoutValue (Get-FileHash $profile).Hash $unchanged 'locked settings preserved'
        Test-CheckoutValue (Get-CheckoutCount 'function-key-changed') 0 'no success on lock failure'
    } finally {$hold.Dispose()}
    # Cancel the failed edit to verify rollback in memory too.
    Invoke-CheckoutClick 'fn-cancel'
    Wait-FunctionView 'fn-slot-0' 'fn-cancel'
    Close-FunctionSettings
    Test-TreeKey
    Open-FunctionSettings
    Invoke-CheckoutClick 'fn-slot-0'
    Wait-FunctionView 'fn-selected-6','fn-choice-0'
    Invoke-CheckoutClick 'fn-choice-0'
    Wait-FunctionView 'fn-selected-0','fn-apply'
    Invoke-CheckoutStep 'fn-apply' 'function-key-changed'
    Wait-FunctionView 'fn-slot-0' 'fn-apply'
    Test-CheckoutValue (Read-FunctionBindings).Count 0 'clearing last binding removes saved object'
    Close-FunctionSettings
    Test-CheckoutValue (Get-FunctionGitState) $before 'unchanged HEAD, index, refs, worktrees and file'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try { Finish-FunctionView -Final }
    finally {
        if ($report.ExitCode -ne 0 -or $report.Windows.Count -ne 3 -or
            !$report.Contains('Closures') -or $report.Closures.Count -ne 3) { $report.Passed=$false }
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if (!$report.Passed){throw 'Function key checks failed'}
Write-Host "PASS FunctionKeys $($report.Checks.Count) checks, $($report.Clicks.Count) controls, three private windows."
