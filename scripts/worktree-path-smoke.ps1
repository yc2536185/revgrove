#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite worktree-path -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

$session = Join-Path $run 'data\session.json'
$parent = Join-Path $sample '异地 目录'
$active = Join-Path $parent '当前工作树'
$target = Join-Path $parent '并列分支'
$absolute = Join-Path $sample '手动 分支'
$blocked = Join-Path $parent 'blocked'

# Cancel is present while editing, loading and reviewing. The underlying
# add-worktree also stays in the layout while the modal occludes it.
function Get-TreePathControls {
    param(
        [ValidateSet('Closed','Blank','Invalid','New','Local','Detached','Ready','Retry')]
        [string]$Stage,
        [string]$Focus='',
        [int]$ErrorAfter=0,
        [int]$TabIndex=-1
    )
    $editor=@('plan-field-0','plan-preview','source-new','source-local','source-detached')
    $hints=@('tree-target-hint','tree-target-invalid','tree-target')
    $extra=@('plan-field-1','plan-field-2','tree-branch-from-folder','show-branches')
    $review=@('plan-back','plan-confirm','plan-retry')
    $show=@('plan-cancel')
    $hide=@()
    if ($Stage -eq 'Closed') {
        $hide=$show+$editor+$extra+$hints+$review
        $show=@('add-worktree','commit-0')
        if ($TabIndex -ge 0) {$show+="tab-$TabIndex"}
    } elseif ($Stage -in 'Ready','Retry') {
        $show+='plan-back'
        $hide=$editor+$extra+$hints
        if ($Stage -eq 'Ready') {
            $show+='plan-confirm'
            $hide+='plan-retry'
        } else {
            $show+='plan-retry'
            $hide+='plan-confirm'
        }
    } else {
        $hint=switch ($Stage) {
            'Blank' {'tree-target-hint'}
            'Invalid' {'tree-target-invalid'}
            default {'tree-target'}
        }
        $show+=$editor+$hint
        if ($Stage -ne 'Detached') {
            $show+='plan-field-1'
            $show+=if ($Stage -eq 'Local') {'show-branches'} else {'tree-branch-from-folder'}
        }
        $hide=$review+@($extra+$hints | Where-Object {$_ -notin $show})
    }
    if (!$Focus) {$hide+='text-input-ready'}
    $sampled=@{Last=''}
    Wait-CheckoutCondition "worktree $Stage focus [$Focus] after $($report.Clicks.Count) clicks" {
        $previous=$sampled.Last
        $sampled.Last=''
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($name in $hide) {if ($frame.Contains($name)) {return $false}}
        $boxes=[ordered]@{}
        foreach ($name in $show) {
            $box=$frame[$name]
            if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4) {return $false}
            $boxes[$name]=$box
        }
        if ($Focus) {
            $field=$boxes[$Focus]
            $inputBox=$frame['text-input-ready']
            if (!$field -or !$inputBox -or $inputBox.Count -ne 4 -or $inputBox[2] -le 0 -or $inputBox[3] -le 0 -or
                2*[math]::Abs($field[0]-$inputBox[0]) -ge $field[2] -or
                2*[math]::Abs($field[1]-$inputBox[1]) -ge $field[3]) {return $false}
            $boxes['text-input-ready']=$inputBox
        }
        # The error block has no probe ID. It increases the distance from
        # the last field to the footer even if the whole dialog recenters.
        if ($ErrorAfter -gt 0 -and ($boxes['plan-preview'][1] - $boxes['plan-field-1'][1]) -le $ErrorAfter) {return $false}
        $sampled.Last=$boxes | ConvertTo-Json -Compress
        if ($previous -cne $sampled.Last) {return $false}
        $sampled.Controls=$boxes
        return $true
    }
    return $sampled.Controls
}

function Invoke-TreePathClick([Collections.IDictionary]$Controls,[string]$Button,[string]$Event='') {
    $box=$Controls[$Button]
    if (!$box) {throw "Control $Button was not in the verified worktree frame"}
    if ($Event) {$prior=Get-CheckoutCount $Event}
    # Use the exact checked frame. Neither sending input nor submitting a
    # plan belongs in a polling loop, even if the app responds slowly.
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Button)
    if ($Event) {
        Wait-CheckoutCondition "$Button -> $Event" {(Get-CheckoutCount $Event) -gt $prior}
        Test-CheckoutValue (Get-CheckoutCount $Event) ($prior+1) "one $Event for $Button"
    }
}

function Enter-TreePath([string] $Text, [switch] $Invalid) {
    Invoke-TreePathClick (Get-TreePathControls Closed) 'add-worktree'
    $null=Get-TreePathControls Blank 'plan-field-0'
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' $Text
    $stage=if ($Invalid) {'Invalid'} else {'New'}
    $null=Get-TreePathControls $stage 'plan-field-0'
}

function Request-TreePreview([switch]$Reject,[switch]$Invalid,[string]$Branch='') {
    $stage=if ($Invalid) {'Invalid'} else {'New'}
    $focus='plan-field-0'
    if ($Branch) {
        $probe.Key(9)
        $focus='plan-field-1'
        Send-CheckoutFieldText $focus 'plan-preview' $Branch
    }
    $gap=0
    if (!$Invalid) {
        $form=Get-TreePathControls $stage $focus
        if ($Branch) {
            $gap=$form['plan-preview'][1] - $form['plan-field-1'][1]
            Invoke-TreePathClick $form 'tree-branch-from-folder' 'tree-folder-rejected'
        } else {
            Invoke-TreePathClick $form 'tree-branch-from-folder' 'tree-folder-filled'
        }
    }
    $edit=Get-TreePathControls $stage 'plan-field-1' -ErrorAfter $gap
    if ($Reject) {
        $gap=$edit['plan-preview'][1] - $edit['plan-field-1'][1]
        Invoke-TreePathClick $edit 'plan-preview' 'plan-rejected'
        $null=Get-TreePathControls $stage -ErrorAfter $gap
    } else {
        Invoke-TreePathClick $edit 'plan-preview' 'plan-ready'
        $null=Get-TreePathControls Ready
    }
}

function Close-TreePlan([string]$Stage) {
    $prior=Get-CheckoutCount 'plan-confirmed'
    Invoke-TreePathClick (Get-TreePathControls $Stage) 'plan-cancel'
    $null=Get-TreePathControls Closed
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') $prior "dismissed $Stage without confirming"
}

function Confirm-TreePlan([string]$Expect='write-ok') {
    $before=Get-CheckoutCount 'history-complete'
    $submitted=Get-CheckoutCount 'plan-confirmed'
    Invoke-TreePathClick (Get-TreePathControls Ready) 'plan-confirm' $Expect
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') ($submitted+1) 'one explicit worktree confirmation'
    Wait-CheckoutCondition 'checkout refreshed after operation' {(Get-CheckoutCount 'history-complete') -gt $before}
}

function Confirm-TreeLocation([string] $Path, [string] $Branch, [int] $Index) {
    $opens = Get-CheckoutCount 'repository-open'
    Confirm-TreePlan
    # The source refresh can complete after the new checkout is opened.
    # Read recency only once both replies have been processed by the app.
    Wait-CheckoutCondition 'source refresh and new checkout both opened' {
        (Get-CheckoutCount 'repository-open') -ge ($opens + 2)
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$Path,'branch','--show-current')) $Branch 'branch chosen in the form'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$Path,'rev-parse','HEAD')) $tip 'commit from the selected checkout'
    Test-CheckoutValue ([IO.File]::ReadAllText("$Path\seed.txt")) 'active' 'only committed content was copied'
    $trees = (Invoke-CheckoutGit @('worktree','list','--porcelain')) -split '\r?\n'
    $matchesPath = @($trees | Where-Object { $_.StartsWith('worktree ') -and [IO.Path]::GetFullPath($_.Substring(9)) -ceq $Path })
    Test-CheckoutValue $matchesPath.Count '1' 'exact absolute location registered once'
    Wait-CheckoutCondition 'new tab selected in the saved workspace' {
        $book = ([RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable).library.spaces[0]
        $book.selected -eq $Index
    }
    $null=Get-TreePathControls Closed -TabIndex $Index
    $state = [RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable
    $space = $state.library.spaces[0]
    Test-CheckoutValue $space.selected $Index 'new tab remains selected after paint'
    Test-CheckoutValue $state.recent.Count ($Index + 1) 'one recent entry for each visited checkout'
    $matchesPath = @($space.repos | Where-Object { [IO.Path]::GetFullPath($_.path) -ceq $Path })
    Test-CheckoutValue $matchesPath.Count '1' 'one catalog item for the new worktree'
    foreach ($stored in $matchesPath[0].path,$space.tabs[$space.selected],$state.recent[0]) {
        Test-CheckoutValue ([IO.Path]::IsPathFullyQualified($stored)) 'True' 'fully qualified stored location'
        Test-CheckoutValue ($stored -match '(^|[\\/])\.\.?([\\/]|$)') 'False' 'no unresolved dot segments in session'
        Test-CheckoutValue ([IO.Path]::GetFullPath($stored)) $Path 'session matches the accepted destination'
    }
}

try {
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Tree Path Test')
    $null = Invoke-CheckoutGit @('config','--local','user.email','tree-path@example.invalid')
    [IO.File]::WriteAllText("$repo\seed.txt",'main')
    $null = Invoke-CheckoutGit @('add','--','seed.txt')
    $null = Invoke-CheckoutGit @('commit','-q','-m','seed')
    $base = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('worktree','add','-q','-b','active','--',$active,'HEAD')
    [IO.File]::WriteAllText("$active\seed.txt",'active')
    $null = Invoke-CheckoutGit @('-C',$active,'commit','-q','-am','linked only')
    $tip = Invoke-CheckoutGit @('-C',$active,'rev-parse','HEAD')
    [IO.File]::WriteAllText("$active\seed.txt",'keep this edit')
    $space = @{name='Paths';repos=@(@{path=$active;verified_root=$true});tabs=@($active);selected=0}
    @{schema=2;choices=@{open_added=$true};library=@{current=0;spaces=@($space)}} | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath $session -Encoding utf8NoBOM

    # The probe's process CWD is $repo. The selected root has a different
    # parent, HEAD and private index, so a misdirected operation is observable.
    Start-CheckoutWindow ''
    foreach ($bad in 'C:topic','\topic','child:stream','.git\..\shadow') {
        Enter-TreePath $bad -Invalid
        Request-TreePreview -Reject -Invalid -Branch 'must-not-create'
        Close-TreePlan Invalid
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','must-not-create')) '' 'ambiguous locations made no branch'

    Enter-TreePath '..\main'
    Request-TreePreview -Reject
    Test-CheckoutValue ([IO.Directory]::Exists("$parent\main")) 'False' 'existing branch rejected without creating a directory'
    Close-TreePlan New

    Enter-TreePath '..\取消预览'
    Invoke-TreePathClick (Get-TreePathControls New 'plan-field-0') 'source-local'
    Invoke-TreePathClick (Get-TreePathControls Local 'plan-field-0') 'source-detached'
    Invoke-TreePathClick (Get-TreePathControls Detached 'plan-field-0') 'source-new'
    Request-TreePreview
    Close-TreePlan Ready
    Test-CheckoutValue ([IO.Directory]::Exists("$parent\取消预览")) 'False' 'cancel created no worktree'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','取消预览')) '' 'cancel made no branch'

    Enter-TreePath '..\blocked'
    Request-TreePreview
    Test-CheckoutValue ([IO.Directory]::Exists($blocked)) 'False' 'preview made no directories'
    $null = New-Item -ItemType Directory -Path $blocked
    [IO.File]::WriteAllText("$blocked\keep.txt",'preserve')
    Confirm-TreePlan 'write-error'
    Test-CheckoutValue ([IO.File]::ReadAllText("$blocked\keep.txt")) 'preserve' 'late file protected'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','blocked')) '' 'late collision did not create a branch'
    Close-TreePlan Retry

    Enter-TreePath '"..\.\并列分支"'
    Request-TreePreview
    Test-CheckoutValue ([IO.Directory]::Exists($target)) 'False' 'sibling not created before confirmation'
    Confirm-TreeLocation $target '并列分支' 1
    Test-CheckoutValue ([IO.Directory]::Exists("$sample\并列分支")) 'False' 'process working directory never used as the base'

    Enter-TreePath ('"'+$absolute+'"')
    Request-TreePreview -Branch 'literal/人工'
    Confirm-TreeLocation $absolute 'literal/人工' 2
    Test-CheckoutValue ([IO.File]::ReadAllText("$active\seed.txt")) 'keep this edit' 'original uncommitted edit preserved'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $base 'primary checkout unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'plan-rejected') '5' 'all four ambiguous paths and the existing branch rejected'
    Test-CheckoutValue (Get-CheckoutCount 'plan-ready') '4' 'cancelled, blocked and two successful previews'
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') '3' 'only the blocked and two successful plans submitted'
    Test-CheckoutValue (Get-CheckoutCount 'tree-folder-filled') '4' 'each branch name suggestion applied once'
    Test-CheckoutValue (Get-CheckoutCount 'tree-folder-rejected') '1' 'manual branch name preserved once'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '2' 'two explicitly confirmed additions'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '1' 'only the expected stale destination blocked execution'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Worktree path scenario did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for worktree paths and branch names."
