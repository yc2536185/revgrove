#Requires -Version 7.2
# Windows reference for the checkout benchmark. See reference-checkout.md.
using namespace System.Windows.Automation
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Repository,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [Parameter(Mandatory)][string]$GitExe,
    [string]$OriginalExe='SourceGit.exe',
    [ValidateRange(1,100)][int]$Rounds=1,
    [ValidateSet('Success','Blocked','Occupied')][string]$Expected='Success',
    [scriptblock]$AfterRound,
    [ValidateRange(5,900)][int]$TimeoutSeconds=120
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::Is64BitProcess) {throw 'Requires Windows x64 PowerShell'}
if ($Expected -ne 'Success' -and $Rounds -ne 1) {throw 'Use a fresh fixture per negative case'}

function Assert-ReferencePlainPath([string]$Path,[bool]$Directory) {
    $attr=[IO.File]::GetAttributes($Path)
    if (($attr -band [IO.FileAttributes]::ReparsePoint) -or
        [bool]($attr -band [IO.FileAttributes]::Directory) -ne $Directory) {
        throw "Expected a plain fixture path: $Path"
    }
}

$referenceRoot=(Resolve-Path -LiteralPath $Repository).ProviderPath.TrimEnd('\')
$referenceLeaf=[IO.Path]::GetFileName($referenceRoot)
$referenceGitDir=Join-Path $referenceRoot '.git'
$referenceLinked="$referenceRoot-occupied"
function Assert-ReferenceFixture([string]$Branch) {
    if ($referenceLeaf -cnotmatch '^checkout-[a-f0-9]{32}$') {throw 'Only disposable checkout fixtures are allowed'}
    Assert-ReferencePlainPath (Split-Path $referenceRoot -Parent) $true
    Assert-ReferencePlainPath $referenceRoot $true
    Assert-ReferencePlainPath "$referenceRoot.sg-bench" $false
    $marker=[Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes("$referenceRoot.sg-bench"))
    if ($marker -cne $referenceLeaf) {throw 'Invalid disposable fixture marker'}
    Assert-ReferencePlainPath $referenceGitDir $true
    Assert-ReferencePlainPath "$referenceGitDir\HEAD" $false
    if ((Test-Path -LiteralPath "$referenceGitDir\commondir") -or
        (Test-Path -LiteralPath "$referenceGitDir\objects\info\alternates") -or
        [IO.File]::ReadAllText("$referenceGitDir\HEAD").TrimEnd() -cne "ref: refs/heads/$Branch") {
        throw "Expected a self-contained fixture on branch $Branch"
    }
    # The upstream UI opens a worktree automatically when B is occupied.
    # Only allow the specific sibling created by the fixture builder.
    $trees="$referenceGitDir\worktrees"
    if ($Expected -ne 'Occupied') {
        if (Test-Path -LiteralPath $trees) {throw 'Unexpected linked worktree in fixture'}
        return
    }
    Assert-ReferencePlainPath $trees $true
    $entries=@(Get-ChildItem -LiteralPath $trees -Force)
    if ($entries.Count -ne 1) {throw 'Expected exactly one linked worktree'}
    $admin=$entries[0].FullName
    Assert-ReferencePlainPath $admin $true
    Assert-ReferencePlainPath $referenceLinked $true
    foreach ($file in "$admin\HEAD","$admin\gitdir","$referenceLinked\.git") {Assert-ReferencePlainPath $file $false}
    if ([IO.File]::ReadAllText("$admin\HEAD").TrimEnd() -cne 'ref: refs/heads/B' -or
        [IO.File]::ReadAllText("$admin\gitdir").TrimEnd().Replace('/','\') -ne "$referenceLinked\.git" -or
        [IO.File]::ReadAllText("$referenceLinked\.git").TrimEnd().Replace('/','\') -ne "gitdir: $admin") {
        throw 'Unexpected linked worktree or branch'
    }
}

Assert-ReferenceFixture 'A'
function New-ReferenceApp {
    $original=Get-Item -LiteralPath $OriginalExe
    $git=Get-Item -LiteralPath $GitExe
    $version='2026.26+50d7101d461be04c6871f8fbe9a2ed53c7633689'
    if ($original.Name -ine 'SourceGit.exe' -or $original.VersionInfo.ProductVersion -cne $version -or
        $git.Name -ine 'git.exe') {throw 'Use trusted SourceGit v2026.26 and Git for Windows executables'}
    $outDir=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
    if ($outDir -notmatch '^[A-Za-z]:\\' -or
        ($outDir+'\').StartsWith($referenceRoot+'\',[StringComparison]::OrdinalIgnoreCase) -or
        ($outDir+'\').StartsWith($referenceLinked+'\',[StringComparison]::OrdinalIgnoreCase)) {
        throw 'Keep the private app and evidence on a local disk outside the sample'
    }
    $private=Join-Path $outDir 'reference-private'
    $null=[IO.Directory]::CreateDirectory($outDir)
    Assert-ReferencePlainPath $outDir $true
    $null=New-Item -Path $private -ItemType Directory
    $appDir=Join-Path $private 'app'
    $data=Join-Path $appDir 'data'
    $homeDir=Join-Path $private 'home'
    $null=New-Item -Path $data,$homeDir -ItemType Directory
    $images=[ordered]@{}
    foreach ($file in 'SourceGit.exe','av_libglesv2.dll','libHarfBuzzSharp.dll','libonigwrap.dll','libSkiaSharp.dll') {
        $source=Join-Path $original.DirectoryName $file
        $copy=Join-Path $appDir $file
        [IO.File]::Copy($source,$copy)
        $images[$file]=(Get-FileHash -LiteralPath $copy).Hash
        if ($images[$file] -cne (Get-FileHash -LiteralPath $source).Hash) {throw "Copy mismatch: $file"}
    }
    @{
        GitInstallPath=$git.FullName;Locale='en_US';Check4UpdatesOnStartup=$false
        EnableAutoFetch=$false;CheckRepositoryStatusOnWelcome=$false;UseStashAndReapplyByDefault=$false
    } | ConvertTo-Json | Set-Content -LiteralPath "$data\preference.json" -Encoding utf8NoBOM

    $tracePath=Join-Path $private 'git.trace.jsonl'
    $settings=[Diagnostics.ProcessStartInfo]::new("$appDir\SourceGit.exe")
    $settings.WorkingDirectory=$appDir
    $settings.UseShellExecute=$false
    $vars=$settings.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_|DOTNET_STARTUP_HOOKS|CORECLR_)') {$null=$vars.Remove($key)}
    }
    foreach ($key in 'HOME','TEMP','TMP','LOCALAPPDATA','APPDATA','XDG_CONFIG_HOME') {$vars[$key]=$homeDir}
    $vars['GIT_CONFIG_GLOBAL']='NUL'
    $vars['GIT_CONFIG_NOSYSTEM']='1'
    $vars['GIT_ALLOW_PROTOCOL']='file'
    $vars['GIT_TERMINAL_PROMPT']='0'
    $vars['LC_ALL']='C'
    $vars['GIT_TRACE2_EVENT']=$tracePath.Replace('\','/')
    if ($referenceRoot.StartsWith('\\') -or
        [IO.DriveInfo]::new($referenceRoot).DriveType -eq [IO.DriveType]::Network) {
        # Git for Windows parses //host/share/... and X:/... as paths.
        # Only the two previously validated roots may need ownership overrides.
        $safe=@($referenceRoot)
        if ($Expected -eq 'Occupied') {$safe+=$referenceLinked}
        $vars['GIT_CONFIG_COUNT']=[string]$safe.Count
        for ($index=0;$index -lt $safe.Count;$index++) {
            $vars["GIT_CONFIG_KEY_$index"]='safe.directory'
            $vars["GIT_CONFIG_VALUE_$index"]=$safe[$index].Replace('\','/')
        }
    }
    # The upstream avatar service may use HTTP even with auto-fetch disabled.
    foreach ($key in 'HTTP_PROXY','HTTPS_PROXY','ALL_PROXY') {$vars[$key]='http://127.0.0.1:1'}
    $vars['NO_PROXY']=''
    return [pscustomobject]@{
        PrivateDir=$private;Settings=$settings;Images=$images;TracePath=$tracePath;Version=$version
        GitPath=$git.FullName;GitHash=(Get-FileHash -LiteralPath $git.FullName).Hash
    }
}

if (!('RevGroveProbe' -as [type])) {Add-Type -Path "$PSScriptRoot\WindowProbe.cs"}
if (!('ReferenceCheckoutTrace' -as [type])) {Add-Type -Path "$PSScriptRoot\reference-checkout-trace.cs"}
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$referenceApp=New-ReferenceApp
$referenceTrace=[ReferenceCheckoutTrace]::new($referenceApp.TracePath)
$referenceWindow=[RevGroveProbe]::new()

function Find-ReferenceNode($Parent,[string]$Class,[string]$Property='ClassName',[string]$Scope='Children') {
    $field=switch ($Property) {
        'AutomationId' {[AutomationElement]::AutomationIdProperty}
        'Name' {[AutomationElement]::NameProperty}
        'ClassName' {[AutomationElement]::ClassNameProperty}
    }
    return $Parent.FindFirst([TreeScope]$Scope,[PropertyCondition]::new($field,$Class))
}

function Get-ReferenceView {
    # The existing probe keeps its HWND private. Read that exact handle for
    # UIA, then recheck both owners. Never enumerate the interactive desktop.
    if (!$referenceWindow.OwnsWindow()) {throw 'Private window no longer owned'}
    $hwnd=[RevGroveProbe].GetField('hwnd',[Reflection.BindingFlags]'NonPublic,Instance').GetValue($referenceWindow)
    $window=[AutomationElement]::FromHandle($hwnd)
    if ($window.Current.ProcessId -ne $referenceWindow.Child.Id -or $window.Current.ClassName -cne 'Launcher') {
        throw 'Unexpected UI Automation owner'
    }
    $page=Find-ReferenceNode $window 'LauncherPage'
    if (!$page) {return}
    $toolbar=Find-ReferenceNode $page 'RepositoryToolbar'
    if (!$toolbar) {return}
    $label=Find-ReferenceNode $toolbar 'TextBlock'
    $tree=Find-ReferenceNode $page 'LocalBranchTree' AutomationId Descendants
    if ($tree -and $label) {
        return [pscustomobject]@{Window=$window;Page=$page;Label=$label;Tree=$tree}
    }
}

function Get-ReferencePoint($View,$Element) {
    $current=$Element.Current
    $bounds=$current.BoundingRectangle
    $origin=$View.Window.Current.BoundingRectangle
    $scale=$referenceWindow.PixelScale()
    $size=$referenceWindow.ClientSizeDips()
    if (!$current.IsEnabled -or $current.IsOffscreen -or $current.ProcessId -ne $referenceWindow.Child.Id -or
        $bounds.IsEmpty -or $bounds.Width -le 0 -or $bounds.Height -le 0 -or
        [Math]::Abs($size[0]*$scale-$origin.Width) -gt 2 -or
        [Math]::Abs($size[1]*$scale-$origin.Height) -gt 2) {throw 'Unavailable or ambiguous UI target'}
    return [pscustomobject]@{
        X=[int](($bounds.Left+$bounds.Width/2-$origin.Left)/$scale)
        Y=[int](($bounds.Top+$bounds.Height/2-$origin.Top)/$scale)
    }
}

function Get-ReferenceBranchPoint($View,[string]$Name) {
    $labels=$View.Tree.FindAll([TreeScope]::Descendants,
        [PropertyCondition]::new([AutomationElement]::ClassNameProperty,'TextBlock'))
    $nodes=@($labels | Where-Object {$_.Current.Name.Trim() -ceq $Name})
    if ($nodes.Count -ne 1) {throw "Expected a unique local branch row for $Name"}
    return Get-ReferencePoint $View $nodes[0]
}

function Get-ReferenceConfirmationPoint($View,$Button,[string]$Target) {
    $panel=Find-ReferenceNode $View.Page 'Checkout'
    if (!$panel -or $Button.Current.ClassName -cne 'Button' -or
        !(Find-ReferenceNode $panel $Target Name Descendants)) {throw 'Unexpected confirmation dialog'}
    foreach ($id in 'RadioDoNothing','RadioStashAndReapply','RadioDiscard') {
        $radio=Find-ReferenceNode $panel $id AutomationId Descendants
        if (!$radio) {throw "Missing checkout option: $id"}
        $state=$radio.GetCurrentPattern([SelectionItemPattern]::Pattern).Current
        if ($state.IsSelected -ne ($id -ceq 'RadioDoNothing')) {throw 'Unsafe checkout option selected'}
    }
    return Get-ReferencePoint $View $Button
}

function Update-ReferenceObservation([long]$Deadline,[string]$Stage) {
    if ($referenceWindow.Clock.ElapsedMilliseconds -ge $Deadline) {throw "Timed out waiting for $Stage"}
    $referenceWindow.Observe()
    $referenceTrace.Poll()
}

function Wait-ReferenceView([string]$Root,[string]$Branch,[datetime]$Since,[long]$Deadline) {
    $title=[IO.Path]::GetFileName($Root)
    do {
        Update-ReferenceObservation $Deadline "the $title page and its initial readers"
        if ($referenceWindow.Title -ceq $title -and $referenceTrace.Refresh($Root,$Since).Length -eq 3) {
            $ui=Get-ReferenceView
            if ($ui -and $ui.Label.Current.Name -ceq $Branch) {return $ui}
        }
        [Threading.Thread]::Sleep(10)
    } while ($true)
}

function Get-ReferenceMilliseconds($Start,$End) {
    if ($null -ne $Start -and $null -ne $End) {
        $ms=($End-$Start).TotalMilliseconds
        if ($ms -lt 0) {throw 'Non-monotone event timestamps'}
        return [Math]::Round($ms,3)
    }
}

function Invoke-ReferenceRound([int]$Number,$View) {
    $from=if ($Number % 2) {'A'} else {'B'}
    $to=if ($from -ceq 'A') {'B'} else {'A'}
    Assert-ReferenceFixture $from
    $referenceWindow.Observe()
    $referenceTrace.Poll()
    if ($referenceWindow.Title -cne $referenceLeaf -or $View.Label.Current.Name -cne $from -or
        (Find-ReferenceNode $View.Page 'Checkout') -or $referenceTrace.Checkouts.Count -ne ($Number-1)) {
        throw 'Stale initial window, branch or checkout sequence'
    }
    $point=Get-ReferenceBranchPoint $View $to
    $row=[ordered]@{Round=$Number;From=$from;To=$to;BranchPoint=$point}
    $referenceReport.Pending=$row
    $canConfirm=$confirm=$checkout=$uiCheck=$null
    $deadline=$referenceWindow.Clock.ElapsedMilliseconds+$TimeoutSeconds*1000
    # Same two complete pointer clicks and inter-click delay as WindowProbe.
    # Timestamp both presses so the input interval is separately measurable.
    $trigger=[DateTime]::UtcNow
    $referenceWindow.Click($point.X,$point.Y,$false)
    [Threading.Thread]::Sleep(50)
    $second=[DateTime]::UtcNow
    $referenceWindow.Click($point.X,$point.Y,$false)
    # Do not leave hover on a branch row which is about to be recycled.
    # The same neutral client corner is used in the Rust driver.
    $referenceWindow.Pointer(0x200,1,1,0)
    $row.TriggerUtc=$trigger.ToString('o')
    $row.SecondClickUtc=$second.ToString('o')
    $row.ClickIntervalMs=Get-ReferenceMilliseconds $trigger $second

    if ($Expected -eq 'Occupied') {
        $active=Wait-ReferenceView $referenceLinked $to $second $deadline
        $readers=$referenceTrace.Refresh($referenceLinked,$second)
        $null=Get-ReferenceBranchPoint $active $from
        $ready=[DateTime]::UtcNow
        $referenceTrace.Poll()
        if ($referenceTrace.Checkouts.Count -ne 0) {throw 'Occupied target unexpectedly attempted checkout'}
        $result='Occupied'
    } else {
        do {
            Update-ReferenceObservation $deadline 'an application checkout or a safe confirmation'
            if ($referenceTrace.Checkouts.Count -gt $Number) {throw 'More than one checkout for a double-click'}
            if ($referenceTrace.Checkouts.Count -eq $Number) {
                $checkout=$referenceTrace.Checkouts[$Number-1]
                if ($null -ne $checkout.Code) {break}
            } elseif (!$confirm) {
                $button=Find-ReferenceNode $View.Page 'OK' Name
                if ($button -and $button.Current.IsEnabled -and !$button.Current.IsOffscreen) {
                    $canConfirm=[DateTime]::UtcNow
                    $row.CanConfirmUtc=$canConfirm.ToString('o')
                    $ok=Get-ReferenceConfirmationPoint $View $button $to
                    $row.ConfirmationPoint=$ok
                    $row.CheckedOption='RadioDoNothing'
                    $invoke=$button.GetCurrentPattern([InvokePattern]::Pattern)
                    $confirm=[DateTime]::UtcNow
                    $invoke.Invoke()
                    $row.ConfirmUtc=$confirm.ToString('o')
                }
            }
            [Threading.Thread]::Sleep(5)
        } while ($true)
        if (!$checkout.SourceGitAncestor -or $checkout.Name -cne 'checkout' -or
            !$checkout.InRepository($referenceRoot) -or $checkout.Args[-1] -cne $to -or
            $checkout.StartUtc -lt $second -or ($confirm -and $checkout.StartUtc -lt $confirm)) {
            throw 'Checkout does not match the reference app, gesture, repository or target'
        }
        $active=$View
        if ($checkout.Code -eq 0) {
            do {
                Update-ReferenceObservation $deadline 'fresh readers, updated toolbar and dismissed checkout'
                $readers=$referenceTrace.Refresh($referenceRoot,$checkout.ExitUtc)
                if ($readers.Length -eq 3) {
                    $uiCheck=[DateTime]::UtcNow
                    if ($View.Label.Current.Name -ceq $to -and !(Find-ReferenceNode $View.Page 'Checkout')) {
                        $null=Get-ReferenceBranchPoint $View $from
                        break
                    }
                }
                [Threading.Thread]::Sleep(5)
            } while ($true)
            $ready=[DateTime]::UtcNow
            $result='Success'
        } else {
            if ($checkout.Error -notmatch 'would be overwritten by checkout') {
                throw "Unexpected Git exit $($checkout.Code): $($checkout.Error)"
            }
            do {
                Update-ReferenceObservation $deadline 'the reference checkout error notification'
                $uiCheck=[DateTime]::UtcNow
                $notifications=Find-ReferenceNode $View.Page 'ScrollViewer'
                if ($notifications -and $View.Label.Current.Name -ceq $from -and
                    (Find-ReferenceNode $notifications 'ERROR' Name Descendants)) {break}
                [Threading.Thread]::Sleep(10)
            } while ($true)
            $ready=[DateTime]::UtcNow
            $readers=@()
            $result='Blocked'
        }
        if ($referenceWindow.Title -cne $referenceLeaf) {throw 'The active repository changed during checkout'}
    }

    $row.Result=$result
    $row.ToolbarBranch=$active.Label.Current.Name
    $row.WindowTitle=$referenceWindow.Title
    $row.ReadyUtc=$ready.ToString('o')
    $row.CanConfirmUtc=if ($canConfirm) {$canConfirm.ToString('o')}
    $row.ConfirmUtc=if ($confirm) {$confirm.ToString('o')}
    $row.GitStartUtc=if ($checkout) {$checkout.StartUtc.ToString('o')}
    $row.GitExitUtc=if ($checkout) {$checkout.ExitUtc.ToString('o')}
    $row.GitExitCode=if ($checkout) {$checkout.Code}
    $row.GitError=if ($checkout) {$checkout.Error}
    $row.GitSid=if ($checkout) {$checkout.Sid}
    $row.RefreshSids=@(foreach ($reader in $readers) {$reader.Sid})
    $row.ReadersExitUtc=if ($readers.Length) {
        ($readers | Sort-Object ExitUtc -Descending | Select-Object -First 1).ExitUtc.ToString('o')
    }
    $row.UiCheckMs=Get-ReferenceMilliseconds $uiCheck $ready
    $row.TriggerToReadyMs=Get-ReferenceMilliseconds $trigger $ready
    $row.TriggerToCanConfirmMs=Get-ReferenceMilliseconds $trigger $canConfirm
    $row.ConfirmWaitMs=Get-ReferenceMilliseconds $canConfirm $confirm
    $row.ConfirmToGitExitMs=if ($checkout) {Get-ReferenceMilliseconds $confirm $checkout.ExitUtc}
    $row.TriggerToGitMs=if ($checkout) {Get-ReferenceMilliseconds $trigger $checkout.StartUtc}
    $row.GitMs=if ($checkout) {Get-ReferenceMilliseconds $checkout.StartUtc $checkout.ExitUtc}
    $row.GitToReadyMs=if ($checkout) {Get-ReferenceMilliseconds $checkout.ExitUtc $ready}
    $row.HeadBranch=if ($result -eq 'Success') {$to} else {$from}
    Assert-ReferenceFixture $row.HeadBranch
    if ($result -ne $Expected) {throw "Expected $Expected but observed $result"}
    return [pscustomobject]$row
}

$referenceReport=[ordered]@{
    Passed=$false;Version=$referenceApp.Version;Images=$referenceApp.Images;Repository=$referenceRoot;Expected=$Expected;Rounds=$Rounds
    GitPath=$referenceApp.GitPath;GitHash=$referenceApp.GitHash;WindowSettleMs=1500
    Results=[Collections.Generic.List[object]]::new();Pending=$null
}
function Save-ReferenceReport {
    $referenceReport | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $referenceApp.PrivateDir 'reference.json') -Encoding utf8NoBOM
}
try {
    Save-ReferenceReport
    $referenceWindow.Start($referenceApp.Settings,$referenceRoot)
    $referenceReport.ProcessId=$referenceWindow.Child.Id
    $referenceView=Wait-ReferenceView $referenceRoot 'A' $referenceWindow.UtcStart ($TimeoutSeconds*1000)
    # First-launch status watchers and Avalonia layout can still be settling.
    # Never retry a delivered double-click. Exclude startup from all rounds.
    [Threading.Thread]::Sleep($referenceReport.WindowSettleMs)
    $referenceReport.Scale=$referenceWindow.PixelScale()
    for ($referenceRound=1;$referenceRound -le $Rounds;$referenceRound++) {
        $measuredRow=Invoke-ReferenceRound $referenceRound $referenceView
        $referenceReport.Results.Add($measuredRow)
        $referenceReport.Pending=$null
        Save-ReferenceReport
        # The common harness verifies OID, index and file bytes synchronously.
        # Exclude that verification entirely from the next gesture's clock.
        if ($AfterRound) {$null=& $AfterRound $measuredRow}
    }
    $referenceReport.Close=$referenceWindow.CloseAndMeasure($false)
    if (!$referenceReport.Close.Passed) {throw $referenceReport.Close.Failure}
    $referenceTrace.Poll()
    $referenceCount=if ($Expected -eq 'Occupied') {0} else {$Rounds}
    if ($referenceTrace.Checkouts.Count -ne $referenceCount) {throw 'Checkout count changed after the last observation'}
    $referenceReport.TraceSha256=(Get-FileHash -LiteralPath $referenceApp.TracePath).Hash
    $referenceReport.Passed=$true
} catch {
    $referenceReport.Error=$_.Exception.Message
    throw
} finally {
    try {$referenceWindow.Dispose()} finally {Save-ReferenceReport}
}
$referenceReport.Results
