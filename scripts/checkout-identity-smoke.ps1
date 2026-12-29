#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'expect=action-menu','preferences','git-page','pref-path','text={privateGit}','pref-verify',
    'event=1,git-configured','prefs-close',
    # Outer root is not open. A forwarded directory must stay unresolved
    # until the nested checkout returns, then merge only with that checkout.
    'detach-inner','launch=innersubdir','event=1,dispatch-open','nested-path=innersubdir,2',
    'reattach-inner','key=116','nested-path=inner,1',
    'launch=main','event=2,dispatch-open',
    'event=2,history-complete','expect=tab-1','expect=action-menu','expect=commit-0','tab-0','expect=commit-0',
    'detach-inner','key=116','event=2,checkout-unavailable','absent=action-menu','absent=commit-0','expect=tab-1',
    'copy-inner','key=116','wait=950','absent=commit-0','absent=action-menu','expect=tab-1',
    'recover-inner','key=116','expect=commit-0','expect=action-menu','expect=tab-1',
    'detach-inner','key=116','absent=commit-0','absent=action-menu','restart-profile','expect=tab-1',
    'key=116','wait=800','absent=action-menu','absent=commit-0','expect=tab-1',
    'reattach-inner','key=116','expect=commit-0','expect=action-menu','expect=tab-1',
    # After restart the outer checkout is already in the strip. Reject its
    # duplicate match, then deliver the file hint once to the restored root.
    'detach-inner','launch=innerfile','event=3,dispatch-open','nested-path=innerfile,3',
    'reattach-inner','key=116','event=1,launch-file-history','nested-path=inner,2'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample nestedrepo -NoCapture -Steps $steps -ReportDirectory
$s=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
$space=$s.library.spaces[0]
if ($space.tabs.Count -ne 2 -or $space.repos.Count -ne 2 -or $space.selected -ne 0 -or
    [IO.Path]::GetFullPath($space.tabs[0]) -ine "$dir\main\inner" -or
    [IO.Path]::GetFullPath($space.tabs[1]) -ine "$dir\main" -or @($space.repos|Where-Object verified_root).Count -ne 2) {
    throw "Nested and outer roots were not kept separate: $dir"
}
$log=Get-Content "$dir\events.tsv" -Raw
if ($log -match '\twrite-' -or [regex]::Matches($log,'\tcheckout-unavailable').Count -lt 6) {throw 'No identity rejection evidence'}
if ([regex]::Matches($log,'(?m)\tdispatch-open\r?$').Count -ne 3 -or
    [regex]::Matches($log,'(?m)\tlaunch-file-history\r?$').Count -ne 1 -or $log -match '\tlaunch-(index|worktree)-file') {
    throw 'Unexpected secondary activation or file hint delivery'
}
if ((git.exe -C "$dir\main\inner" branch --show-current) -ne 'inside' -or
    (git.exe -C "$dir\main" branch --show-current) -ne 'main' -or
    (git.exe --no-optional-locks -C "$dir\main\inner" status --porcelain) -or $LASTEXITCODE) { throw 'Unexpected repository state' }
if ((Get-FileHash "$dir\main\inner\.git\index").Hash -ne (Get-FileHash "$dir\copy-inner.git\index").Hash) {throw 'Index changed'}
Write-Host "PASS $($steps.Count) root and identity checks, replaced metadata, nested fallback, restoration and restart"
